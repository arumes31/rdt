'use strict';

// Operating systems, drivers and packages.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewOperatingSystems() {
  const systems = await api('/api/operating-systems');
  state.os = systems;
  setPage(
    'Operating Systems',
    `${systems.length} image(s) in Control\\OperatingSystems.xml`,
    `<button class="btn" data-action="os-new">Register image</button>
     <button class="btn btn-primary" data-action="os-import">Import from ISO</button>`,
  );

  if (!systems.length) {
    view.innerHTML = emptyState(
      'No operating systems registered',
      'Use Import from ISO (page header) to take the editions of a Windows setup ISO, or register a WIM or VHD image that already exists in the share.',
      '#/operating-systems',
      'Register image',
    );
    view.querySelector('a.btn').setAttribute('data-action', 'os-new');
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Name</th><th>Platform</th><th>Image file</th><th class="right">Index</th><th>Status</th><th class="right"></th></tr></thead>
    <tbody>${systems
      .map(
        (system) => `<tr>
          <td><strong>${escapeHtml(system.name)}</strong><div class="mono muted">${escapeHtml(system.guid)}</div></td>
          <td>${badge(system.platform || '—')}</td>
          <td class="truncate mono" title="${escapeHtml(system.imageFile)}">${escapeHtml(system.imageFile || '—')}</td>
          <td class="right">${escapeHtml(system.imageIndex || '1')}</td>
          <td>${system.exists ? badge('Available', 'ok') : badge('Missing', 'error')}</td>
          <td class="right"><button class="btn btn-sm btn-danger" data-action="os-delete" data-guid="${escapeHtml(system.guid)}" data-name="${escapeHtml(system.name)}">Remove</button></td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>`;
}

// Import from ISO: the server copies sources\\install.wim|esd out of the ISO, then the editions to register are chosen.
async function osImportForm() {
  let sources;
  try {
    sources = await api('/api/os-import');
  } catch (error) {
    toast(error.message, 'error');
    return;
  }
  // The operator may have opened another dialog while the list loaded: keep it.
  if (!modalRoot.hidden) return;
  const gb = (bytes) => (bytes / 1073741824).toFixed(1) + ' GB';
  const folderOf = (name) => name.replace(/\.iso$/i, '').replace(/[<>:"/\\|?*]/g, '-').slice(0, 60);
  openModal(
    'Import operating system from ISO',
    sources.isos.length
      ? `<form id="os-import-form">
      <div class="form-grid">
        <div class="field span-2"><label for="os-iso">ISO file</label><select id="os-iso" name="iso">${sources.isos.map((iso) => `<option value="${escapeHtml(iso.name)}">${escapeHtml(iso.name)} (${gb(iso.size)})</option>`).join('')}</select><span class="hint">ISO files in ${escapeHtml(sources.dir)} on the server (RDT_ISO_DIR).</span></div>
        <div class="field span-2"><label for="os-folder">Folder</label><input id="os-folder" name="folder" required value="${escapeHtml(folderOf(sources.isos[0].name))}"><span class="hint">New folder under Operating Systems\\ in the share.</span></div>
      </div>
      <div id="os-import-result"></div>
      <div class="modal-foot" style="padding-left:0;padding-right:0;background:none;border:0">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit" id="os-import-go">Import</button>
      </div>
    </form>`
      : `<p>No ISO files in <span class="mono">${escapeHtml(sources.dir)}</span> on the server.</p>
         <p class="hint">Copy a Windows setup ISO there, or start the server with RDT_ISO_DIR set to your ISO folder.</p>`,
    true,
  );
  const form = $('#os-import-form');
  if (!form) return;
  form.iso.addEventListener('change', () => { form.folder.value = folderOf(form.iso.value); });
  let imported = null;
  let activeJob = null;
  let postSettled = false;
  form.addEventListener('dismiss', async () => {
    const id = activeJob;
    // DELETE can arrive before POST registers the job: retry 404 until POST settles, then a 404 means the job is gone.
    for (let delay = 50; id && activeJob === id; delay = Math.min(delay * 2, 1000)) {
      try {
        await api('/api/os-import/' + id, { method: 'DELETE' });
        return;
      } catch (error) {
        if (error.status !== 404 || postSettled) { if (error.status !== 404) toast(error.message, 'error'); return; }
        await new Promise(resolve => setTimeout(resolve, delay));
      }
    }
  }, { once: true });
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    const go = $('#os-import-go');
    go.disabled = true;
    let locked = false;
    try {
      if (!imported) {
        go.textContent = 'Copying the image, this takes a few minutes…';
        activeJob = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('');
        form.iso.disabled = form.folder.disabled = true;
        form.querySelector('[data-action="close-modal"]').textContent = 'Cancel import';
        imported = await api('/api/os-import', { method: 'POST', body: { jobId: activeJob, iso: form.iso.value, folder: form.folder.value.trim() } });
        activeJob = null;
        if (!form.isConnected) return;
        form.querySelector('[data-action="close-modal"]').textContent = 'Close';
        $('#os-import-result').innerHTML = `<fieldset><legend>Editions to register</legend>${imported.images
          .map((image) => {
            const usable = image.platform !== 'arm64';
            const label = [image.name, image.platform, image.version && `(${image.version})`].filter(Boolean).join(' ');
            return `<label class="check"><input type="checkbox" name="edition" value="${image.index}" data-name="${escapeHtml(label)}" data-platform="${escapeHtml(image.platform || 'x64')}" data-image="${escapeHtml(image.name)}" ${usable ? '' : 'disabled'}><span>${escapeHtml(label)}${usable ? '' : ' (not supported)'}</span></label>`;
          })
          .join('')}</fieldset>`;
        go.textContent = 'Register selected';
        return;
      }
      const picked = $$('input[name="edition"]:checked', form);
      if (!picked.length) {
        toast('Select at least one edition', 'error');
        return;
      }
      // Another ISO of the same build (a second language) gives the same edition names.
      const taken = new Set((state.os || []).map((system) => system.name.toLowerCase()));
      for (const edition of picked) {
        let name = edition.dataset.name;
        for (let n = 1; taken.has(name.toLowerCase()); n++) {
          name = `${edition.dataset.name} - ${form.folder.value.trim()}${n > 1 ? ` (${n})` : ''}`;
        }
        await api('/api/operating-systems', {
          method: 'POST',
          body: { name, platform: edition.dataset.platform, imageFile: imported.imageFile, imageIndex: edition.value, imageName: edition.dataset.image, description: '' },
        });
        taken.add(name.toLowerCase());
        edition.checked = false;
        edition.disabled = true;
      }
      toast(`${picked.length} operating system(s) registered`);
      // Closed meanwhile: whatever is open now is not this dialog; with none open the list still updates.
      if (!document.body.contains(form)) {
        if (modalRoot.hidden) render();
        return;
      }
      closeModal();
      render();
    } catch (error) {
      toast(error.message, 'error');
      // Only a 4xx proves no import started. After a lost answer (network, proxy timeout) the copy may still run:
      // keep its ID so closing the dialog cancels it, and block a second import into the same folder.
      if (!imported && activeJob && !(error.status >= 400 && error.status < 500)) {
        postSettled = true;
        locked = true;
        go.textContent = 'Outcome unknown: close the dialog to cancel the import';
        return;
      }
      activeJob = null;
      if (!imported) {
        form.iso.disabled = form.folder.disabled = false;
        form.querySelector('[data-action="close-modal"]').textContent = 'Cancel';
        go.textContent = 'Import';
      }
    } finally {
      go.disabled = locked;
    }
  });
}

function osForm() {
  openModal(
    'Register operating system',
    `<form id="os-form">
      <div class="form-grid">
        <div class="field"><label for="os-name">Name</label><input id="os-name" name="name" required placeholder="Windows 11 Enterprise x64"></div>
        <div class="field"><label for="os-platform">Platform</label><select id="os-platform" name="platform"><option value="x64">x64</option><option value="x86">x86</option></select></div>
        <div class="field span-2"><label for="os-image">Image file</label><input id="os-image" name="imageFile" required placeholder="Operating Systems\\Windows 11\\install.wim"><span class="hint">Path relative to the share root. The file must already exist.</span></div>
        <div class="field"><label for="os-index">Image index</label><input id="os-index" name="imageIndex" type="number" min="1" value="1"></div>
        <div class="field"><label for="os-image-name">Image name</label><input id="os-image-name" name="imageName" placeholder="Windows 11 Enterprise"></div>
        <div class="field span-2"><label for="os-description">Description</label><input id="os-description" name="description"></div>
      </div>
      <div class="modal-foot" style="padding-left:0;padding-right:0;background:none;border:0">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>
      </div>
    </form>`,
    false,
  );

  $('#os-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const payload = {
      name: form.name.value.trim(),
      description: form.description.value.trim(),
      platform: form.platform.value,
      imageFile: form.imageFile.value.trim(),
      imageIndex: form.imageIndex.value.trim(),
      imageName: form.imageName.value.trim(),
    };
    try {
      await api('/api/operating-systems', { method: 'POST', body: payload });
      toast('Operating system registered');
      closeModal();
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

async function viewDrivers() {
  const drivers = await api('/api/drivers');
  state.drivers = drivers;
  setPage(
    'Drivers',
    `${drivers.length} driver folder(s) in Control\\Drivers.xml`,
    `<button class="btn btn-primary" data-action="driver-new">Register drivers</button>`,
  );

  if (!drivers.length) {
    view.innerHTML = emptyState(
      'No drivers registered',
      'Copy a driver folder into Out-of-Box Drivers, then register it here. Driver injection is controlled per task sequence with a selection profile.',
      '#/drivers',
      'Register drivers',
    );
    view.querySelector('a.btn').setAttribute('data-action', 'driver-new');
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Name</th><th>Source</th><th>Class</th><th>Status</th><th class="right"></th></tr></thead>
    <tbody>${drivers
      .map(
        (driver) => `<tr>
          <td><strong>${escapeHtml(driver.name)}</strong><div class="mono muted">${escapeHtml(driver.guid)}</div></td>
          <td class="truncate mono" title="${escapeHtml(driver.source)}">${escapeHtml(driver.source)}</td>
          <td>${escapeHtml(driver.class || '—')}</td>
          <td>${driver.folderExists ? badge('Available', 'ok') : badge('Missing', 'error')}</td>
          <td class="right"><button class="btn btn-sm btn-danger" data-action="driver-delete" data-guid="${escapeHtml(driver.guid)}" data-name="${escapeHtml(driver.name)}">Remove</button></td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>`;
}

function driverForm() {
  openModal(
    'Register driver folder',
    `<form id="driver-form">
      <div class="field"><label for="driver-name">Name</label><input id="driver-name" name="name" required placeholder="Dell Latitude 7440"></div>
      <div class="field"><label for="driver-folder">Driver folder</label><input id="driver-folder" name="folder" required placeholder="Out-of-Box Drivers\\Dell\\Latitude 7440"><span class="hint">Path relative to the share root. The folder must already exist.</span></div>
      <div class="modal-foot" style="padding-left:0;padding-right:0;background:none;border:0">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>

      </div>
    </form>`,
    false,
  );

  $('#driver-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    try {
      await api('/api/drivers', {
        method: 'POST',
        body: { name: form.name.value.trim(), folder: form.folder.value.trim() },
      });
      toast('Driver registered');
      closeModal();
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

async function viewPackages() {
  const packages = await api('/api/packages');
  state.packages = packages;
  setPage(
    'Updates & Packages',
    `${packages.length} package(s) in Control\\Packages.xml`,
    `<button class="btn btn-primary" data-action="package-new">Register package</button>`,
  );

  if (!packages.length) {
    view.innerHTML = emptyState(
      'No packages registered',
      'Register an offline update package (CAB/MSU folder) that already exists in the share. Applying packages is an option in the task-sequence builder.',
      '#/packages',
      'Register package',
    );
    view.querySelector('a.btn').setAttribute('data-action', 'package-new');
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Name</th><th>Type</th><th>Version</th><th>Language</th><th>Source</th><th>Status</th><th class="right"></th></tr></thead>
    <tbody>${packages
      .map(
        (pkg) => `<tr>
          <td><strong>${escapeHtml(pkg.name)}</strong><div class="mono muted">${escapeHtml(pkg.guid)}</div></td>
          <td>${escapeHtml(pkg.packageType || '—')}</td>
          <td>${escapeHtml(pkg.version || '—')}</td>
          <td>${escapeHtml(pkg.language || '—')}</td>
          <td class="truncate mono" title="${escapeHtml(pkg.source)}">${escapeHtml(pkg.source)}</td>
          <td>${pkg.folderExists ? badge('Available', 'ok') : badge('Missing', 'error')}</td>
          <td class="right"><button class="btn btn-sm btn-danger" data-action="package-delete" data-guid="${escapeHtml(pkg.guid)}" data-name="${escapeHtml(pkg.name)}">Remove</button></td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>`;
}

function packageForm() {
  openModal(
    'Register package',
    `<form id="package-form">
      <div class="form-grid">
        <div class="field"><label for="pkg-name">Name</label><input id="pkg-name" name="name" required placeholder="2026-01 Cumulative Update"></div>
        <div class="field"><label for="pkg-type">Type</label><input id="pkg-type" name="packageType" value="Package" placeholder="Package"></div>
        <div class="field span-2"><label for="pkg-folder">Package folder</label><input id="pkg-folder" name="folder" required placeholder="Packages\\2026-01 CU x64"><span class="hint">Path relative to the share root. The folder must already exist.</span></div>
        <div class="field"><label for="pkg-version">Version</label><input id="pkg-version" name="version"></div>
        <div class="field"><label for="pkg-language">Language</label><input id="pkg-language" name="language" placeholder="en-us"></div>
      </div>
      <div class="modal-foot" style="padding-left:0;padding-right:0;background:none;border:0">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>
      </div>
    </form>`,
    false,
  );

  $('#package-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    try {
      await api('/api/packages', {
        method: 'POST',
        body: {
          name: form.name.value.trim(),
          folder: form.folder.value.trim(),
          packageType: form.packageType.value.trim(),
          version: form.version.value.trim(),
          language: form.language.value.trim(),
        },
      });
      toast('Package registered');
      closeModal();
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}
