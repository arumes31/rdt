'use strict';

// Task sequence pages.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewSequences() {
  const [sequences, data] = await Promise.all([api('/api/task-sequences'), api('/api/state')]);
  state.sequences = sequences;
  state.ui = data;
  updateRail(data);
  setPage(
    'Task Sequences',
    `${sequences.length} sequence(s) in Control\\TaskSequences.xml`,
    `<a class="btn btn-primary" href="#/new-task-sequence">New task sequence</a>`,
  );

  if (!sequences.length) {
    view.innerHTML = emptyState(
      'No task sequences yet',
      'Create a task sequence from an operating system, drivers, updates and applications. The result is a standard TS XML file.',
      '#/new-task-sequence',
      'New task sequence',
    );
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Name</th><th>Operating system</th><th class="right">Apps</th><th class="right">Steps</th><th>Mode</th><th class="right"></th></tr></thead>
    <tbody>${sequences
      .map((sequence) => {
        const mode = !sequence.exists
          ? badge('Missing body', 'error')
          : sequence.editable
            ? badge('Guided', 'build')
            : badge('Raw XML', 'raw');
        return `<tr>
          <td><a href="#/task-sequences/${enc(sequence.id)}"><strong>${escapeHtml(sequence.name || sequence.id)}</strong></a><div class="mono muted">${escapeHtml(sequence.id)}</div></td>
          <td>${escapeHtml(sequence.osName || '—')}</td>
          <td class="right">${sequence.applicationCount}</td>
          <td class="right">${sequence.steps.length}</td>
          <td>${mode}</td>
          <td class="right"><a class="btn btn-sm" href="#/task-sequences/${enc(sequence.id)}">Open</a></td>
        </tr>`;
      })
      .join('')}</tbody>
  </table></div></div>`;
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
      <button class="btn btn-sm btn-icon" type="button" data-action="app-move" data-dir="-1" title="Move up" aria-label="Move up">&#9650;</button>
      <button class="btn btn-sm btn-icon" type="button" data-action="app-move" data-dir="1" title="Move down" aria-label="Move down">&#9660;</button>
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
  ]);
  const detail = id ? await api(`/api/task-sequences/${enc(id)}`) : null;
  if (route !== location.hash) return;
  state.ui = data;
  state.os = systems;
  state.apps = applications;
  updateRail(data);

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
    capture: false,
  };
  const profiles = data.selectionProfiles || [];

  setPage(
    isNew ? 'New task sequence' : detail.name || detail.id,
    isNew ? 'Guided builder · standard task sequence' : `Control/${detail.id}/TS.xml`,
    `<a class="btn" href="#/task-sequences">Back to list</a>`,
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
  view.innerHTML = `
    ${systems.length ? '' : banner('warn', 'Register an operating system before creating a task sequence.')}
    <div class="panel">
      <div class="panel-head"><h2>${isNew ? 'Build a task sequence' : 'Sequence settings'}</h2>${isNew ? '' : badge(detail.id, 'raw')}</div>
      <div class="panel-body">
        <form id="sequence-form">
          <div class="form-grid">
            <div class="field"><label for="ts-name">Name</label>
              <input id="ts-name" name="name" type="text" required maxlength="120" value="${escapeHtml(request.name)}" placeholder="Windows 11 Standard">
            </div>
            <div class="field"><label for="ts-id">Task sequence ID</label>
              <input id="ts-id" name="id" type="text" ${isNew ? '' : 'disabled'} value="${escapeHtml(detail ? detail.id : request.id)}" placeholder="Generated from the name">
              <span class="hint">Folder name under Control\\. Leave blank to generate.</span>
            </div>
            <div class="field span-2"><label for="ts-description">Description</label>
              <input id="ts-description" name="description" type="text" maxlength="300" value="${escapeHtml(request.description)}">
            </div>
            <div class="field span-2"><label for="ts-os">Operating system</label>
              <select id="ts-os" name="osGuid" required>${osOptions}${missingOption(request.osGuid, systems.map(os => os.guid))}</select>
              <span class="hint">The image is resolved from Control\\OperatingSystems.xml at deployment time.</span>
            </div>
          </div>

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
          </fieldset>

          <fieldset><legend>Applications</legend>
            <div class="app-order-list" id="ts-apps">${appChecks}</div>
          </fieldset>

          <fieldset><legend>After deployment</legend>
            ${checkbox('capture', '1', request.capture, 'Sysprep and capture an image', 'Adds sysprep, WinPE staging, reboot and capture steps')}
          </fieldset>

          <div class="inline-actions">
            <button class="btn btn-primary" type="submit" ${systems.length ? '' : 'disabled'}>${isNew ? 'Create task sequence' : 'Save changes'}</button>
            <a class="btn" href="#/task-sequences">Cancel</a>
            ${isNew ? '' : `<button class="btn btn-danger" type="button" data-action="delete-ts" data-id="${escapeHtml(detail.id)}">Delete sequence</button>`}
          </div>
        </form>
      </div>
    </div>

    ${isNew ? '' : `<div class="panel"><div class="panel-head"><h2>Steps</h2>${badge(`${detail.steps.length} step(s)`)}</div><div class="panel-body">${stepsList(detail.steps)}</div></div>`}
    ${isNew ? '' : xmlEditor(detail)}`;

  syncAppOrder($('#ts-apps'));

  $('#sequence-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    if (unresolvedSelection(form, applications)) return;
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
      capture: form.capture ? form.capture.checked : false,
    };
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        const saved = isNew
          ? await api('/api/task-sequences', { method: 'POST', body: payload })
          : await api(`/api/task-sequences/${enc(detail.id)}`, { method: 'PUT', body: payload });
        toast(isNew ? 'Task sequence created' : 'Task sequence saved');
        if (isNew) location.hash = `#/task-sequences/${enc(saved.id)}`;
        else await render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function xmlEditor(detail) {
  return `<div class="panel">
    <div class="panel-head"><h2>Raw XML</h2>${badge(detail.parseable ? 'Standard TS XML' : 'Custom expressions', detail.parseable ? 'ok' : 'warn')}</div>
    <div class="panel-body">
      <p class="hint">Editing the XML directly is supported for every sequence. The guided builder is only offered for sequences it can fully represent; imported XML is never rewritten.</p>
      <textarea id="ts-xml" class="code" spellcheck="false" aria-label="Task sequence XML">${escapeHtml(detail.xml)}</textarea>
      <div class="inline-actions mt">
        <button class="btn" type="button" data-action="conditions">Edit conditions</button>
        <button class="btn" type="button" data-action="save-xml" data-id="${escapeHtml(detail.id)}">Save XML</button>
      </div>
    </div>
  </div>`;
}

async function viewRawSequence(detail) {
  setPage(
    detail.name || detail.id,
    `Control/${detail.id}/TS.xml`,
    `<a class="btn" href="#/task-sequences">Back to list</a>`,
  );
  view.innerHTML = `
    ${banner('info', 'This sequence was imported or uses elements the guided builder does not model. It is editable as raw XML and will not be rewritten by the builder.')}
    <div class="panel">
      <div class="panel-head"><h2>Overview</h2>${badge(detail.parseable ? 'Parsed' : 'Unparsed', detail.parseable ? 'ok' : 'warn')}</div>
      <div class="panel-body">
        <div class="form-grid">
          <div class="field"><span class="label">ID</span><div class="mono">${escapeHtml(detail.id)}</div></div>
          <div class="field"><span class="label">Operating system</span><div>${escapeHtml(detail.osName || '—')}</div></div>
          <div class="field"><span class="label">Template</span><div>${escapeHtml(detail.template || '—')}</div></div>
          <div class="field"><span class="label">Description</span><div>${escapeHtml(detail.description || '—')}</div></div>
        </div>
        <div class="inline-actions">
          <button class="btn btn-danger" type="button" data-action="delete-ts" data-id="${escapeHtml(detail.id)}">Delete sequence</button>
        </div>
      </div>
    </div>
    <div class="panel"><div class="panel-head"><h2>Steps</h2>${badge(`${detail.steps.length} step(s)`)}</div><div class="panel-body">${stepsList(detail.steps)}</div></div>
    ${xmlEditor(detail)}`;

  const editor = $('#ts-xml');
  if (editor && !detail.xml) editor.placeholder = 'The TS.xml body is missing. Paste a sequence document and save to recreate it.';
}
