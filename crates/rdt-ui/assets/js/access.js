'use strict';

// Beside the settings: who may do what, integrations and the rule simulator.
// Classic scripts loaded in order by index.html: they share one global scope.

// Mirrors technician_allowed() in audit.rs, which decides. This table only explains it.
const permissions = [
  ['Read inventory, monitoring and history', 'GET /api/*', 1, 1, 0],
  ['Read the audit trail', 'GET /api/audit', 1, 0, 0],
  ['Compare and restore versions', '/api/versions', 1, 0, 0],
  ['Manage pre-staged machines', '/api/machines', 1, 1, 0],
  ['Import and export machine CSV', '/api/machines/import', 1, 1, 0],
  ['Queue models in Models.txt', '/api/ops/models', 1, 1, 0],
  ['Dismiss monitoring rows', 'DELETE /api/monitoring', 1, 1, 0],
  ['Undo an own change', 'POST /api/undo', 1, 1, 0],
  ['Print labels', 'POST /api/labels/print', 1, 1, 0],
  ['Set up label printers and templates', '/api/labels', 1, 0, 0],
  ['Build and publish boot images', '/api/boot', 1, 0, 0],
  ['View and control a PC during its deployment', '/api/monitoring/{id}/screen, /control', 1, 0, 0],
  ['Edit rules and simulate them', '/api/settings', 1, 0, 0],
  ['Update and remove driver packs', '/api/driver-packs', 1, 0, 0],
  ['Run and schedule jobs', '/api/jobs', 1, 0, 0],
  ['Add, change and block sites', '/api/sites', 1, 0, 0],
  ['Set up alerts and the AI summary', '/api/server/alerts, /api/server/ai', 1, 0, 0],
  ['Download a support bundle, draft a cause', '/api/finish/{id}/bundle, /ai', 1, 0, 0],
  ['Prepare offline domain joins', '/api/domain-join', 1, 0, 0],
  ['Choose built-in apps, offer secure wipe', '/api/built-in-apps, /api/wipes', 1, 0, 0],
  ['Keep passwords on the server and replace them', '/api/passwords', 1, 0, 0],
  ['Change tokens and the webhook', '/api/server', 1, 0, 0],
  ['Check, clean up, back up and import', '/api/tools', 1, 0, 0],
  ['Edit task sequences', '/api/task-sequences', 1, 0, 0],
  ['Edit applications, images, drivers', '/api/applications …', 1, 0, 0],
  ['Upload installers', '/api/uploads', 1, 0, 0],
  ['Report deployment progress', 'POST /events', 0, 0, 1],
];

function accessPane() {
  const cell = (on) => `<td class="center ${on ? 'ok' : 'muted'}">${icon(on ? 'check' : 'x', 13, on ? 2.6 : 1.6)}<span class="sr">${on ? 'Allowed' : 'Refused'}</span></td>`;
  return pane('Access by token', '', `<table class="g"><thead><tr><th>Permission</th><th class="center" title="RDT_TOKEN">Admin</th><th class="center" title="RDT_TECH_TOKEN">Technician</th><th class="center" title="RDT_EVENT_TOKEN">Reporter</th></tr></thead>
    <tbody>${permissions.map(([name, path, ...roles]) => `<tr><td title="${escapeHtml(path)}">${escapeHtml(name)}</td>${roles.map(cell).join('')}</tr>`).join('')}</tbody></table>`);
}

function integrationsPane(winget) {
  const service = [...iniValues(settingsDraft.ini.customsettings.saved).values()].find((line) => line.key.toLowerCase() === 'eventservice')?.value;
  const hook = serverSetting('RDT_WEBHOOK_URL');
  const off = '<span class="muted">Off</span>';
  const rows = [
    ['Event service', service || 'EventService is not set', service ? badge('On', 'ok') : off, 'EventService in CustomSettings.ini'],
    ['winget catalog', winget ? `${formatCount(winget.packages)} packages, ${formatDate(winget.downloaded)}` : 'Not downloaded yet', '<button type="button" class="btn" data-need="admin" data-action="winget-refresh">Refresh</button>', 'Control\\Winget'],
    ['Intune Autopilot', `${plural(state.ops?.autopilotCount ?? 0, 'hash file')} ready`, '<a class="btn" href="#/autopilot">Open</a>', 'GET /api/autopilot/all.csv'],
    ['MCP server', `rdt mcp ${quoted(share())}`, '<button type="button" class="btn" data-action="copy-mcp">Copy</button>', 'Standard input and output, for local clients'],
    ['Failure webhook', hook.set ? hook.value : 'RDT_WEBHOOK_URL is not set', hook.pending ? badge('After a restart', 'warn') : hook.set ? '<button type="button" class="btn" data-action="webhook-test">Send test</button>' : off, 'Posts when a deployment fails or goes quiet'],
  ];
  return pane('Integrations', '', `<table class="g"><tbody>${rows.map(([name, detail, right, note]) => `<tr><td><strong>${name}</strong></td><td class="wide"><span class="mono truncate" title="${escapeHtml(`${detail}\n${note}`)}">${escapeHtml(detail)}</span></td><td class="right">${right}</td></tr>`).join('')}</tbody></table>`);
}

// ----- rule simulator -----------------------------------------------------------

const simFields = [
  ['Make', 'sim-make', 'LENOVO'], ['Model', 'sim-model', '21CB0001'], ['SerialNumber', 'sim-serial', 'PF3XYZ12'], ['DefaultGateway001', 'sim-gw', '10.20.0.1'],
  ['MacAddress001', 'sim-mac', '00:15:5D:00:01:02'], ['Architecture', 'sim-arch', 'X64'],
];
let simFacts = {};

// From a menu or a row: open the settings page with the facts of that PC and run.
function openSimulator(facts) {
  simFacts = Object.fromEntries(Object.entries(facts).filter(([, value]) => value));
  simRunOnOpen = Object.keys(simFacts).length > 0;
  if (currentRoute().name === 'settings') { if (leaveRecord()) render(); }
  else location.hash = '#/settings';
}
let simRunOnOpen = false;

function simulatorPane() {
  const known = new Set(simFields.map(([name]) => name));
  const extra = Object.entries(simFacts).filter(([name]) => !known.has(name) && name !== 'IsVM').map(([name, value]) => `${name}=${value}`).join('\n');
  return pane('Rule simulator', '<button type="submit" class="btn" form="sim-form">Run</button>', `<form id="sim-form" class="sim">
      ${simFields.map(([name, id, example]) => `<label>${name}<input type="text" id="${id}" class="mono" value="${escapeHtml(simFacts[name] || '')}" placeholder="${example}"></label>`).join('')}
      <label>IsVM<select id="sim-vm"><option value="">(unset)</option>${['True', 'False'].map((value) => `<option ${simFacts.IsVM === value ? 'selected' : ''}>${value}</option>`).join('')}</select></label>
      <label class="span-2">Extra facts, one Key=Value per line<textarea id="sim-extra" class="mono" rows="2" placeholder="AssetTag=LT-0042">${escapeHtml(extra)}</textarea></label>
    </form><div id="sim-result"><p class="pad muted">Resolves the rules of the draft for one PC. Nothing is saved.</p></div>`);
}

function readFacts() {
  const facts = {};
  for (const [name, id] of [...simFields, ['IsVM', 'sim-vm']]) {
    const value = $(`#${id}`).value.trim();
    if (value) facts[name] = value;
  }
  for (const line of $('#sim-extra').value.split(/\r?\n/)) {
    const at = line.indexOf('=');
    if (at > 0 && line.slice(0, at).trim()) facts[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return facts;
}

function wireSimulator() {
  $('#sim-form').onsubmit = (event) => {
    event.preventDefault();
    runSimulation();
  };
  if (!simRunOnOpen) return;
  simRunOnOpen = false;
  runSimulation();
  $('#sim-form').scrollIntoView({ block: 'nearest' });
}

async function runSimulation() {
  simFacts = readFacts();
  const draft = settingsDraft.ini.customsettings;
  await withBusy($('[form="sim-form"]'), async () => {
    try {
      const { variables = [], trace = [] } = await api('/api/settings/simulate', { method: 'POST', quiet: true, body: { content: draft.text, facts: simFacts } });
      if (!$('#sim-result')) return;
      suppliers = new Set(trace.map((line) => line.match(/^SET: \[(.+?)\] (.+?) = /)).filter(Boolean).map(([, section, key]) => iniId({ section, key })));
      $('#sim-result').innerHTML = `${draft.text === draft.saved ? '' : banner('info', 'Resolved with the unsaved draft.')}
        <table class="g"><thead><tr><th>Variable</th><th>Resolved value</th></tr></thead><tbody>${variables.map((v) => `<tr><td class="mono">${escapeHtml(v.key)}</td><td class="mono wrap">${escapeHtml(v.value)}</td></tr>`).join('') || '<tr class="none"><td colspan="2">No variable is set.</td></tr>'}</tbody></table>
        <details><summary>Resolution trace, ${plural(trace.length, 'line')}</summary><pre class="code">${escapeHtml(trace.join('\n'))}</pre></details>`;
      drawSettings();
    } catch (error) {
      showError(error);
    }
  });
}
