'use strict';

// More about applications: recorded installer hashes, winget installers on the share and replacements.
// Classic scripts loaded in order by index.html: they share one global scope.

// By catalog key; empty until the server has looked through the folders.
let installerPins = new Map();
const pinOf = (app) => installerPins.get(catalogKey(app.guid));
const cacheOf = (app) => appContext.cache.find((entry) => catalogKey(entry.guid) === catalogKey(app.guid));
const replacementOf = (app) => app.replacedBy && state.apps.find((other) => catalogKey(other.guid) === catalogKey(app.replacedBy));

function pinText(app) {
  const pin = pinOf(app);
  if (!pin || !pin.files) return '';
  if (pin.changed) return `${pin.changed} changed`;
  return pin.recorded ? `${pin.recorded} of ${pin.files} recorded` : 'Not recorded';
}
const pinHtml = (app) => {
  const pin = pinOf(app), text = pinText(app);
  return text && (pin.changed ? badge(text, 'warn') : pin.recorded ? badge(text, 'ok') : `<span class="muted">${text}</span>`);
};

const cacheText = (app) => {
  const kept = cacheOf(app);
  if (!kept) return '';
  return kept.current ? 'On the share' : kept.version ? 'Old version on the share' : 'Not downloaded yet';
};

// Looking through every folder can take a while: the page does not wait for it.
async function loadPins() {
  try {
    const list = await api('/api/applications/pins');
    installerPins = new Map(list.map((entry) => [catalogKey(entry.guid), entry]));
    if (currentRoute().name === 'applications') appGrid?.draw();
  } catch (error) {
    if (error.name !== 'AbortError') toast(error.message, 'error');
  }
}

// Follows a run until it ends. The page may change meanwhile.
async function followRun({ job, run }, done) {
  for (;;) {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    let data;
    try {
      data = await (await request(`/api/jobs/${enc(job)}/runs/${enc(run)}`)).json();
    } catch (error) {
      if ([401, 404].includes(error.status)) return;
      continue;
    }
    if (data.outcome === 'running') continue;
    toast(data.text || data.outcome, data.outcome === 'done' ? 'ok' : 'error');
    return done?.(data);
  }
}

const redrawApps = () => { if (currentRoute().name === 'applications' && modalRoot.hidden) render(); };

async function pinInstallers(apps, pin, button) {
  await withBusy(button, async () => {
    try {
      const answer = await api('/api/applications/pins', { method: 'POST', body: { guids: apps.map((app) => app.guid), pin } });
      if (answer.run) {
        toast(`Reading the installers of ${plural(apps.length, 'application')}`, 'info');
        followRun(answer, redrawApps);
      } else {
        toast(`${plural(answer.removed, 'record')} removed. These installers are no longer checked.`);
        redrawApps();
      }
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

const installerStates = { recorded: ['Recorded', 'ok'], outdated: ['Changed', 'warn'], missing: ['Missing', 'error'], none: ['Not recorded', ''] };

async function drawInstallers(panel, app) {
  panel.innerHTML = '<p class="pad muted">Loading…</p>';
  try {
    const { folder, files } = await api(`/api/applications/${enc(app.guid)}/files`);
    if (!panel.isConnected || recordTab !== 'files') return;
    const known = files.some((file) => file.state !== 'none');
    panel.innerHTML = `<table class="g"><tbody>${files.map((file) => `<tr><td class="mono"><span class="truncate" title="${escapeHtml(file.path)}">${escapeHtml(file.path)}</span></td>
        <td>${badge(...installerStates[file.state])}</td><td class="num mono">${file.size ? formatBytes(file.size) : ''}</td>
        <td class="mono muted" title="${escapeHtml(file.sha256)}">${escapeHtml(file.sha256.slice(0, 12))}</td></tr>`).join('')
        || `<tr class="none"><td>No installer in ${escapeHtml(folder || 'a folder of its own')}.</td></tr>`}</tbody></table>
      ${files.length ? `<div class="pad"><button type="button" class="btn" data-need="admin" data-action="pins-record-one" data-guid="${escapeHtml(app.guid)}">Record hashes</button>
        ${known ? `<button type="button" class="btn" data-need="admin" data-action="pins-remove-one" data-guid="${escapeHtml(app.guid)}">Remove records</button>` : ''}
        <p class="hint">A PC compares recorded files right before it runs the application and does not start one that was changed. Record them again after you replaced an installer.</p></div>` : ''}`;
  } catch (error) {
    if (panel.isConnected && recordTab === 'files' && error.name !== 'AbortError') panel.innerHTML = banner('error', error.message);
  }
}

// ----- winget installers on the share ----------------------------------------

const cacheModes = { prefer: 'From the share, from the internet when a file is missing', only: 'From the share only', off: 'From the internet, as winget does it' };

function cachePart(app) {
  if (!isWinget(app)) return '';
  const kept = cacheOf(app);
  const facts = kept?.version ? `${kept.version} for ${kept.architectures.join(', ')}, downloaded ${formatDate(kept.downloaded)}` : 'nothing yet';
  return `<tr><td>Installed</td><td>${escapeHtml(cacheModes[app.wingetCache || 'off'])}</td></tr>
    ${kept ? `<tr><td>Kept on the share</td><td>${escapeHtml(facts)} ${kept.current ? badge('Current', 'ok') : badge(kept.version ? 'Belongs to another version' : 'Not downloaded', 'warn')}</td></tr>` : ''}`;
}

function wingetCacheForm(apps) {
  const chosen = apps.filter(isWinget);
  if (!chosen.length) return toast('Select applications that come from winget.', 'error');
  const mode = chosen[0].wingetCache || 'prefer';
  openModal('winget installers on the share', `<form id="cache-form"><p><b>${escapeHtml(chosen.map((app) => app.name).join(', '))}</b></p>
    <fieldset><legend>PCs install ${chosen.length === 1 ? 'it' : 'them'}</legend>${Object.entries(cacheModes).map(([id, label]) => `<label class="check"><input type="radio" name="mode" value="${id}" ${id === mode ? 'checked' : ''}><span>${escapeHtml(label)}</span></label>`).join('')}</fieldset>
    <p class="hint">The server downloads the installer that winget names, checks its SHA-256 and keeps it in the folder of the application, with everything the package needs. PCs then need neither winget nor the internet.
      <a href="#/jobs/winget-cache">The job</a> fetches new versions and says which architectures are kept.</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Save</button></div></form>`);
  $('#cache-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('#cache-form [type="submit"]'), async () => {
      try {
        const answer = await api('/api/winget/cache', { method: 'POST', body: { guids: chosen.map((app) => app.guid), mode: $('#cache-form').elements.mode.value } });
        if (answer.run) followRun(answer, redrawApps);
        toast(answer.run ? 'Downloading the installers' : answer.inUse?.length ? `Saved. A PC still uses files of ${answer.inUse.join(', ')}: they stay.` : 'Saved. The kept installers are removed.', answer.run ? 'info' : 'ok');
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

// ----- replaced by another application ----------------------------------------

function replaceForm(app) {
  const use = usesOf(app);
  const places = [use.sequences.length && plural(use.sequences.length, 'sequence'), use.profiles.length && plural(use.profiles.length, 'profile'), use.machines.length && plural(use.machines.length, 'machine record')].filter(Boolean);
  const others = state.apps.filter((other) => other.guid !== app.guid && !isProfile(other)).sort((a, b) => compareValues(a.name, b.name));
  openModal(`Replace ${app.name}`, `<form id="replace-form">
    <div class="field"><label for="replace-by">New application</label><select id="replace-by"><option value="">None: ${app.replacedBy ? 'it is no longer replaced' : 'choose one'}</option>${others.map((other) => `<option value="${escapeHtml(other.guid)}" ${catalogKey(other.guid) === catalogKey(app.replacedBy) ? 'selected' : ''}>${escapeHtml(`${other.name} ${other.version || ''}`.trim())}</option>`).join('')}</select>
      <span class="hint">PCs install the new one wherever the old one is still named. The old entry stays in the catalog.</span></div>
    <label class="check"><input type="checkbox" id="replace-references" checked><span>Also change every place that names it<small>${escapeHtml(places.length ? `${places.join(', ')} and the rules` : 'No sequence, profile or machine record does; the rules may')}. Undo takes all of it back.</small></span></label>
    <label class="check"><input type="checkbox" id="replace-uninstall" ${app.uninstallReplaced ? 'checked' : ''}><span>Remove the old version from the PC first<small>${app.uninstallCommand ? escapeHtml(app.uninstallCommand) : app.uninstallKey ? `Windows is asked for ${escapeHtml(app.uninstallKey)}` : 'Enter its uninstall key or an uninstall command in its record, or this does nothing'}</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Save</button></div></form>`);
  $('#replace-form').onsubmit = (event) => {
    event.preventDefault();
    const by = $('#replace-by').value;
    if (!by && !app.replacedBy) return toast('Choose the new application', 'error');
    withBusy($('#replace-form [type="submit"]'), async () => {
      try {
        const done = await api(`/api/applications/${enc(app.guid)}/replace`, { method: 'POST', body: { by, references: $('#replace-references').checked, uninstall: $('#replace-uninstall').checked } });
        const changed = [done.sequences.length && plural(done.sequences.length, 'sequence'), done.profiles.length && plural(done.profiles.length, 'profile'), done.machines && plural(done.machines, 'machine record'), done.rules && plural(done.rules, 'rule')].filter(Boolean);
        toast(by ? `${app.name} is replaced${changed.length ? `; changed: ${changed.join(', ')}` : ''}` : `${app.name} is no longer replaced`);
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}
