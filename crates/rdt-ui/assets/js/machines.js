'use strict';

// Pre-staged machine records.
// Classic scripts loaded in order by index.html: they share one global scope.

// Variables the form offers as named fields; anything else goes in free rows.
const machineFields = [
  ['OSDComputerName', 'Computer name', 'PC-0001'],
  ['JoinDomain', 'Domain', 'corp.example.com'],
  ['JoinWorkgroup', 'Workgroup', 'WORKGROUP'],
  ['MachineObjectOU', 'Organizational unit', 'OU=Workstations,DC=corp,DC=example,DC=com'],
  ['TimeZoneName', 'Time zone', 'W. Europe Standard Time'],
  ['UILanguage', 'UI language', 'de-DE'],
  ['UserLocale', 'User locale', 'de-DE'],
  ['KeyboardLocale', 'Keyboard locale', 'de-DE'],
];

const machineVar = (machine, name) =>
  (machine.variables.find((v) => v.name.toLowerCase() === name.toLowerCase()) || { value: '' }).value;

const machineColumns = [
  { key: 'name', label: 'Computer', width: 150, value: (m) => machineVar(m, 'OSDComputerName') || m.description, html: (m) => `<strong>${escapeHtml(machineVar(m, 'OSDComputerName') || m.description || 'Unnamed')}</strong>` },
  { key: 'serial', label: 'Serial number', width: 130, value: (m) => m.serialNumber, html: (m) => `<span class="mono">${escapeHtml(m.serialNumber)}</span>` },
  { key: 'mac', label: 'MAC addresses', width: 150, value: (m) => m.macAddresses.join(', '), html: (m) => m.macAddresses.length && `<span class="mono truncate" title="${escapeHtml(m.macAddresses.join(', '))}">${escapeHtml(m.macAddresses[0])}${m.macAddresses.length > 1 ? ` +${m.macAddresses.length - 1}` : ''}</span>` },
  { key: 'uuid', label: 'UUID', width: 170, value: (m) => m.uuid, html: (m) => m.uuid && `<span class="mono truncate" title="${escapeHtml(m.uuid)}">${escapeHtml(m.uuid)}</span>` },
  { key: 'asset', label: 'Asset tag', width: 90, value: (m) => m.assetTag },
  { key: 'sequence', label: 'Task sequence', width: 120, value: (m) => machineVar(m, 'TaskSequenceID'), html: (m) => escapeHtml(machineVar(m, 'TaskSequenceID')) || '<span class="muted">Asks</span>' },
  { key: 'domain', label: 'Domain', width: 140, value: (m) => machineVar(m, 'JoinDomain') || machineVar(m, 'JoinWorkgroup') },
  { key: 'apps', label: 'Apps', width: 50, num: true, filter: false, value: (m) => m.applications.length },
  { key: 'description', label: 'Description', width: 200, value: (m) => m.description },
];

async function loadMachines() {
  [state.machines, state.sequences, state.apps] = await Promise.all([api('/api/machines'), api('/api/task-sequences'), api('/api/applications')]);
}

// The form needs the sequences and applications: load them when it opens from another page.
async function withMachines(open) {
  try {
    await loadMachines();
    open();
  } catch (error) {
    showError(error);
  }
}

const machineName = (machine) => machineVar(machine, 'OSDComputerName') || machine.description || machine.serialNumber || 'machine';

function removeMachine(machine) {
  confirmRemove({
    title: 'Remove machine',
    body: `<p><b>${escapeHtml(machineName(machine))}</b> loses its record in Control\\Machines.xml. The PC gets its name and sequence from the rules or the wizard then.</p>`,
    run: async () => {
      await api(`/api/machines/${enc(machine.guid)}`, { method: 'DELETE' });
      toast(`${machineName(machine)} removed`);
      render();
    },
  });
}

async function viewMachines([guid]) {
  await loadMachines();
  setPage('Machines', 'pre-staged in Control\\Machines.xml', [
    tool('machine-new', 'plus', 'New machine', { main: true, need: 'machines:write' }),
    tool('machine-import', 'laptop', 'Import CSV', { need: 'machines:write' }),
    tool('machine-export', 'download', 'Export CSV'),
  ].join(''));
  setView('<div id="machine-list" class="fill"></div>');
  createGrid($('#machine-list'), {
    id: 'machines',
    label: 'Machines',
    rows: state.machines,
    key: (m) => m.guid,
    cols: machineColumns,
    bar: $('#page-filters'),
    chips: [
      { id: 'asks', label: 'No task sequence', test: (m) => !machineVar(m, 'TaskSequenceID') },
      { id: 'apps', label: 'Own applications', test: (m) => m.applications.length > 0 },
    ],
    open: (m) => machineForm(m),
    menu: (m) => [
      { label: 'Open record', run: () => machineForm(m) },
      { label: 'Simulate rules', need: 'settings:read', run: () => openSimulator({ SerialNumber: m.serialNumber, MacAddress001: m.macAddresses[0], AssetTag: m.assetTag, UUID: m.uuid }) },
      { label: 'Copy row', run: () => copyRow(machineColumns, m) },
      { label: 'Prepare offline domain join', need: 'settings:write', run: () => { location.hash = `#/domain-join/${enc(machineVar(m, 'OSDComputerName'))}`; } },
      '-',
      { label: 'Remove', danger: true, need: 'machines:write', run: () => removeMachine(m) },
    ],
    empty: {
      title: 'No machines yet',
      text: 'Pre-stage a PC by serial number, UUID or MAC address. When it deploys, its record supplies the computer name, task sequence, applications and other settings.',
      action: '<button type="button" class="btn btn-primary" data-need="machines:write" data-action="machine-new">New machine</button>',
    },
  });
  const wanted = routeMoved && guid && state.machines.find((m) => m.guid === guid);
  if (wanted) machineForm(wanted);
}

const autopilotColumns = [
  { key: 'name', label: 'File', width: 260, value: (f) => f.name, html: (f) => `<strong class="mono">${escapeHtml(f.name)}</strong>` },
  { key: 'size', label: 'Size', width: 90, num: true, filter: false, value: (f) => f.sizeBytes, html: (f) => formatBytes(f.sizeBytes) },
  { key: 'modified', label: 'Captured', width: 170, filter: false, time: true, value: (f) => f.modified },
];

async function viewAutopilot() {
  const files = await api('/api/autopilot');
  setPage('Autopilot hashes', 'captured under Autopilot\\', files.length ? tool('autopilot-download-all', 'download', 'Download all (Intune CSV)', { main: true }) : '');
  setView('<div id="autopilot-list" class="fill"></div>');
  const download = (f) => downloadText(`/api/autopilot/${enc(f.name)}`, f.name).catch((error) => toast(error.message, 'error'));
  createGrid($('#autopilot-list'), {
    id: 'autopilot',
    label: 'Autopilot hash files',
    rows: files,
    key: (f) => f.name,
    cols: autopilotColumns,
    bar: $('#page-filters'),
    open: download,
    menu: (f) => [{ label: 'Download', run: () => download(f) }, { label: 'Copy row', run: () => copyRow(autopilotColumns, f) }],
    empty: { title: 'No hardware hashes yet', text: 'A sequence step that captures the Autopilot hash writes one CSV file per PC to the Autopilot folder of the share.' },
  });
}

function machineImportModal() {
  openModal(
    'Import machines from CSV',
    `<form id="machine-import-form">
      <p class="hint">Columns: ComputerName, Description, SerialNumber, UUID, AssetTag, MacAddresses, TaskSequenceID, JoinDomain, MachineObjectOU, TimeZoneName, Applications. Extra columns become machine variables.</p>
      <div class="field"><label for="imp-file">Choose CSV file</label><input type="file" id="imp-file" accept=".csv,text/csv"></div>
      <div class="field"><label for="imp-csv">CSV content</label><textarea id="imp-csv" class="code" rows="8" placeholder="ComputerName,SerialNumber,MacAddresses,TaskSequenceID"></textarea></div>
      <label class="check"><input type="checkbox" id="imp-update"> Update existing matching records (by serial, UUID or MAC)</label>
      <div id="imp-result" class="mt"></div>
      <div class="modal-foot">
        <button class="btn" type="button" data-action="close-modal">Close</button>
        <button class="btn btn-primary" type="submit">Import</button>
      </div>
    </form>`,
    true,
  );
  $('#imp-file').addEventListener('change', async (event) => {
    const file = event.target.files?.[0];
    if (file) $('#imp-csv').value = await file.text();
  });
  $('#machine-import-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const csv = $('#imp-csv').value;
    const updateExisting = $('#imp-update').checked;
    if (!csv.trim()) return toast('Provide CSV content to import.', 'error');
    await withBusy(event.currentTarget.querySelector('button[type="submit"]'), async () => {
      try {
        const res = await api('/api/machines/import', {
          method: 'POST',
          body: { csv, updateExisting },
        });
        const errs = (res.errors || []).length
          ? `<ul class="checks mt">${res.errors.map((e) => `<li>${badge('Error', 'error')}<span>${escapeHtml(e)}</span></li>`).join('')}</ul>`
          : '';
        const result = banner(
          errs ? 'warn' : 'info',
          `Created ${res.created}, updated ${res.updated}, skipped ${res.skipped}.`,
        ) + errs;
        if (res.created || res.updated) {
          toast(`Imported ${res.created} created, ${res.updated} updated`);
          await render(); // The list shows what came in, also when other lines have to be corrected.
          if (!errs) return;
          machineImportModal();
          $('#imp-csv').value = csv;
          $('#imp-update').checked = updateExisting;
        }
        $('#imp-result').innerHTML = result;
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function machineVarRow(name = '', value = '', stored = false) {
  return `<div class="var-row">
    <input type="text" name="varName" aria-label="Variable name" value="${escapeHtml(name)}" placeholder="Name">
    <input type="text" name="varValue" aria-label="Variable value" value="${escapeHtml(value)}" placeholder="${stored ? 'Kept on the server, not shown' : 'Value'}">
    <button class="btn btn-icon" type="button" data-action="machine-var-remove" title="Remove variable" aria-label="Remove variable">${icon('x', 12)}</button>
  </div>`;
}

function machineForm(machine) {
  const isNew = !machine;
  const value = machine || { guid: '', description: '', serialNumber: '', uuid: '', assetTag: '', macAddresses: [], variables: [], applications: [] };
  const known = new Set(['tasksequenceid', ...machineFields.map(([name]) => name.toLowerCase())]);
  const extra = value.variables.filter((v) => !known.has(v.name.toLowerCase()));
  const currentTs = machineVar(value, 'TaskSequenceID');
  const tsOptions = [`<option value="">Ask in the wizard</option>`]
    .concat(
      state.sequences.map(
        (ts) => `<option value="${escapeHtml(ts.id)}" ${ts.id.toLowerCase() === currentTs.toLowerCase() ? 'selected' : ''}>${escapeHtml(ts.name)} (${escapeHtml(ts.id)})</option>`,
      ),
    )
    .join('');
  const appChecks = applicationChoices(state.apps, value.applications, 'applications');

  openModal(
    isNew ? 'New machine' : `Edit ${machineVar(value, 'OSDComputerName') || value.description || 'machine'}`,
    `<form id="machine-form" data-edit="machines:write">
      <fieldset><legend>Identifiers</legend>
        <p class="hint">At least one. The engine matches the serial number, UUID or any MAC address of the PC.</p>
        <div class="form-grid">
          <div class="field"><label for="m-serial">Serial number</label><input type="text" id="m-serial" name="serialNumber" value="${escapeHtml(value.serialNumber)}"></div>
          <div class="field"><label for="m-uuid">UUID</label><input type="text" id="m-uuid" name="uuid" value="${escapeHtml(value.uuid)}"></div>
          <div class="field"><label for="m-asset">Asset tag</label><input type="text" id="m-asset" name="assetTag" value="${escapeHtml(value.assetTag)}"></div>
          <div class="field"><label for="m-mac">MAC addresses</label><input type="text" id="m-mac" name="macAddresses" value="${escapeHtml(value.macAddresses.join(', '))}" placeholder="AA:BB:CC:DD:EE:FF"><span class="hint">Comma separated.</span></div>
          <div class="field span-2"><label for="m-desc">Description</label><input type="text" id="m-desc" name="description" value="${escapeHtml(value.description)}"></div>
        </div>
      </fieldset>
      <fieldset><legend>Deployment</legend>
        <div class="form-grid">
          <div class="field span-2"><label for="m-ts">Task sequence</label><select id="m-ts" name="TaskSequenceID">${tsOptions}${missingOption(currentTs, state.sequences.map(ts => ts.id))}</select></div>
          ${machineFields
            .map(([name, label, placeholder]) => `<div class="field"><label for="m-${name}">${label}</label><input type="text" id="m-${name}" name="${name}" value="${escapeHtml(machineVar(value, name))}" placeholder="${escapeHtml(placeholder)}"></div>`)
            .join('')}
        </div>
      </fieldset>
      <fieldset><legend>Applications</legend>
        <input type="text" id="m-app-filter" data-free aria-label="Filter applications" placeholder="Filter applications">
        <div class="app-order-list" id="m-apps">${appChecks}</div>
      </fieldset>
      <fieldset><legend>Other variables</legend>
        <div id="m-vars">${extra.map((v) => machineVarRow(v.name, v.value, (value.stored || []).includes(v.name))).join('')}</div>
        <button class="btn" type="button" data-action="machine-var-add">Add variable</button>
      </fieldset>
      <div class="modal-foot">
        ${isNew ? '' : `<button class="btn err" type="button" data-need="machines:write" data-action="machine-delete" data-guid="${escapeHtml(value.guid)}">Remove</button>`}
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit" data-need="machines:write">${isNew ? 'Create' : 'Save'}</button>
      </div>
    </form>`,
    true,
  );

  syncAppOrder($('#m-apps'));

  $('#m-app-filter').addEventListener('input', (event) => {
    const needle = event.target.value.trim().toLowerCase();
    $$('#m-apps .app-order-row').forEach((row) => {
      row.hidden = needle !== '' && !row.textContent.toLowerCase().includes(needle);
    });
  });

  lockForms();
  $('#machine-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    if (unresolvedSelection(form, state.apps)) return;
    const variables = ['TaskSequenceID', ...machineFields.map(([name]) => name)]
      .map((name) => ({ name, value: form.elements[name].value.trim() }))
      .filter((v) => v.value);
    $$('.var-row', form).forEach((row) => {
      const name = $('[name="varName"]', row).value.trim();
      if (name) variables.push({ name, value: $('[name="varValue"]', row).value.trim() });
    });
    const payload = {
      description: form.description.value.trim(),
      serialNumber: form.serialNumber.value.trim(),
      uuid: form.uuid.value.trim(),
      assetTag: form.assetTag.value.trim(),
      macAddresses: form.macAddresses.value.split(/[\s,;]+/).filter(Boolean),
      variables,
      applications: $$('input[name="applications"]:checked', form).map((input) => input.value),
      revision: value.revision,
    };
    if (!payload.serialNumber && !payload.uuid && !payload.macAddresses.length) return toast('Provide a serial number, UUID or MAC address.', 'error');
    if (payload.macAddresses.some(mac => /^(0{12}|f{12})$/i.test(mac.replace(/[.:-]/g, '')))) return toast('Provide a usable MAC address.', 'error');
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        if (isNew) await api('/api/machines', { method: 'POST', body: payload });
        else await api(`/api/machines/${enc(value.guid)}`, { method: 'PUT', body: payload });
        toast('Machine saved');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}
