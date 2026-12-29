'use strict';

// Applications page: grid, record pane, customer profiles and the actions for a selection.
// Classic scripts loaded in order by index.html: they share one global scope.

// A customer profile is an application that only lists other applications (a bundle).
// The deployment wizard offers profiles in their own list.
function isProfile(app) {
  return (app.dependencies || []).length > 0 && !app.commandLine;
}

const WINGET_MARK = 'winget:';
const isWinget = (app) => (app.comments || '').startsWith(WINGET_MARK);

function compareVersions(a, b) {
  const parts = (text) => String(text).split(/[^0-9a-z]+/i).filter(Boolean);
  const left = parts(a), right = parts(b);
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    const order = String(left[i] ?? 0).localeCompare(String(right[i] ?? 0), undefined, { numeric: true });
    if (order) return order;
  }
  return 0;
}

const latestVersion = (app, versions) => versions.find((v) => catalogKey(v.guid) === catalogKey(app.guid))?.latest || '';

function isOutdated(app, versions) {
  const latest = latestVersion(app, versions);
  return Boolean(latest && app.version) && compareVersions(latest, app.version) > 0;
}

// Everything the page shows beside the catalog entry, by catalog key.
let appContext = { versions: [], uses: new Map(), seconds: new Map(), cache: [] };

function usesOfApps(apps, sequences, machines) {
  const uses = new Map(apps.map((app) => [catalogKey(app.guid), { sequences: [], profiles: [], machines: [] }]));
  for (const ts of sequences) {
    ts.applications.forEach((guid, index) => uses.get(catalogKey(guid))?.sequences.push({ id: ts.id, name: ts.name, position: index + 1, of: ts.applications.length }));
  }
  for (const app of apps) (app.dependencies || []).forEach((guid) => uses.get(catalogKey(guid))?.profiles.push(app));
  for (const machine of machines) {
    machine.applications.forEach((guid) => uses.get(catalogKey(guid))?.machines.push(machine.guid));
  }
  return uses;
}

// The average of the kept runs, by the name of the install step.
function installSeconds(runs) {
  const sums = new Map();
  for (const run of runs) {
    for (const { name, seconds } of run.installs || []) {
      const sum = sums.get(name.toLowerCase()) || { total: 0, runs: 0 };
      sums.set(name.toLowerCase(), { total: sum.total + seconds, runs: sum.runs + 1 });
    }
  }
  return sums;
}

const usesOf = (app) => appContext.uses.get(catalogKey(app.guid)) || { sequences: [], profiles: [], machines: [] };
const averageOf = (app) => { const sum = appContext.seconds.get(app.name.toLowerCase()); return sum ? sum.total / sum.runs : 0; };
// Also one whose version was never recorded.
const canUpdate = (app) => isOutdated(app, appContext.versions) || Boolean(!app.version && latestVersion(app, appContext.versions));
const usedText = (app) => {
  const use = usesOf(app);
  return [use.sequences.length && plural(use.sequences.length, 'sequence'), use.profiles.length && plural(use.profiles.length, 'profile'), use.machines.length && plural(use.machines.length, 'machine')].filter(Boolean).join(', ');
};

const appColumns = [
  { key: 'name', label: 'Name', width: 190, value: (a) => a.name, html: (a) => `<strong>${escapeHtml(a.name)}</strong>${isProfile(a) ? ` ${badge('Profile')}` : ''}${a.replacedBy ? ` ${badge('Replaced')}` : ''}` },
  { key: 'publisher', label: 'Publisher', width: 130, value: (a) => a.publisher },
  { key: 'version', label: 'Version', width: 100, value: (a) => a.version, html: (a) => a.version && `<span class="mono">${escapeHtml(a.version)}</span>` },
  { key: 'latest', label: 'winget', width: 110, value: (a) => latestVersion(a, appContext.versions),
    html: (a) => { const latest = latestVersion(a, appContext.versions); return latest ? `<span class="mono ${isOutdated(a, appContext.versions) ? 'warn' : 'muted'}">${escapeHtml(latest)}</span>` : `<span class="muted">${isWinget(a) ? 'Not listed' : '—'}</span>`; } },
  { key: 'command', label: 'Command line', width: 260, value: (a) => (isProfile(a) ? plural(a.dependencies.length, 'application') : a.commandLine), html: (a) => (isProfile(a) ? plural(a.dependencies.length, 'application') : a.commandLine && `<span class="mono truncate" title="${escapeHtml(a.commandLine)}">${escapeHtml(a.commandLine)}</span>`) },
  { key: 'payload', label: 'Payload', width: 86, filter: false, value: (a) => payloadOf(a), html: (a) => ({ Present: badge('Present', 'ok'), Kept: badge('On share', 'ok'), Missing: badge('Missing', 'error') })[payloadOf(a)] || `<span class="muted">${payloadOf(a)}</span>` },
  { key: 'installers', label: 'Installer hashes', width: 130, value: (a) => pinText(a), html: (a) => pinHtml(a) },
  { key: 'reboot', label: 'Reboot', width: 62, filter: false, value: (a) => (a.reboot ? 'Yes' : 'No'), html: (a) => (a.reboot ? 'Yes' : '<span class="muted">No</span>') },
  { key: 'time', label: 'Est. time', width: 74, num: true, filter: false, value: (a) => Math.round(averageOf(a)), html: (a) => { const sum = appContext.seconds.get(a.name.toLowerCase()); return sum ? `<span title="Average of ${plural(sum.runs, 'run')}">${sum.total / sum.runs < 60 ? '< 1' : Math.round(sum.total / sum.runs / 60)} min</span>` : '<span class="muted">—</span>'; } },
  availableColumn,
  { key: 'used', label: 'Used by', width: 150, value: usedText, html: (a) => escapeHtml(usedText(a)) || '<span class="muted">Unused</span>' },
];

function payloadOf(app) {
  if (isProfile(app)) return 'Bundle';
  if (cacheOf(app)?.complete) return 'Kept';
  if (isWinget(app)) return 'Download';
  if (app.folderExists) return 'Present';
  if (!app.source && !app.workingDirectory && app.commandLine) return 'Command';
  return 'Missing';
}

let appGrid = null;

async function loadApps() {
  const [apps, sequences, machines, versions, runs, cache] = await Promise.all([api('/api/applications'), api('/api/task-sequences'), optional('/api/machines', []), optional('/api/winget/versions', []), optional('/api/finish', []), optional('/api/winget/cache', []), loadSiteContent()]);
  state.apps = apps;
  state.sequences = sequences;
  appContext = { versions, uses: usesOfApps(apps, sequences, machines), seconds: installSeconds(runs), cache };
}

// Something else was saved while the open record holds unsaved text: the rows follow, the text stays.
async function refreshRows() {
  if ($('#site-form')) return refreshSites().catch(showError);
  if (!$('#app-record')) return;
  try {
    await loadApps();
    appGrid.update(state.apps);
  } catch (error) {
    showError(error);
  }
}

async function viewApplications([part]) {
  await loadApps();
  const { apps } = state;
  if (routeMoved && part) {
    if (['installers', 'profiles', 'outdated', 'missing', 'changed', 'replaced'].includes(part)) rememberOpen('applications', null, part);
    else rememberOpen('applications', apps.find((app) => catalogKey(app.guid) === catalogKey(part))?.guid);
  }
  setPage('Applications', '', [
    tool('app-new', 'plus', 'New', { main: true, need: 'apps:write' }),
    tool('app-upload', 'upload', 'Upload installer', { need: 'apps:write' }),
    tool('', 'box', 'Add from winget', { need: 'apps:write', href: '#/winget' }),
    tool('profile-new', 'layers', 'New customer profile', { need: 'apps:write' }),
    tool('winget-refresh', 'refresh', 'Refresh catalog', { need: 'apps:write' }),
    tool('grid-export', 'download', 'Export grid'),
  ].join(''));
  setView('<div id="app-list" class="fill"></div>');
  appGrid = createGrid($('#app-list'), {
    id: 'applications',
    label: 'Applications',
    rows: apps,
    key: (app) => app.guid,
    cols: appColumns,
    select: true,
    bar: $('#page-filters'),
    chips: [
      { id: 'installers', label: 'Installers', test: (a) => !isProfile(a) },
      { id: 'profiles', label: 'Customer profiles', test: isProfile },
      { id: 'x64', label: 'Platform x64', test: (a) => a.platforms.some((p) => p.toLowerCase() === 'x64') },
      { id: 'outdated', label: 'Newer version in winget', test: (a) => isOutdated(a, appContext.versions) },
      { id: 'reboot', label: 'Requests a reboot', test: (a) => a.reboot },
      { id: 'missing', label: 'Payload missing', test: (a) => payloadOf(a) === 'Missing' },
      { id: 'changed', label: 'Installer changed', test: (a) => pinOf(a)?.changed > 0 },
      { id: 'replaced', label: 'Replaced', test: (a) => Boolean(a.replacedBy) },
      availableChip,
    ],
    bulk: () => [
      tool('app-update', 'refresh', 'Update from winget', { main: true, need: 'apps:write' }),
      tool('app-sequence', 'list', 'Add to sequence', { need: 'sequences:write' }),
      tool('app-bundle', 'layers', 'Bundle as customer profile', { need: 'apps:write' }),
      tool('pins-record', 'check', 'Record hashes', { need: 'apps:write' }),
      tool('cache-set', 'disc', 'Keep on share', { need: 'apps:write' }),
      ...(siteContent.sites.length ? [tool('app-release', 'server', 'Available at', { need: 'sites:write' })] : []),
      tool('app-export', 'download', 'Export rows'),
      '<button type="button" class="btn err" data-need="apps:write delete" data-action="app-remove">Remove</button>',
    ].join(''),
    menu: (app) => [
      { label: 'Open record', run: () => appGrid.openRow(app) },
      { label: 'Add to sequence', need: 'sequences:write', run: () => addToSequences([app]) },
      ...(siteContent.sites.length ? [{ label: 'Available at', need: 'sites:write', run: () => releaseForm({ applications: [app] }) }] : []),
      ...(isProfile(app) ? [] : [{ label: 'Upload files', need: 'apps:write', run: () => uploadForm(app) }]),
      ...(app.folderExists ? [{ label: 'Suggest a command line', need: 'apps:write', run: () => suggestCommand(app) }] : []),
      ...(canUpdate(app) ? [{ label: 'Update from winget', need: 'apps:write', run: () => updateFromWinget([app]) }] : []),
      ...(isWinget(app) ? [{ label: 'Keep installer on the share', need: 'apps:write', run: () => wingetCacheForm([app]) }] : []),
      ...(pinOf(app)?.files ? [{ label: 'Record installer hashes', need: 'apps:write', run: () => pinInstallers([app], true) }] : []),
      ...(isProfile(app) ? [] : [{ label: 'Replace by another application', need: 'apps:write', run: () => replaceForm(app) }]),
      '-',
      ...(app.commandLine ? [{ label: 'Copy command line', run: () => copyText(app.commandLine, 'Command line copied') }] : []),
      { label: 'Copy row', run: () => copyRow(appColumns, app) },
      '-',
      { label: 'Remove', danger: true, need: 'apps:write delete', run: () => removeApps([app]) },
    ],
    record: {
      title: (app) => app.name,
      note: (app) => app.guid,
      actions: (app) => `${isProfile(app) ? '' : `<button type="button" class="btn" data-need="apps:write" data-action="app-files" data-guid="${escapeHtml(app.guid)}">Upload files</button>`}
        <button type="button" class="btn" data-need="apps:write delete" data-action="app-delete" data-guid="${escapeHtml(app.guid)}">Remove</button>
        <button type="submit" class="btn btn-primary" data-need="apps:write" form="app-record">Save</button>`,
      html: appRecord,
      wire: wireAppRecord,
      dirty: recordChanged,
    },
    empty: {
      title: 'No applications yet',
      text: 'Register an application, then add it to a task sequence. Payloads live in the Applications folder of the share.',
      action: '<button type="button" class="btn btn-primary" data-need="apps:write" data-action="app-new">New application</button>',
    },
  });
  exportGrid = () => appGrid.export('rdt-applications.csv');
  loadPins();
}

// ----- fields shared by the record pane and the dialogs ----------------------

const formText = (form) => new URLSearchParams(new FormData(form)).toString();
// A form that is for reading only has its fields disabled, which FormData leaves out.
const recordChanged = () => {
  if (stepsDirty() || changedInputs().length) return true;
  const form = $('#app-record');
  return Boolean(form) && allowed({ need: 'apps:write' }) && formText(form) !== form.dataset.saved;
};
// False to stay, else what to call when the action fails and the text stays on the screen after all.
function leaveRecord() {
  if (!recordChanged()) return () => {};
  if (!confirm(t('Discard the changes to this record?'))) return false;
  if (stepsDirty()) return discardSteps();
  const inputs = changedInputs().map((root) => [root, root.dataset.saved]);
  if (inputs.length) {
    inputs.forEach(([root]) => guardInput(root));
    return () => inputs.forEach(([root, was]) => { root.dataset.saved = was; });
  }
  const form = $('#app-record');
  const { saved } = form.dataset;
  form.dataset.saved = formText(form); // Given up: the next redraw need not keep it.
  return () => { form.dataset.saved = saved; };
}
const newApp = { guid: '', name: '', shortName: '', version: '', publisher: '', language: '', commandLine: '', workingDirectory: '', uninstallKey: '', comments: '', reboot: false, platforms: ['x86', 'x64'], dependencies: [], contentPaths: [], uninstallCommand: '', runFromShare: false };

function appFields(value, prefix, isNew) {
  const platforms = new Set((value.platforms || []).map((p) => p.toLowerCase()));
  const field = (name, label, { wide = false, code = false, attributes = '', hint = '' } = {}) => `<div class="field ${wide ? 'span-2' : ''}"><label for="${prefix}-${name}">${label}</label>
    <input type="text" id="${prefix}-${name}" name="${name}" class="${code ? 'mono' : ''}" value="${escapeHtml(value[name])}" ${attributes}>${hint ? `<span class="hint">${hint}</span>` : ''}</div>`;
  return `<div class="form-grid">
    ${field('name', 'Name', { attributes: 'required placeholder="7-Zip"' })}
    ${field('publisher', 'Publisher')}
    ${field('version', 'Version')}
    ${field('language', 'Language', { attributes: 'placeholder="ENU"' })}
    ${field('shortName', 'Short name', { attributes: `${isNew ? '' : 'disabled'} placeholder="7-Zip"`, hint: isNew ? 'Folder under Applications\\.' : '' })}
    ${field('uninstallKey', 'Uninstall key', { attributes: 'placeholder="{GUID}"' })}
    ${field('uninstallCommand', 'Uninstall command', { wide: true, code: true, attributes: 'placeholder="msiexec /x {GUID} /qn /norestart"', hint: isNew ? 'For the day another application replaces it. Empty: Windows is asked by the uninstall key.' : '' })}
    ${field('commandLine', 'Command line', { wide: true, code: true, attributes: 'placeholder="setup.exe /S"', hint: isNew ? 'Relative commands run from the working directory below.' : '' })}
    ${field('workingDirectory', 'Working dir', { wide: true, code: true, attributes: 'placeholder=".\\Applications\\7-Zip"', hint: isNew ? 'Share-relative path, usually .\\Applications\\&lt;short name&gt;.' : '' })}
    <div class="field span-2"><label for="${prefix}-contentPaths">Also reads</label><textarea id="${prefix}-contentPaths" name="contentPaths" class="mono" rows="2" placeholder="Applications\\Fonts">${escapeHtml((value.contentPaths || []).join('\n'))}</textarea>${isNew ? '<span class="hint">Further folders of the share, one per line. An rdt-anywhere agent fetches them with the application. Folders that its scripts name are found by themselves.</span>' : ''}</div>
    <div class="field span-2"><label for="${prefix}-comments">Comments</label><textarea id="${prefix}-comments" name="comments" rows="2">${escapeHtml(value.comments)}</textarea></div>
    <div class="field span-2"><span class="label">Options</span><span class="options">
      <label class="check"><input type="checkbox" name="platform" value="x86" ${platforms.has('x86') ? 'checked' : ''}><span>x86</span></label>
      <label class="check"><input type="checkbox" name="platform" value="x64" ${platforms.has('x64') ? 'checked' : ''}><span>x64</span></label>
      <label class="check"><input type="checkbox" name="reboot" ${value.reboot ? 'checked' : ''}><span>Requests a reboot</span></label>
      <label class="check" title="With parallel downloads an application runs from a copy on the PC. Tick this when it needs the path of the share."><input type="checkbox" name="runFromShare" ${value.runFromShare ? 'checked' : ''}><span>Needs the share path</span></label></span></div>
    <div class="span-2">${siteField(value.sites, prefix)}</div>
  </div>`;
}

function profileFields(value, chosen, prefix) {
  const members = new Set(chosen.map(catalogKey));
  // Other profiles are not offered, but one that is already a member stays, or saving would drop it.
  const choices = state.apps.filter((app) => catalogKey(app.guid) !== catalogKey(value.guid) && (!isProfile(app) || members.has(catalogKey(app.guid))));
  return `<div class="field"><label for="${prefix}-name">Name</label><input type="text" id="${prefix}-name" name="name" required value="${escapeHtml(value.name)}" placeholder="Contoso office"></div>
    <fieldset><legend>Applications in this profile</legend>
      ${choices.length ? `<div class="app-order-list" id="${prefix}-members">${applicationChoices(choices, chosen, 'member')}</div>` : '<span class="hint">Register applications first.</span>'}
    </fieldset>${siteField(value.sites, prefix)}`;
}

// The body for the API, or null after telling the user what is missing.
function readApp(form, app) {
  const sites = readSites(form);
  if (sites === null) return null;
  // Applications can have been removed since the form was drawn.
  const known = (guid) => state.apps.some((entry) => catalogKey(entry.guid) === catalogKey(guid));
  if (form.id === 'profile-form' || (app && isProfile(app))) {
    const dependencies = $$('input[name="member"]:checked', form).map((input) => input.value).filter(known);
    if (!dependencies.length) return toast('Select at least one application', 'error'), null;
    // An edit keeps what the form does not show (version, platforms, ...).
    return { ...(app || {}), name: form.elements.name.value.trim(), dependencies, sites };
  }
  const platforms = $$('input[name="platform"]:checked', form).map((input) => input.value);
  if (!platforms.length) return toast('Select at least one platform.', 'error'), null;
  const text = (name) => form.elements[name].value.trim();
  return {
    ...Object.fromEntries(['name', 'shortName', 'version', 'publisher', 'language', 'commandLine', 'workingDirectory', 'uninstallKey', 'uninstallCommand', 'comments'].map((name) => [name, text(name)])),
    runFromShare: form.elements.runFromShare.checked,
    reboot: form.elements.reboot.checked,
    platforms,
    dependencies: (app?.dependencies || []).filter(known),
    contentPaths: text('contentPaths').split('\n').map((line) => line.trim()).filter(Boolean),
    sites,
    revision: app?.revision,
  };
}

async function saveApp(form, app, button, message) {
  const payload = readApp(form, app);
  if (!payload) return;
  const sent = formText(form);
  await withBusy(button, async () => {
    try {
      const saved = app
        ? await api(`/api/applications/${enc(app.guid)}`, { method: 'PUT', body: payload })
        : await api('/api/applications', { method: 'POST', body: payload });
      form.dataset.saved = sent;
      toast(message);
      closeModal();
      await render();
      showGaps(saved.siteGaps);
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

// ----- record pane -----------------------------------------------------------

let recordTab = 'used';

function appRecord(app) {
  const use = usesOf(app);
  const count = use.sequences.length + use.profiles.length + use.machines.length;
  return `<div class="record-cols wide-left"><form id="app-record" class="dense" data-edit="apps:write">${isProfile(app) ? profileFields(app, app.dependencies, 'record') : appFields(app, 'record', false)}</form>
    <div class="tabs"><div role="tablist" aria-label="Details">${[['used', `Used by ${count}`], ['versions', 'Versions'], ['files', 'Installers'], ['xml', 'XML']]
      .map(([id, label]) => `<button type="button" role="tab" id="tab-${id}" data-tab="${id}" aria-controls="tab-panel" aria-selected="${recordTab === id}" tabindex="${recordTab === id ? 0 : -1}">${label}</button>`).join('')}</div>
      <div id="tab-panel" role="tabpanel" aria-labelledby="tab-${recordTab}"></div></div></div>`;
}

function wireAppRecord(element, app) {
  const form = $('#app-record', element);
  syncAppOrder($('.app-order-list', form));
  form.dataset.saved = formText(form);
  lockForms();
  form.onsubmit = (event) => {
    event.preventDefault();
    saveApp(form, app, $('[form="app-record"]', element), `${app.name} saved`);
  };
  const tabs = $$('[role="tab"]', element);
  const show = (id) => {
    recordTab = id;
    tabs.forEach((tab) => { tab.setAttribute('aria-selected', String(tab.dataset.tab === id)); tab.tabIndex = tab.dataset.tab === id ? 0 : -1; });
    $('#tab-panel', element).setAttribute('aria-labelledby', `tab-${id}`);
    drawTab($('#tab-panel', element), app, id);
  };
  tabs.forEach((tab, index) => {
    tab.onclick = () => show(tab.dataset.tab);
    tab.onkeydown = (event) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      if (!step) return;
      const next = tabs[(index + step + tabs.length) % tabs.length];
      next.focus();
      show(next.dataset.tab);
    };
  });
  show(recordTab);
}

async function drawTab(panel, app, id) {
  if (id === 'used') {
    const use = usesOf(app);
    const next = replacementOf(app);
    panel.innerHTML = `${next ? `<p class="pad">Replaced by <a href="#/applications/${enc(next.guid)}">${escapeHtml(next.name)}</a>: PCs install that one instead.</p>` : ''}<table class="g"><tbody>${[
      ...use.sequences.map((ts) => `<tr><td class="mono"><a href="#/task-sequences/${enc(ts.id)}">${escapeHtml(ts.id)}</a></td><td>${escapeHtml(ts.name)}</td><td class="num muted">position ${ts.position} of ${ts.of}</td></tr>`),
      ...use.profiles.map((profile) => `<tr><td>Profile</td><td><a href="#/applications/${enc(profile.guid)}">${escapeHtml(profile.name)}</a></td><td></td></tr>`),
      ...(use.machines.length ? [`<tr><td>Machines</td><td><a href="#/machines">${plural(use.machines.length, 'machine record')}</a></td><td></td></tr>`] : []),
    ].join('') || '<tr class="none"><td>Nothing installs it. The deployment wizard still offers it.</td></tr>'}</tbody></table>`;
  } else if (id === 'versions') {
    const latest = latestVersion(app, appContext.versions);
    panel.innerHTML = `<table class="g"><tbody><tr><td>On the share</td><td class="mono">${escapeHtml(app.version || 'not recorded')}</td></tr>
        <tr><td>winget catalog</td><td class="mono">${escapeHtml(latest || (isWinget(app) ? 'not listed' : 'not from winget'))}</td></tr>${cachePart(app)}</tbody></table>
      ${canUpdate(app) ? `<div class="pad"><button type="button" class="btn btn-primary" data-need="apps:write" data-action="app-update-one" data-guid="${escapeHtml(app.guid)}">Update to ${escapeHtml(latest)}</button>
        <p class="hint">Records the version and moves a pinned --version. Without a pin the PC installs the newest package anyway.</p></div>` : ''}`;
  } else if (id === 'files') {
    await drawInstallers(panel, app);
  } else {
    panel.innerHTML = '<p class="pad muted">Loading…</p>';
    try {
      const { xml } = await api(`/api/applications/${enc(app.guid)}/xml`);
      if (panel.isConnected && recordTab === 'xml') panel.innerHTML = `<pre class="code">${escapeHtml(xml)}</pre>`;
    } catch (error) {
      if (panel.isConnected && recordTab === 'xml' && error.name !== 'AbortError') panel.innerHTML = banner('error', error.message);
    }
  }
}

// ----- dialogs and actions for one or many -----------------------------------

async function withApps(open) {
  try {
    state.apps = await api('/api/applications');
    open();
  } catch (error) {
    showError(error);
  }
}

function appForm() {
  openModal('New application', `<form id="app-form">${appFields(newApp, 'app', true)}
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Create</button></div></form>`, true);
  $('#app-form').onsubmit = (event) => {
    event.preventDefault();
    saveApp(event.currentTarget, null, $('#app-form [type="submit"]'), 'Application saved');
  };
}

function profileForm(chosen = []) {
  openModal('New customer profile', `<form id="profile-form">${profileFields({ guid: '', name: '' }, chosen, 'profile')}
    <span class="hint">The technician picks one profile in the deployment wizard and can add single applications on top.</span>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Create</button></div></form>`, true);
  syncAppOrder($('#profile-members'));
  $('#profile-form').onsubmit = (event) => {
    event.preventDefault();
    saveApp(event.currentTarget, null, $('#profile-form [type="submit"]'), 'Customer profile saved');
  };
}

async function updateFromWinget(apps, button) {
  const chosen = apps.filter(canUpdate);
  if (!chosen.length) return toast('No selected application has a newer version in the winget catalog.', 'error');
  const keepText = leaveRecord(); // Saved later, the text would bring the old version back.
  if (!keepText) return;
  await withBusy(button, async () => {
    try {
      const updated = await api('/api/winget/update', { method: 'POST', body: { guids: chosen.map((app) => app.guid) } });
      toast(updated.length === 1 ? `${updated[0].name} updated to ${updated[0].version}` : `${updated.length} applications updated to the catalog version`);
      render();
    } catch (error) {
      keepText();
      toast(error.message, 'error');
    }
  });
}

// Only guided sequences: the builder must be able to write the sequence back without losing anything.
function addToSequences(apps) {
  const names = apps.map((app) => app.name).join(', ');
  openModal('Add to sequence', `<form id="sequence-add"><p><b>${escapeHtml(names)}</b> ${apps.length === 1 ? 'is' : 'are'} installed last, in the order of the catalog. Change the order in the sequence.</p>
    <fieldset><legend>Task sequences</legend>${state.sequences.map((ts) => {
      const missing = apps.filter((app) => !ts.applications.some((guid) => catalogKey(guid) === catalogKey(app.guid))).length;
      const note = !ts.editable ? 'Edit its steps on its page' : missing ? '' : 'Already installs it';
      return `<label class="check"><input type="checkbox" name="ts" value="${escapeHtml(ts.id)}" ${note ? 'disabled' : ''}><span>${escapeHtml(ts.name || ts.id)}<small>${escapeHtml(note || ts.id)}</small></span></label>`;
    }).join('') || '<span class="hint">No task sequences yet.</span>'}</fieldset>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Add</button></div></form>`);
  $('#sequence-add').onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const ids = $$('input[name="ts"]:checked', form).map((input) => input.value);
    if (!ids.length) return toast('Select at least one task sequence', 'error');
    withBusy($('[type="submit"]', form), async () => {
      try {
        await api('/api/applications/sequences', { method: 'POST', body: { guids: apps.map((app) => app.guid), sequences: ids } });
        toast(`Added to ${plural(ids.length, 'sequence')}`);
      } catch (error) {
        toast(error.message, 'error');
      }
      if (form.isConnected) render();
    });
  };
}

function removeApps(apps) {
  const one = apps.length === 1;
  const it = one ? 'it' : 'them';
  const sequences = new Map(apps.flatMap((app) => usesOf(app).sequences.map((ts) => [ts.id, ts.name])));
  const machines = new Set(apps.flatMap((app) => usesOf(app).machines)).size;
  const profiles = new Set(apps.flatMap((app) => usesOf(app).profiles).filter((profile) => !apps.some((app) => app.guid === profile.guid)).map((profile) => profile.name));
  const places = [sequences.size && (sequences.size === 1 ? 'this sequence' : `these ${sequences.size} sequences`), machines && 'the machine records that name it'].filter(Boolean).join(' and ');
  confirmRemove({
    title: one ? 'Remove application' : `Remove ${apps.length} applications`,
    body: `<p><b>${escapeHtml(apps.map((app) => `${app.name} ${app.version || ''}`.trim()).join(', '))}</b> ${one ? 'leaves' : 'leave'} the catalog. The Applications folder is kept.</p>
      ${sequences.size ? `<p>${sequences.size === 1 ? 'A sequence' : 'Sequences'} still install${sequences.size === 1 ? 's' : ''} ${it}:</p><table class="g boxed"><tbody>${[...sequences].map(([id, name]) => `<tr><td class="mono">${escapeHtml(id)}</td><td>${escapeHtml(name)}</td></tr>`).join('')}</tbody></table>` : `<p>No sequence installs ${it}.</p>`}
      ${machines ? `<p>${plural(machines, 'machine record')} ${machines === 1 ? 'assigns' : 'assign'} ${it} directly.</p>` : ''}
      ${profiles.size ? `<p>${escapeHtml([...profiles].join(', '))} ${profiles.size === 1 ? 'keeps' : 'keep'} the other members.</p>` : ''}`,
    also: places && `Also take ${it} out of ${places}`,
    run: async () => {
      await api('/api/applications/remove', { method: 'POST', body: { guids: apps.map((app) => app.guid), detach: Boolean(places) } });
      toast(one ? `${apps[0].name} removed` : `${apps.length} applications removed`);
      render();
    },
  });
}

const appByGuid = (guid) => state.apps.find((app) => app.guid === guid);
