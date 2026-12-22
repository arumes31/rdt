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

async function viewMachines() {
  const [machines, sequences, applications, autopilot] = await Promise.all([
    api('/api/machines'),
    api('/api/task-sequences'),
    api('/api/applications'),
    api('/api/autopilot').catch(() => []),
  ]);
  state.machines = machines;
  state.sequences = sequences;
  state.apps = applications;
  setPage(
    'Machines',
    `${machines.length} pre-staged machine(s) in Control\\Machines.xml`,
    `<button class="btn" type="button" data-action="machine-import">Import CSV</button>
     <button class="btn" type="button" data-action="machine-export">Export CSV</button>
     <button class="btn btn-primary" data-action="machine-new">New machine</button>`,
  );

  const autopilotHtml = `
    <div class="panel mt">
      <div class="panel-head">
        <h2>Autopilot hashes</h2>
        <div class="inline-actions">
          ${autopilot.length ? '<button type="button" class="btn btn-sm btn-primary" data-action="autopilot-download-all">Download all (Intune CSV)</button>' : ''}
          ${badge(`${autopilot.length} file(s)`)}
        </div>
      </div>
      ${autopilot.length ? `<div class="table-wrap"><table>
        <thead><tr><th>File</th><th>Size</th><th>Modified</th><th class="right"></th></tr></thead>
        <tbody>${autopilot.map((f) => `<tr>
          <td class="mono">${escapeHtml(f.name)}</td>
          <td class="mono">${escapeHtml(String(f.sizeBytes))} B</td>
          <td>${escapeHtml(f.modified ? new Date(f.modified * 1000).toLocaleString() : '—')}</td>
          <td class="right"><button type="button" class="btn btn-sm" data-action="autopilot-download" data-file="${escapeHtml(f.name)}">Download</button></td>
        </tr>`).join('')}</tbody>
      </table></div>` : '<div class="panel-body"><p class="muted">No Autopilot hash CSV files captured under Autopilot\\ yet.</p></div>'}
    </div>`;

  if (!machines.length) {
    view.innerHTML = emptyState(
      'No machines yet',
      'Pre-stage a PC by serial number, UUID or MAC address. When it deploys, its record supplies the computer name, task sequence, applications and other settings.',
      '#/machines',
      'New machine',
    ) + autopilotHtml;
    view.querySelector('a.btn').setAttribute('data-action', 'machine-new');
    return;
  }

  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Machine</th><th>Identifiers</th><th>Task sequence</th><th>Applications</th><th class="right"></th></tr></thead>
    <tbody>${machines
      .map((machine) => {
        const ids = [
          machine.serialNumber && `SN ${machine.serialNumber}`,
          machine.uuid && `UUID ${machine.uuid}`,
          machine.assetTag && `Tag ${machine.assetTag}`,
          ...machine.macAddresses,
        ].filter(Boolean);
        return `<tr>
          <td><strong>${escapeHtml(machineVar(machine, 'OSDComputerName') || '—')}</strong><div class="muted">${escapeHtml(machine.description)}</div></td>
          <td class="mono">${ids.map(escapeHtml).join('<br>')}</td>
          <td>${escapeHtml(machineVar(machine, 'TaskSequenceID') || '—')}</td>
          <td>${machine.applications.length}</td>
          <td class="right"><button class="btn btn-sm" data-action="machine-edit" data-guid="${escapeHtml(machine.guid)}">Edit</button></td>
        </tr>`;
      })
      .join('')}</tbody>
  </table></div></div>${autopilotHtml}`;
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
      <div class="modal-foot plain">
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
    if (!csv.trim()) return toast('Provide CSV content to import.', 'error');
    await withBusy(event.currentTarget.querySelector('button[type="submit"]'), async () => {
      try {
        const res = await api('/api/machines/import', {
          method: 'POST',
          body: { csv, updateExisting: $('#imp-update').checked },
        });
        const errs = (res.errors || []).length
          ? `<ul class="checks mt">${res.errors.map((e) => `<li>${badge('Error', 'error')}<span>${escapeHtml(e)}</span></li>`).join('')}</ul>`
          : '';
        $('#imp-result').innerHTML = banner(
          errs ? 'warn' : 'info',
          `Created ${res.created}, updated ${res.updated}, skipped ${res.skipped}.`,
        ) + errs;
        if (res.created || res.updated) {
          toast(`Imported ${res.created} created, ${res.updated} updated`);
          if (!errs) render();
        }
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function machineVarRow(name = '', value = '') {
  return `<div class="var-row">
    <input type="text" name="varName" aria-label="Variable name" value="${escapeHtml(name)}" placeholder="Name">
    <input type="text" name="varValue" aria-label="Variable value" value="${escapeHtml(value)}" placeholder="Value">
    <button class="btn btn-sm" type="button" data-action="machine-var-remove" title="Remove variable" aria-label="Remove variable">&times;</button>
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
    `<form id="machine-form">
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
        <input type="text" id="m-app-filter" aria-label="Filter applications" placeholder="Filter applications">
        <div class="app-order-list" id="m-apps">${appChecks}</div>
      </fieldset>
      <fieldset><legend>Other variables</legend>
        <div id="m-vars">${extra.map((v) => machineVarRow(v.name, v.value)).join('')}</div>
        <button class="btn btn-sm" type="button" data-action="machine-var-add">Add variable</button>
      </fieldset>
      <div class="modal-foot plain">
        ${isNew ? '' : '<button class="btn btn-danger" type="button" data-action="machine-delete" data-guid="' + escapeHtml(value.guid) + '">Delete</button>'}
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">${isNew ? 'Create' : 'Save'}</button>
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
