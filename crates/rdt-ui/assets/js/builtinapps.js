'use strict';

// Built-in Windows apps: what goes from each image.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewBuiltInApps([guid]) {
  const { images } = await api('/api/built-in-apps');
  const image = images.find((entry) => entry.guid === guid) || images[0];
  setPage('Built-in apps', 'in Control\\BuiltInApps.json', image ? [
    tool('apps-save', 'check', 'Save', { main: true, need: 'images:write' }),
    tool('apps-scan', 'search', 'Read the image', { need: 'images:write' }),
  ].join('') : '');
  if (!image) {
    setView(emptyState('No operating systems yet', 'Register a Windows image first. Then choose here which of its apps go.', '<a class="btn" href="#/operating-systems">Operating systems</a>'));
    return;
  }
  const row = (app) => `<label class="check"><input type="checkbox" name="remove" value="${escapeHtml(app.name)}" ${app.remove ? 'checked' : ''} ${app.protected ? 'disabled' : ''}>
    <span>${escapeHtml(app.title || app.name)}<small class="mono">${escapeHtml(app.name)}${app.protected ? ' · Windows or other apps need it' : app.present ? '' : ' · not in this image'}</small></span></label>`;
  setView(`<div class="pad"><form id="apps-form" data-edit="images:write" data-guid="${escapeHtml(image.guid)}">
      <div class="field"><label for="apps-image">Windows image</label><select id="apps-image" data-free>${images.map((entry) => `<option value="${escapeHtml(entry.guid)}" ${entry === image ? 'selected' : ''}>${escapeHtml(entry.name)}</option>`).join('')}</select></div>
      ${image.scanned ? `<p class="hint">Read from the image on ${escapeHtml(formatDate(image.scanned))}.</p>` : banner('info', 'This image was not read yet: the list shows the usual apps of Windows 11. Read the image to see its own.')}
      <p>Ticked apps are removed from the image after it was applied. Turn on "Remove built-in apps" in the task sequence to run the step.</p>
      <div id="apps-list">${image.apps.map(row).join('')}</div>
      <div class="field"><label for="apps-more">Further package names, one per line</label><textarea id="apps-more" class="code" rows="3" placeholder="Contoso.Tool"></textarea></div>
    </form></div>`);
  lockForms();
  guardInput($('#apps-form'));
  $('#apps-image').disabled = false;
  $('#apps-image').onchange = (event) => {
    if (leaveRecord()) location.hash = `#/built-in-apps/${enc(event.target.value)}`;
    else event.target.value = image.guid;
  };
}

async function saveBuiltInApps(button) {
  const form = $('#apps-form');
  if (!form) return;
  const more = $('#apps-more').value.split(/\s+/).filter(Boolean);
  const remove = [...$$('input[name="remove"]:checked', form).map((input) => input.value), ...more];
  const sent = inputState(form);
  await withBusy(button, async () => {
    await api(`/api/built-in-apps/${enc(form.dataset.guid)}`, { method: 'PUT', body: { remove } });
    guardInput(form, sent);
    toast(`${plural(remove.length, 'app')} to remove`);
    renderWhenIdle('built-in-apps');
  });
}

async function scanBuiltInApps(button) {
  const form = $('#apps-form');
  if (!form) return;
  await withBusy(button, async () => {
    toast('Reading the image. That takes a minute or two.', 'info');
    const { found } = await api(`/api/built-in-apps/${enc(form.dataset.guid)}/scan`, { method: 'POST' });
    toast(`${plural(found, 'app')} found in the image`);
    if (form.isConnected) renderWhenIdle('built-in-apps');
  });
}
