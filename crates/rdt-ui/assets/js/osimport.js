'use strict';

// Import from ISO: copy the image out of a Windows setup ISO, then register the chosen editions.
// Classic scripts loaded in order by index.html: they share one global scope.

// Import from ISO: the server copies sources\\install.wim|esd out of the ISO, then the editions to register are chosen.
async function osImportForm() {
  let sources;
  try {
    // The registered names too: a second ISO of the same build must not reuse one.
    [sources, state.os] = await Promise.all([api('/api/os-import'), api('/api/operating-systems')]);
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
    `<form id="os-import-form">
      <div class="form-grid">
        <div class="field span-2"><label for="os-iso">ISO file</label><select id="os-iso" name="iso">${sources.isos.map((iso) => `<option value="${escapeHtml(iso.name)}">${escapeHtml(iso.name)} (${gb(iso.size)})</option>`).join('')}<option value="">Reopen an existing image folder</option></select><span class="hint">ISO files in ${escapeHtml(sources.dir)} on the server (RDT_ISO_DIR).</span></div>
        <div class="field span-2"><label for="os-folder">Folder</label><input id="os-folder" name="folder" required value="${escapeHtml(folderOf(sources.isos[0]?.name || ''))}"><span class="hint">Folder under Operating Systems\\ in the share.</span></div>
      </div>
      <div id="os-import-result"></div>
      <div class="modal-foot">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit" id="os-import-go">Import</button>
      </div>
    </form>`,
    true,
  );
  const form = $('#os-import-form');
  if (!form) return;
  form.iso.addEventListener('change', () => { form.folder.value = folderOf(form.iso.value); });
  let imported = null;
  let activeJob = null;
  form.addEventListener('dismiss', async () => {
    const id = activeJob;
    if (!id) return;
    for (let attempt = 0; attempt < 3 && activeJob === id; attempt++) {
      try {
        await api('/api/os-import/' + id, { method: 'DELETE', signal: AbortSignal.timeout(3000) });
        activeJob = null;
        return;
      } catch (error) {
        // The server also reserves cancelled IDs when DELETE arrives before POST.
        if (error.status === 404) { activeJob = null; return; }
      }
    }
    if (activeJob === id) toast('Import status unknown. Check the destination before retrying.', 'error');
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
        imported = await api('/api/os-import', { method: 'POST', body: { jobId: activeJob, iso: form.iso.value, reuse: !form.iso.value, folder: form.folder.value.trim() } });
        activeJob = null;
        if (!form.isConnected) return;
        form.querySelector('[data-action="close-modal"]').textContent = 'Close';
        $('#os-import-result').innerHTML = `<fieldset><legend>Editions to register</legend><p class="mono">${escapeHtml(imported.imageFile)}</p>${imported.images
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
