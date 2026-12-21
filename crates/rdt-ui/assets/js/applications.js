'use strict';

// Applications page and winget search.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewApplications() {
  const applications = await api('/api/applications');
  state.apps = applications;
  setPage(
    'Applications',
    `${applications.length} application(s) in Control\\Applications.xml`,
    `<button class="btn" data-action="profile-new">New customer profile</button>
     <button class="btn btn-primary" data-action="app-new">New application</button>`,
  );

  if (!applications.length) {
    view.innerHTML = emptyState(
      'No applications yet',
      'Register an application, then add it to a task sequence. Payloads live in the Applications folder of the share.',
      '#/applications',
      'New application',
    ) + wingetPanel();
    view.querySelector('a.btn').setAttribute('data-action', 'app-new');
    loadWingetInfo();
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Name</th><th>Publisher</th><th>Version</th><th>Command line</th><th>Payload</th><th class="right"></th></tr></thead>
    <tbody>${applications
      .map(
        (app) => `<tr>
          <td><strong>${escapeHtml(app.name)}</strong>${(app.comments || '').startsWith('winget:') ? ' ' + badge('winget') : ''}${isProfile(app) ? ' ' + badge('Customer profile') : ''}<div class="mono muted">${escapeHtml(app.shortName || app.guid)}</div></td>
          <td>${escapeHtml(app.publisher || '—')}</td>
          <td>${escapeHtml(app.version || '—')}</td>
          <td class="truncate mono" title="${escapeHtml(app.commandLine)}">${escapeHtml(isProfile(app) ? `${app.dependencies.length} application(s)` : app.commandLine || '—')}</td>
          <td>${isProfile(app) ? '—' : app.folderExists ? badge('Present', 'ok') : badge('Folder missing', 'warn')}</td>
          <td class="right"><button class="btn btn-sm" data-action="app-edit" data-guid="${escapeHtml(app.guid)}">Edit</button></td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>${wingetPanel()}`;
  loadWingetInfo();
}

function wingetPanel() {
  return `<div class="panel winget">
    <div class="panel-head"><h2>winget catalog</h2>
      <span class="muted" id="winget-info"></span>
      <button class="btn btn-sm" data-action="winget-refresh">Refresh catalog</button>
    </div>
    <div class="panel-body">
      <form id="winget-search" class="winget-search">
        <input type="search" name="q" placeholder="Search by id, name, publisher or moniker" aria-label="Search the winget catalog">
        <button class="btn" type="submit">Search</button>
        <button class="btn btn-primary" type="button" data-action="winget-add">Add selected</button>
      </form>
      <div id="winget-results"></div>
    </div>
  </div>`;
}

async function loadWingetInfo() {
  const target = $('#winget-info');
  try {
    const info = await api('/api/winget');
    if (target) {
      target.textContent = info
        ? `${info.packages} packages · downloaded ${new Date(info.downloaded * 1000).toLocaleString()}`
        : 'Not downloaded yet. Refresh the catalog first.';
    }
  } catch (error) {
    if (target) target.textContent = error.message;
  }
}

let wingetSearchCtl;

async function searchWinget(query) {
  const results = $('#winget-results');
  if (!results) return;
  wingetSearchCtl?.abort();
  const ctl = wingetSearchCtl = new AbortController();
  try {
    const hits = await api(`/api/winget/search?q=${enc(query)}`, { signal: ctl.signal });
    if (ctl.signal.aborted) return;
    const known = new Set(
      (state.apps || [])
        .filter((app) => (app.comments || '').startsWith('winget:'))
        .map((app) => app.comments.slice(7).toLowerCase()),
    );
    results.innerHTML = hits.length
      ? `<div class="table-wrap"><table>
        <thead><tr><th></th><th>Name</th><th>Id</th><th>Publisher</th><th>Version</th></tr></thead>
        <tbody>${hits
          .map((hit) => {
            const added = known.has(hit.id.toLowerCase());
            return `<tr>
              <td><input type="checkbox" name="winget-id" value="${escapeHtml(hit.id)}" ${added ? 'disabled' : ''} aria-label="Select ${escapeHtml(hit.name)}"></td>
              <td><strong>${escapeHtml(hit.name)}</strong>${added ? ' ' + badge('Added', 'ok') : ''}</td>
              <td class="mono">${escapeHtml(hit.id)}</td>
              <td>${escapeHtml(hit.publisher)}</td>
              <td>${escapeHtml(hit.version)}</td>
            </tr>`;
          })
          .join('')}</tbody>
      </table></div>`
      : '<p class="muted">No packages match.</p>';
  } catch (error) {
    if (ctl.signal.aborted || error.name === 'AbortError') return;
    results.innerHTML = banner('error', error.message);
  }
}

document.addEventListener('submit', (event) => {
  if (event.target.id !== 'winget-search') return;
  event.preventDefault();
  searchWinget(event.target.q.value);
});

// A customer profile is an application that only lists other applications (a bundle).
// The deployment wizard offers profiles in their own list.
function isProfile(app) {
  return (app.dependencies || []).length > 0 && !app.commandLine;
}

function profileForm(profile) {
  const members = new Set((profile ? profile.dependencies : []).map((guid) => guid.toLowerCase()));
  // Other profiles are not offered, but one that is already a member stays, or saving would drop it.
  const choices = state.apps.filter((app) => !isProfile(app) || members.has(app.guid.toLowerCase()));
  openModal(
    profile ? `Edit ${profile.name}` : 'New customer profile',
    `<form id="profile-form">
      <div class="field"><label for="profile-name">Name</label><input id="profile-name" name="name" required value="${escapeHtml(profile ? profile.name : '')}" placeholder="Contoso office"></div>
      <fieldset><legend>Applications in this profile</legend>
        ${choices.length ? choices.map((app) => `<label class="check"><input type="checkbox" name="member" value="${escapeHtml(app.guid)}" ${members.has(app.guid.toLowerCase()) ? 'checked' : ''}><span>${escapeHtml(app.name)}</span></label>`).join('') : '<span class="hint">Register applications first.</span>'}
      </fieldset>
      <span class="hint">The technician picks one profile in the deployment wizard and can add single applications on top.</span>
      <div class="modal-foot plain">
        ${profile ? '<button class="btn btn-danger" type="button" data-action="app-delete" data-guid="' + escapeHtml(profile.guid) + '">Delete</button>' : ''}
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">${profile ? 'Save' : 'Create'}</button>
      </div>
    </form>`,
    true,
  );
  $('#profile-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const dependencies = $$('input[name="member"]:checked', form).map((input) => input.value);
    if (!dependencies.length) {
      toast('Select at least one application', 'error');
      return;
    }
    // An edit keeps what the form does not show (version, platforms, ...).
    const payload = { ...(profile || {}), name: form.name.value.trim(), dependencies };
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        if (profile) await api(`/api/applications/${enc(profile.guid)}`, { method: 'PUT', body: payload });
        else await api('/api/applications', { method: 'POST', body: payload });
        toast('Customer profile saved');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function appForm(app) {
  if (app && isProfile(app)) return profileForm(app);
  const isNew = !app;
  const value = app || {
    guid: '',
    name: '',
    shortName: '',
    version: '',
    publisher: '',
    language: '',
    commandLine: '',
    workingDirectory: '',
    uninstallKey: '',
    comments: '',
    reboot: false,
    platforms: ['x86', 'x64'],
  };
  const platforms = new Set((value.platforms || []).map((p) => p.toLowerCase()));

  openModal(
    isNew ? 'New application' : `Edit ${value.name}`,
    `<form id="app-form">
      <div class="form-grid">
        <div class="field"><label for="app-name">Name</label><input id="app-name" name="name" required value="${escapeHtml(value.name)}" placeholder="7-Zip"></div>
        <div class="field"><label for="app-short">Short name</label><input id="app-short" name="shortName" value="${escapeHtml(value.shortName)}" ${isNew ? '' : 'disabled'} placeholder="7-Zip"><span class="hint">Folder under Applications\\.</span></div>
        <div class="field"><label for="app-version">Version</label><input id="app-version" name="version" value="${escapeHtml(value.version)}"></div>
        <div class="field"><label for="app-publisher">Publisher</label><input id="app-publisher" name="publisher" value="${escapeHtml(value.publisher)}"></div>
        <div class="field"><label for="app-language">Language</label><input id="app-language" name="language" value="${escapeHtml(value.language)}" placeholder="ENU"></div>
        <div class="field"><label for="app-uninstall">Uninstall key</label><input id="app-uninstall" name="uninstallKey" value="${escapeHtml(value.uninstallKey)}" placeholder="{GUID}"></div>
        <div class="field span-2"><label for="app-command">Command line</label><input id="app-command" name="commandLine" value="${escapeHtml(value.commandLine)}" placeholder="setup.exe /S"><span class="hint">Relative commands run from the working directory below.</span></div>
        <div class="field span-2"><label for="app-working">Working directory</label><input id="app-working" name="workingDirectory" value="${escapeHtml(value.workingDirectory)}" placeholder=".\\Applications\\7-Zip"><span class="hint">Share-relative path, usually .\\Applications\\&lt;short name&gt;.</span></div>
        <div class="field span-2"><label for="app-comments">Comments</label><textarea id="app-comments" name="comments" rows="3">${escapeHtml(value.comments)}</textarea></div>
      </div>
      <fieldset><legend>Platforms</legend>
        <label class="check"><input type="checkbox" name="platform" value="x86" ${platforms.has('x86') ? 'checked' : ''}><span>x86</span></label>
        <label class="check"><input type="checkbox" name="platform" value="x64" ${platforms.has('x64') ? 'checked' : ''}><span>x64</span></label>
      </fieldset>
      <label class="check"><input type="checkbox" name="reboot" ${value.reboot ? 'checked' : ''}><span>Requests a reboot after installation</span></label>
      <div class="modal-foot plain">
        ${isNew ? '' : '<button class="btn btn-danger" type="button" data-action="app-delete" data-guid="' + escapeHtml(app.guid) + '">Delete</button>'}
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">${isNew ? 'Create' : 'Save'}</button>
      </div>
    </form>`,
    true,
  );

  $('#app-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const payload = {
      name: form.name.value.trim(),
      shortName: form.shortName ? form.shortName.value.trim() : '',
      version: form.version.value.trim(),
      publisher: form.publisher.value.trim(),
      language: form.language.value.trim(),
      commandLine: form.commandLine.value.trim(),
      workingDirectory: form.workingDirectory.value.trim(),
      uninstallKey: form.uninstallKey.value.trim(),
      comments: form.comments.value.trim(),
      reboot: form.reboot.checked,
      platforms: $$('input[name="platform"]:checked', form).map((input) => input.value),
      dependencies: isNew ? [] : app.dependencies || [],
    };
    if (!payload.platforms.length) return toast('Select at least one platform.', 'error');
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        if (isNew) await api('/api/applications', { method: 'POST', body: payload });
        else await api(`/api/applications/${enc(app.guid)}`, { method: 'PUT', body: payload });
        toast('Application saved');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}
