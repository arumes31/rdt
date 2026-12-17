'use strict';

// Operating systems, drivers and packages.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewOperatingSystems() {
  const systems = await api('/api/operating-systems');
  state.os = systems;
  setPage(
    'Operating Systems',
    `${systems.length} image(s) in Control\\OperatingSystems.xml`,
    `<button class="btn btn-primary" data-action="os-new">Register image</button>`,
  );

  if (!systems.length) {
    view.innerHTML = emptyState(
      'No operating systems registered',
      'Register a WIM or VHD image that already exists in the share. The UI does not copy multi-gigabyte payloads.',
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
