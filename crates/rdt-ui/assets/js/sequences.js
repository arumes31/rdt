'use strict';

// Task sequence pages.
// Classic scripts loaded in order by index.html: they share one global scope.

const sequenceMode = (ts) => (!ts.exists ? 'Missing body' : ts.editable ? 'Guided' : 'Raw XML');
const machinesOf = (id) => state.machines.filter((m) => machineVar(m, 'TaskSequenceID').toLowerCase() === id.toLowerCase()).length;

const sequenceColumns = [
  { key: 'name', label: 'Name', width: 240, value: (ts) => ts.name || ts.id, html: (ts) => `<a href="#/task-sequences/${enc(ts.id)}"><strong>${escapeHtml(ts.name || ts.id)}</strong></a>` },
  { key: 'id', label: 'ID', width: 130, value: (ts) => ts.id, html: (ts) => `<span class="mono">${escapeHtml(ts.id)}</span>` },
  { key: 'os', label: 'Operating system', width: 240, value: (ts) => ts.osName },
  { key: 'mode', label: 'Mode', width: 110, value: sequenceMode, html: (ts) => (ts.exists ? badge(sequenceMode(ts)) : badge('Missing body', 'error')) },
  { key: 'apps', label: 'Apps', width: 56, num: true, filter: false, value: (ts) => ts.applicationCount },
  { key: 'steps', label: 'Steps', width: 56, num: true, filter: false, value: (ts) => ts.steps.length },
  { key: 'machines', label: 'Machines', width: 72, num: true, filter: false, value: (ts) => machinesOf(ts.id) },
  availableColumn,
  { key: 'description', label: 'Description', width: 260, value: (ts) => ts.description, html: (ts) => ts.description && `<span class="truncate" title="${escapeHtml(ts.description)}">${escapeHtml(ts.description)}</span>` },
];

async function viewSequences() {
  [state.sequences, state.machines] = await Promise.all([api('/api/task-sequences'), optional('/api/machines', []), loadSiteContent()]);
  setPage('Task sequences', 'in Control\\TaskSequences.xml', `${tool('', 'plus', 'New task sequence', { main: true, need: 'admin', href: '#/new-task-sequence' })}${tool('grid-export', 'download', 'Export grid')}`);
  setView('<div id="sequence-list" class="fill"></div>');
  const grid = createGrid($('#sequence-list'), {
    id: 'task-sequences',
    label: 'Task sequences',
    rows: state.sequences,
    key: (ts) => ts.id,
    cols: sequenceColumns,
    select: siteContent.sites.length > 0,
    bulk: () => tool('ts-release', 'server', 'Available at', { main: true, need: 'admin' }),
    bar: $('#page-filters'),
    chips: [
      { id: 'raw', label: 'Raw XML', test: (ts) => ts.exists && !ts.editable },
      { id: 'broken', label: 'Missing body', test: (ts) => !ts.exists },
      availableChip,
    ],
    menu: (ts) => [
      { label: 'Open', href: `#/task-sequences/${enc(ts.id)}` },
      ...(ts.parseable ? [{ label: 'Edit steps', need: 'admin', href: `#/task-sequences/${enc(ts.id)}/steps` }] : []),
      { label: 'Copy row', run: () => copyRow(sequenceColumns, ts) },
      { label: 'Show its deployments', run: () => filterPage('monitoring', 'monitoring', 'sequence', ts.id) },
      { label: 'Duplicate', need: 'admin', run: () => duplicateSequence(ts.id, ts.name) },
      ...(siteContent.sites.length ? [{ label: 'Available at', need: 'admin', run: () => releaseForm({ sequences: [ts] }) }] : []),
      { label: 'Versions', need: 'read', href: versionLink(`Control/${ts.id}`) },
      '-',
      { label: 'Delete', danger: true, need: 'admin', run: () => deleteSequence(ts.id) },
    ],
    empty: {
      title: 'No task sequences yet',
      text: 'Create a task sequence from an operating system, drivers, updates and applications. The result is a standard TS XML file.',
      action: '<a class="btn btn-primary" data-need="admin" href="#/new-task-sequence">New task sequence</a>',
    },
  });
  exportGrid = () => grid.export('rdt-task-sequences.csv');
}

async function deleteSequence(id) {
  // Only the warning needs them: without an answer the dialog says less, it does not fail.
  const [machines, live] = await Promise.all([optional('/api/machines', []), optional('/api/monitoring', [])]);
  state.machines = machines;
  const active = live.filter((d) => d.status === 'Running' && [id, state.sequences.find((ts) => ts.id === id)?.name].includes(d.taskSequence)).length;
  const count = machinesOf(id);
  confirmRemove({
    title: 'Delete task sequence',
    body: `<p><b>${escapeHtml(id)}</b> and its Control folder with TS.xml are removed. Payload folders are kept.</p>
      ${count ? `<p>${plural(count, 'machine record')} ${count === 1 ? 'names' : 'name'} it and will ask for a sequence in the wizard.</p>` : ''}
      ${active ? `<p>${plural(active, 'PC')} ${active === 1 ? 'is' : 'are'} deploying it right now.</p>` : ''}`,
    run: async () => {
      await api(`/api/task-sequences/${enc(id)}`, { method: 'DELETE' });
      changedInputs().forEach((root) => guardInput(root)); // Nothing is left to save them to.
      toast(`Task sequence ${id} deleted`);
      if (location.hash === '#/task-sequences') render();
      else location.hash = '#/task-sequences';
    },
  });
}

function duplicateSequence(id, name = $('#page-title').textContent) {
  openModal('Duplicate task sequence', `<form id="duplicate-form"><p>The copy gets the steps, the answer file and the settings of <b>${escapeHtml(id)}</b>. Machine records and rules keep using the original.</p>
    <div class="form-grid"><div class="field"><label for="copy-name">Name</label><input id="copy-name" type="text" required maxlength="120" value="${escapeHtml(`${name} (copy)`)}"></div>
      <div class="field"><label for="copy-id">Task sequence ID</label><input id="copy-id" type="text" maxlength="80" placeholder="Generated from the name"><span class="hint">Folder name under Control\\.</span></div></div>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Duplicate</button></div></form>`);
  $('#copy-name').select();
  $('#duplicate-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        const copy = await api(`/api/task-sequences/${enc(id)}/duplicate`, { method: 'POST', body: { id: $('#copy-id').value.trim(), name: $('#copy-name').value.trim() } });
        toast('Task sequence duplicated');
        closeModal();
        location.hash = `#/task-sequences/${enc(copy.id)}`;
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

function stepsList(steps) {
  if (!steps || !steps.length) {
    return '<p class="muted">No steps are exposed for this sequence. Use the XML editor to inspect it.</p>';
  }
  return `<ol class="steps">${steps
    .map((step, index) => {
      if (step.kind === 'group') {
        return `<li class="step group"><span class="n"></span><div class="body"><div class="name">${escapeHtml(step.name)}</div></div></li>`;
      }
      return `<li class="step">
        <span class="n">${index + 1}</span>
        <div class="body"><div class="name">${escapeHtml(step.name)}</div>${step.detail ? `<div class="detail">${escapeHtml(step.detail)}</div>` : ''}</div>
        ${badge(step.kind)}
      </li>`;
    })
    .join('')}</ol>`;
}

function checkbox(name, value, checked, label, detail = '') {
  return `<label class="check"><input type="checkbox" name="${escapeHtml(name)}" value="${escapeHtml(value)}" ${checked ? 'checked' : ''}>
    <span>${escapeHtml(label)}${detail ? `<small>${escapeHtml(detail)}</small>` : ''}</span></label>`;
}

const catalogKey = id => id.replace(/[{}]/g, '').toUpperCase();

function applicationChoices(apps, saved, inputName = 'applications') {
  const byId = new Map(apps.map((app) => [catalogKey(app.guid), app]));
  const row = (id, checked, label, detail) => `<div class="app-order-row" data-checked="${checked ? '1' : '0'}">
    <span class="app-order-num" aria-hidden="true"></span>
    <label class="check"><input type="checkbox" name="${escapeHtml(inputName)}" value="${escapeHtml(id)}" ${checked ? 'checked' : ''}>
      <span>${escapeHtml(label)}${detail ? `<small>${escapeHtml(detail)}</small>` : ''}</span></label>
    <span class="app-order-actions">
      <button class="btn btn-icon" type="button" data-action="app-move" data-dir="-1" title="Move up" aria-label="Move up">${icon('up', 12)}</button>
      <button class="btn btn-icon" type="button" data-action="app-move" data-dir="1" title="Move down" aria-label="Move down">${icon('down', 12)}</button>
    </span>
  </div>`;
  const choices = saved.map((id) => {
    const app = byId.get(catalogKey(id));
    byId.delete(catalogKey(id));
    return app
      ? row(id, true, app.name, app.version || app.shortName)
      : row(id, true, 'Unavailable · ' + id, 'Uncheck to remove this assignment');
  });
  for (const app of byId.values()) {
    choices.push(row(app.guid, false, app.name, app.version || app.shortName));
  }
  return choices.join('') || '<p class="muted">No applications are registered yet.</p>';
}

function syncAppOrder(list) {
  if (!list) return;
  const active = list.contains(document.activeElement) ? document.activeElement : null;
  const checked = [];
  const unchecked = [];
  for (const row of $$('.app-order-row', list)) {
    const input = $('input[type="checkbox"]', row);
    const on = Boolean(input && input.checked);
    row.dataset.checked = on ? '1' : '0';
    (on ? checked : unchecked).push(row);
  }
  checked.forEach((row, index) => {
    list.appendChild(row);
    const num = $('.app-order-num', row);
    if (num) num.textContent = String(index + 1);
    const up = $('[data-action="app-move"][data-dir="-1"]', row);
    const down = $('[data-action="app-move"][data-dir="1"]', row);
    if (up) up.disabled = index === 0;
    if (down) down.disabled = index === checked.length - 1;
  });
  unchecked.forEach((row) => {
    list.appendChild(row);
    const num = $('.app-order-num', row);
    if (num) num.textContent = '';
    $$('[data-action="app-move"]', row).forEach((btn) => { btn.disabled = true; });
  });
  if (active && !active.disabled && list.contains(active)) {
    active.focus({ preventScroll: true });
  }
}

function moveAppRow(button, dir) {
  const row = button.closest('.app-order-row');
  const list = button.closest('.app-order-list');
  if (!row || !list || row.dataset.checked !== '1') return;
  const checked = $$('.app-order-row[data-checked="1"]', list);
  const index = checked.indexOf(row);
  const target = index + dir;
  if (index < 0 || target < 0 || target >= checked.length) return;
  if (dir < 0) list.insertBefore(row, checked[target]);
  else list.insertBefore(row, checked[target].nextSibling);
  syncAppOrder(list);
  const targetFocus = !button.disabled
    ? button
    : ($('[data-action="app-move"]:not(:disabled)', row) || $('input[type="checkbox"]', row));
  targetFocus?.focus({ preventScroll: true });
}

function missingOption(value, choices) {
  return value && !choices.some(id => catalogKey(id) === catalogKey(value))
    ? `<option selected disabled data-missing>Unavailable · ${escapeHtml(value)}</option>` : '';
}

function unresolvedSelection(form, apps) {
  const ids = new Set(apps.map(app => catalogKey(app.guid)));
  if ($('option[data-missing]:checked', form) || $$('input[name="applications"]:checked', form).some(el => !ids.has(catalogKey(el.value)))) {
    toast('Resolve unavailable selections before saving.', 'error');
    return true;
  }
  return false;
}

async function viewSequenceForm(id) {
  const route = location.hash;
  const [data, systems, applications] = await Promise.all([
    api('/api/state'),
    api('/api/operating-systems'),
    api('/api/applications'),
    loadSiteContent(),
  ]);
  const detail = id ? await api(`/api/task-sequences/${enc(id)}`) : null;
  if (route !== location.hash) return;
  state.ui = data;
  state.os = systems;
  state.apps = applications;
  updateShell(data);

  if (id && !detail.request) {
    return viewRawSequence(detail);
  }

  const isNew = !detail;
  const request = detail ? detail.request : {
    name: '',
    id: '',
    description: '',
    osGuid: systems.length ? systems[0].guid : '',
    applications: [],
    driverProfile: data.selectionProfiles.includes('All Drivers') ? 'All Drivers' : (data.selectionProfiles[0] || null),
    offlineUpdates: data.counts.packages > 0,
    onlineUpdates: true,
    firmwareUpdate: false,
    capture: false,
    removeApps: false,
    compliance: false,
  };
  const profiles = data.selectionProfiles || [];

  setPage(
    isNew ? 'New task sequence' : detail.name || detail.id,
    isNew ? 'Guided builder · standard task sequence' : `Control/${detail.id}/TS.xml`,
    `<button class="btn btn-primary" type="submit" form="sequence-form" data-need="admin" ${systems.length ? '' : 'disabled'}>${icon('check', 13)}${isNew ? 'Create task sequence' : 'Save changes'}</button>
     ${isNew ? '' : sequenceTools(detail)}
     ${tool('', 'list', 'Back to list', { href: '#/task-sequences' })}`,
  );

  const osOptions = systems.length
    ? systems
        .map(
          (system) => `<option value="${escapeHtml(system.guid)}" ${catalogKey(system.guid) === catalogKey(request.osGuid) ? 'selected' : ''}>
            ${escapeHtml(system.name)} · ${escapeHtml(system.platform)} · ${escapeHtml(system.imageIndex || '1')}${system.exists ? '' : ' (missing)'}
          </option>`,
        )
        .join('')
    : '<option value="">No operating systems registered</option>';

  const profileOptions = [`<option value="">Vendor driver pack only</option>`]
    .concat(
      profiles.map(
        (profile) => `<option value="${escapeHtml(profile)}" ${String(request.driverProfile || '').toLowerCase() === profile.toLowerCase() ? 'selected' : ''}>${escapeHtml(profile)}</option>`,
      ),
    )
    .join('');

  const appChecks = applicationChoices(applications, request.applications);
  setView(`<div class="editor ${isNew ? 'single' : ''}">
    <section class="pane">
      <header><h2>${isNew ? 'Build a task sequence' : 'Sequence settings'}</h2><span class="grow"></span>${isNew ? '' : badge(detail.id)}</header>
      <div class="pane-body pad">
        ${systems.length ? '' : banner('warn', 'Register an operating system before creating a task sequence.')}
        <form id="sequence-form" data-edit="admin">
          <div class="form-grid">
            <div class="field"><label for="ts-name">Name</label>
              <input id="ts-name" name="name" type="text" required maxlength="120" value="${escapeHtml(request.name)}" placeholder="Windows 11 Standard">
            </div>
            <div class="field"><label for="ts-id">Task sequence ID</label>
              <input id="ts-id" name="id" type="text" ${isNew ? '' : 'disabled'} value="${escapeHtml(detail ? detail.id : request.id)}" placeholder="Generated from the name">
              <span class="hint">Folder name under Control\\.${isNew ? ' Leave blank to generate.' : ''}</span>
            </div>
            <div class="field span-2"><label for="ts-description">Description</label>
              <input id="ts-description" name="description" type="text" maxlength="300" value="${escapeHtml(request.description)}">
            </div>
            <div class="field span-2"><label for="ts-os">Operating system</label>
              <select id="ts-os" name="osGuid" required>${osOptions}${missingOption(request.osGuid, systems.map(os => os.guid))}</select>
              <span class="hint">The image is resolved from Control\\OperatingSystems.xml at deployment time.</span>
            </div>
          </div>

          ${siteField(detail?.sites, 'ts')}

          <fieldset><legend>Driver injection</legend>
            <div class="field"><label for="ts-tpm">Minimum TPM version</label>
              <select id="ts-tpm" name="minimumTpmVersion">
                <option value="">Use deployment rules</option>
                <option ${request.minimumTpmVersion === '1.2' ? 'selected' : ''}>1.2</option>
                <option ${request.minimumTpmVersion === '2.0' ? 'selected' : ''}>2.0</option>
              </select>
            </div>
            <div class="field"><label for="ts-driver">Driver selection profile</label>
              <select id="ts-driver" name="driverProfile">${profileOptions}${missingOption(request.driverProfile, profiles)}</select>
              <span class="hint">The driver pack of the PC's vendor and model is always installed. A selection profile adds the registered drivers that match the PC's devices; All Drivers offers every registered driver.</span>
            </div>
          </fieldset>

          <fieldset><legend>Updates</legend>
            ${checkbox('offlineUpdates', '1', request.offlineUpdates, 'Apply offline update packages', 'Installs packages registered under Packages')}
            ${checkbox('onlineUpdates', '1', request.onlineUpdates, 'Install updates from Windows Update', 'Runs after the first reboot in the installed OS')}
            ${checkbox('firmwareUpdate', '1', request.firmwareUpdate, 'Update BIOS and firmware', 'With the tool of Lenovo, Dell or HP, on mains power only. BitLocker is suspended and the PC restarts')}
          </fieldset>

          <fieldset><legend>Applications</legend>
            <div class="app-order-list" id="ts-apps">${appChecks}</div>
          </fieldset>

          <fieldset><legend>After deployment</legend>
            ${checkbox('removeApps', '1', request.removeApps, 'Remove built-in apps', 'The apps chosen for this image on the page Built-in apps')}
            ${checkbox('compliance', '1', request.compliance, 'Check compliance', 'Last step: compares the PC with the Compliance rules and reports the result')}
            ${checkbox('capture', '1', request.capture, 'Sysprep and capture an image', 'Adds sysprep, WinPE staging, reboot and capture steps')}
          </fieldset>
        </form>
      </div>
    </section>
    ${isNew ? '' : stepsPane(detail) + xmlEditor(detail)}</div>`);
  lockForms();
  showLint();

  syncAppOrder($('#ts-apps'));
  $$('#sequence-form, .xml', view).forEach((root) => guardInput(root));

  $('#sequence-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    if (unresolvedSelection(form, applications)) return;
    const sites = readSites(form);
    if (sites === null || !leaveOtherInputs(form)) return;
    const sent = inputState(form);
    const payload = {
      name: form.name.value.trim(),
      id: form.id ? form.id.value.trim() : '',
      description: form.description.value.trim(),
      osGuid: form.osGuid.value,
      applications: $$('input[name="applications"]:checked', form).map((input) => input.value),
      driverProfile: form.driverProfile.value || null,
      minimumTpmVersion: form.minimumTpmVersion.value || null,
      offlineUpdates: form.offlineUpdates ? form.offlineUpdates.checked : false,
      onlineUpdates: form.onlineUpdates ? form.onlineUpdates.checked : false,
      firmwareUpdate: form.firmwareUpdate ? form.firmwareUpdate.checked : false,
      capture: form.capture ? form.capture.checked : false,
      removeApps: form.removeApps.checked,
      compliance: form.compliance.checked,
      sites,
      revision: detail?.revision,
    };
    await withBusy($('[form="sequence-form"]'), async () => {
      try {
        const saved = isNew
          ? await api('/api/task-sequences', { method: 'POST', body: payload })
          : await api(`/api/task-sequences/${enc(detail.id)}`, { method: 'PUT', body: payload });
        guardInput(form, sent);
        toast(isNew ? 'Task sequence created' : 'Task sequence saved');
        if (isNew) {
          location.hash = `#/task-sequences/${enc(saved.id)}`;
          // The new page closes what is open: the message comes after that.
          await new Promise((done) => { addEventListener('hashchange', done, { once: true }); });
        } else await render();
        showGaps(saved.siteGaps);
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

let openSequence = null; // The one shown as XML, whose sites have a dialog of their own.

const sequenceTools = (detail) => `${detail.parseable ? tool('', 'sliders', 'Edit steps', { need: 'read', href: `#/task-sequences/${enc(detail.id)}/steps` }) : ''}
  ${tool('duplicate-ts', 'copy', 'Duplicate', { need: 'admin' })}
  ${tool('', 'clock', 'Versions', { need: 'read', href: versionLink(`Control/${detail.id}`) })}
  ${detail.request || !siteContent.sites.length ? '' : tool('ts-available', 'server', 'Available at', { need: 'admin' })}
  ${tool('delete-ts', 'trash', 'Delete sequence', { need: 'admin' })}`;

const stepsPane = (detail) => pane('Steps', badge(plural(detail.steps.filter((step) => step.kind !== 'group').length, 'step')), lintHost(detail.id) + stepsList(detail.steps));

function xmlEditor(detail) {
  return pane('Raw XML', `${badge(detail.parseable ? 'Standard TS XML' : 'Custom expressions', detail.parseable ? 'ok' : 'warn')}
    <button class="btn" type="button" data-need="admin" data-action="conditions">Edit conditions</button>
    <button class="btn" type="button" data-need="admin" data-action="save-xml" data-id="${escapeHtml(detail.id)}">Save XML</button>`, `<div class="xml pad" data-edit="admin">
      <p class="hint">Every sequence can be edited as XML. The guided builder is only offered for sequences it can fully represent; imported XML is never rewritten.</p>
      <textarea id="ts-xml" data-revision="${escapeHtml(detail.revision)}" class="code" spellcheck="false" aria-label="Task sequence XML">${escapeHtml(detail.xml)}</textarea></div>`);
}

async function viewRawSequence(detail) {
  openSequence = detail;
  setPage(
    detail.name || detail.id,
    `Control/${detail.id}/TS.xml`,
    `<button class="btn btn-primary" type="button" data-need="admin" data-action="save-xml" data-id="${escapeHtml(detail.id)}">${icon('check', 13)}Save XML</button>
     ${sequenceTools(detail)}
     ${tool('', 'list', 'Back to list', { href: '#/task-sequences' })}`,
  );
  setView(`<div class="editor">
    ${pane('Overview', badge(detail.parseable ? 'Parsed' : 'Unparsed', detail.parseable ? 'ok' : 'warn'), `<div class="pad">
      ${banner('info', 'This sequence was imported or uses elements the guided builder does not model. It is editable as raw XML and will not be rewritten by the builder.')}
      ${facts([['ID', `<span class="mono">${escapeHtml(detail.id)}</span>`], ['Operating system', escapeHtml(detail.osName)], ['Template', escapeHtml(detail.template)], ['Available at', escapeHtml(availableText(detail))], ['Description', escapeHtml(detail.description)]])}</div>`)}
    ${stepsPane(detail)}${xmlEditor(detail)}</div>`);
  lockForms();
  showLint();

  const editor = $('#ts-xml');
  guardInput(editor.parentElement);
  if (!detail.xml) editor.placeholder = 'The TS.xml body is missing. Paste a sequence document and save to recreate it.';
}
