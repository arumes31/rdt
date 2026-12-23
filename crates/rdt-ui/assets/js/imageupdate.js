'use strict';

// Updates for Windows images: choose which, and let the server do it as a job.
// Classic scripts loaded in order by index.html: they share one global scope.

async function imageUpdateForm() {
  let data;
  try {
    data = await api('/api/os-update');
  } catch (error) {
    if (error.name !== 'AbortError') toast(error.message, 'error');
    return;
  }
  // Another dialog may have been opened while the list loaded: keep it.
  if (!modalRoot.hidden) return;
  const command = `rdt os update ${quoted(share())}`;
  openModal('Update Windows images', `<form id="image-update-form">
    ${data.problem ? banner('warn', data.problem) : ''}${data.active ? banner('info', 'An update is running. Another one waits for it.') : ''}
    <p>The server installs the newest cumulative update into every edition of the chosen images. The image stays as it is until the new one is complete, and is kept in Servicing\\Previous.</p>
    <fieldset><legend>Images</legend>
      ${data.images.map((image) => `<label class="check"><input type="checkbox" name="file" value="${escapeHtml(image.file)}" checked><span>${escapeHtml(image.product)} ${escapeHtml(image.platform)}, <span class="mono">${escapeHtml(image.version)}</span><small>${escapeHtml(image.names.join(', '))} · <span class="mono">${escapeHtml(image.file)}</span> · ${escapeHtml(plural(image.editions.length, 'edition'))}${image.dotnet ? ` · .NET ${escapeHtml(image.dotnet)}` : ''}</small></span></label>`).join('') || '<p class="muted">No image of Windows 11 or Windows Server 2019, 2022, 23H2 or 2025 in a WIM file.</p>'}
    </fieldset>
    <label class="check"><input type="checkbox" name="dotnet" ${data.dotnet ? 'checked' : ''}><span>Also the newest .NET Framework update<small>PCs would otherwise load it from Windows Update after the deployment</small></span></label>
    ${data.notes.length ? `<details><summary>${escapeHtml(plural(data.notes.length, 'image'))} cannot be updated</summary><ul>${data.notes.map((note) => `<li>${escapeHtml(note)}</li>`).join('')}</ul></details>` : ''}
    <p class="hint">Takes an hour or more per image and goes on when you close this page. In a terminal: <span class="mono">${escapeHtml(command)}</span></p>
    <div class="modal-foot"><a class="btn" href="#/jobs/os-update">Schedule and logs</a><span class="grow"></span><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" ${data.problem || !data.images.length ? 'disabled' : ''}>Update</button></div></form>`, true);
  const form = $('#image-update-form');
  $('a[href="#/jobs/os-update"]', form).onclick = () => closeModal();
  form.onsubmit = (event) => {
    event.preventDefault();
    const files = $$('[name="file"]:checked', form).map((field) => field.value);
    if (!files.length) return toast('Choose at least one image', 'error');
    return withBusy($('[type="submit"]', form), async () => {
      try {
        await api('/api/os-update', { method: 'POST', body: { files, dotnet: form.elements.dotnet.checked } });
        closeModal();
        toast('The update has started');
        location.hash = '#/jobs/os-update';
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}
