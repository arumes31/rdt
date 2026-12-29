'use strict';

// Settings: CustomSettings.ini, Bootstrap.ini and the server's .env file in one property grid.
// Classic scripts loaded in order by index.html: they share one global scope.

const iniFiles = {
  customsettings: { title: 'Deployment rules', file: 'CustomSettings.ini', hint: 'Resolve computer names, domains, applications and task sequences for each PC.' },
  bootstrap: { title: 'Bootstrap', file: 'Bootstrap.ini', hint: 'Used by WinPE before the share rules are available. Changes need a new boot image.' },
};

// What a key does, for the Effect column. Keys that are missing here simply show nothing.
const effects = {
  Priority: 'Sections are read left to right. The first value wins.',
  Properties: 'Names of your own variables.',
  OSInstall: 'NO stops every deployment of this rule.',
  OSDComputerName: 'Name of the PC. %SerialNumber% and other variables are filled in.',
  TaskSequenceID: 'Sequence to run without asking.',
  JoinDomain: 'Domain joined during setup.',
  JoinWorkgroup: 'Workgroup, when no domain is joined.',
  MachineObjectOU: 'OU of the computer account, when a machine record has none.',
  DomainAdmin: 'Account that joins the domain.',
  DomainAdminDomain: 'Domain of that account.',
  DomainAdminPassword: 'Readable for everyone with access to the share.',
  AdminPassword: 'Local administrator. Readable for everyone with access to the share.',
  TimeZoneName: 'Windows time zone name.',
  UILanguage: 'Display language.',
  UserLocale: 'Formats for dates and numbers.',
  KeyboardLocale: 'Keyboard layout.',
  RdtLanguage: 'Language of the wizard and the progress screen: de or en.',
  EventService: 'Address of this server. PCs report their progress to it.',
  EventToken: 'Must match RDT_EVENT_TOKEN. Sent over HTTPS only.',
  ApplicationTimeoutMinutes: 'An installer still running then is stopped. 0 turns it off.',
  VerifyInstallers: 'NO runs installers without comparing their recorded hashes.',
  ApplicationPreload: 'YES copies the next applications while one installs.',
  ApplicationPreloadLimitGB: 'Space these copies may take on the PC. 10 by default.',
  PeerCache: 'YES lets PCs that deploy at the same time fetch large files from each other.',
  PeerCachePort: 'Port for that, 47110 by default.',
  PeerCacheUploads: 'How many PCs one PC serves at the same time. 4 by default.',
  DriverPackWaitMinutes: 'How long the driver step waits for a missing driver pack that the server downloads. 20 by default, 0 asks for nothing.',
  PeerCacheUploadMBps: 'Limit for what one PC sends, in MB per second. 0 for none.',
  RetryOptionalApplications: 'YES retries failed optional applications once by itself.',
  MinimumTpmVersion: 'A sequence can ask for another version.',
  ApplicationProfile: 'Preselected customer profiles, as one GUID or a comma-separated list.',
  WindowsUpdate: 'YES installs updates from Windows Update.',
  VendorUpdate: 'YES runs the driver and firmware tool of the vendor.',
  SecureBootCA: '2023 writes boot files signed with the 2023 certificate.',
  OSDAllowUsbDisk: 'YES allows Windows on a USB disk.',
  OSDDiskIndex: 'Number of the disk to install to.',
  FinishAction: 'What the PC does after a successful deployment.',
  SkipBDDWelcome: 'YES goes straight to the deployment wizard.',
  SkipWizard: 'YES hides the whole wizard.',
  SkipStartMenu: 'YES goes straight to the wizard. A secure wipe still asks first.',
  WindowsEdition: 'For a task sequence that offers several images: the edition, such as Pro or Enterprise. The wizard starts with it.',
  WindowsLanguage: 'For a task sequence that offers several images: the language of Windows, such as de-DE. The wizard starts with it.',
  StartMenuCommandPrompt: 'NO takes the command prompt off the start menu.',
  SLShare: 'Folder that receives a copy of the logs.',
  DoCapture: 'YES captures an image at the end.',
  DeployRoot: 'UNC path of the share as the PC sees it.',
  UserID: 'Account that reads the share from WinPE.',
  UserDomain: 'Domain of that account.',
  UserPassword: 'Stored in plain text on the boot media.',
  WinPENetworkDriverPath: 'INF files loaded when WinPE gets no IPv4 address.',
};
const effectOf = new Map(Object.entries(effects).map(([key, text]) => [key.toLowerCase(), text]));
const isSecretKey = (key) => /pass(word|phrase)|token|secret|(^|_)pin$|BDEPin/i.test(key);

// ----- INI text: an edit changes its own line and nothing else ----------------

function parseIni(text) {
  let section = '';
  return String(text || '').split(/\r?\n/).map((raw, index) => {
    const head = raw.trim().match(/^\[([^\]]+)\]$/);
    if (head) section = head[1].trim();
    const at = raw.indexOf('=');
    const entry = !head && at > 0 && !/^\s*[;#]/.test(raw);
    return entry ? { index, raw, section, key: raw.slice(0, at).trim(), value: raw.slice(at + 1).trim(), start: raw.slice(0, at + 1) } : { index, raw, section, head: Boolean(head) };
  });
}

const joinIni = (lines, text) => lines.map((line) => line.raw).join(text.includes('\r\n') ? '\r\n' : '\n');
const iniId = (line) => `${line.section}\n${line.key}`.toLowerCase();
const iniValues = (text) => new Map(parseIni(text).filter((line) => line.key).map((line) => [iniId(line), line]));

function setIniValue(text, index, value) {
  const lines = parseIni(text);
  lines[index].raw = lines[index].start + value;
  return joinIni(lines, text);
}

function removeIniLine(text, index) {
  return joinIni(parseIni(text).filter((line) => line.index !== index), text);
}

function addIniKey(text, section, key, value) {
  const lines = parseIni(text);
  const entry = { raw: `${key}=${value}` };
  const inside = lines.filter((line) => line.section.toLowerCase() === section.toLowerCase() && (line.head || line.raw.trim()));
  if (inside.length) lines.splice(inside.at(-1).index + 1, 0, entry);
  else {
    while (lines.length && !lines.at(-1).raw.trim()) lines.pop();
    lines.push(...(lines.length ? [{ raw: '' }] : []), { raw: `[${section}]` }, entry, { raw: '' });
  }
  return joinIni(lines, text);
}

// The edits between `old` and `mine`, made again on `theirs`. Null when they touch more than keys,
// or a key that somebody else changed too: that takes a decision.
function rebaseIni(old, mine, theirs) {
  const before = iniValues(old), after = iniValues(mine);
  const apply = (text) => {
    for (const [id, line] of after) {
      if (before.get(id)?.value === line.value) continue;
      const there = iniValues(text).get(id);
      text = there ? setIniValue(text, there.index, line.value) : addIniKey(text, line.section, line.key, line.value);
    }
    for (const id of before.keys()) {
      const there = !after.has(id) && iniValues(text).get(id);
      if (there) text = removeIniLine(text, there.index);
    }
    return text;
  };
  // Comments and moved lines, from the raw editor, are not in the list of changed keys.
  const lines = (value) => value.split(/\r?\n/).map((line) => line.trimEnd()).join('\n');
  const there = iniValues(theirs);
  const clash = [...new Set([...before.keys(), ...after.keys()])].some((id) => {
    const [was, own, other] = [before, after, there].map((values) => values.get(id)?.value);
    return own !== was && other !== was && own !== other;
  });
  return !clash && lines(apply(old)) === lines(mine) ? apply(theirs) : null;
}

// ----- draft -------------------------------------------------------------------
// Kept while the operator looks at another page: { ini: { file: { saved, text } }, server, changes }

let settingsDraft = null;
const rawMode = new Set();
const foldedFiles = new Set();
const shownSecrets = new Set();
// `section\nkey` of the passwords the server keeps: empty in the file, and never shown.
let storedValues = { customsettings: new Set(), bootstrap: new Set() };
let suppliers = null; // `section\nkey` of every value the last simulation used.

function settingsChanges() {
  if (!settingsDraft) return [];
  const list = [];
  for (const [name, { saved, text }] of Object.entries(settingsDraft.ini)) {
    if (saved === text) continue;
    const old = iniValues(saved), next = iniValues(text);
    const found = list.length;
    for (const [id, line] of next) {
      if (old.get(id)?.value !== line.value) list.push({ file: name, key: line.key, from: old.get(id)?.value ?? null, to: line.value });
    }
    for (const [id, line] of old) if (!next.has(id)) list.push({ file: name, key: line.key, from: line.value, to: null });
    if (list.length === found) list.push({ file: name, key: iniFiles[name].file, from: null, to: null, text: 'comments or layout' });
  }
  for (const [key, value] of Object.entries(settingsDraft.changes)) list.push({ file: 'server', key, from: serverSetting(key).value, to: value, hidden: serverSetting(key).secret });
  return list;
}
const settingsDirty = () => settingsChanges().length > 0;
const serverSetting = (key) => settingsDraft.server.settings.find((entry) => entry.key === key);

window.addEventListener('beforeunload', (event) => { if (settingsDirty() || recordChanged()) event.preventDefault(); });

async function loadSettings() {
  const [custom, bootstrap, server] = await Promise.all([api('/api/settings/customsettings'), api('/api/settings/bootstrap'), api('/api/server')]);
  storedValues = { customsettings: new Set(custom.stored), bootstrap: new Set(bootstrap.stored) };
  const keep = (name, disk) => {
    const draft = settingsDraft?.ini[name];
    if (!draft || draft.text === draft.saved) return { saved: disk, text: disk };
    // What another browser saved meanwhile must not turn into an edit of this one.
    const text = draft.saved === disk ? draft.text : rebaseIni(draft.saved, draft.text, disk);
    return text === null ? draft : { saved: disk, text };
  };
  settingsDraft = { ini: { customsettings: keep('customsettings', custom.content), bootstrap: keep('bootstrap', bootstrap.content) }, server, changes: settingsDraft?.changes || {} };
}

// ----- property grid ------------------------------------------------------------

const booleanPairs = [['YES', 'NO'], ['TRUE', 'FALSE']];
const pairOf = (value) => {
  const pair = booleanPairs.find((words) => words.includes(value.toUpperCase()));
  return pair && pair.map((word) => (value === value.toLowerCase() ? word.toLowerCase() : value === value.toUpperCase() ? word : word[0] + word.slice(1).toLowerCase()));
};
const masked = (value, hidden) => (hidden && value ? '•'.repeat(8) : value);

function valueCell({ id, attributes, value, secret, pair, placeholder = '', number = false }) {
  if (pair) {
    return `<label class="check"><input type="checkbox" id="${id}" ${attributes} ${value === pair[0] ? 'checked' : ''}><span class="word">${escapeHtml(value)}</span></label>`;
  }
  const shown = !secret || shownSecrets.has(id);
  return `<span class="value"><input type="${number ? 'number' : shown ? 'text' : 'password'}" id="${id}" class="mono" ${attributes} value="${escapeHtml(value)}" placeholder="${escapeHtml(placeholder)}" autocomplete="off" spellcheck="false">
    ${secret ? `<button type="button" class="icon-btn" data-set="show" data-id="${id}" title="${shown ? 'Hide' : 'Show'} the value" aria-label="${shown ? 'Hide' : 'Show'} the value">${icon('eye', 13)}</button>` : ''}</span>`;
}

// The server takes everything but these for "on".
const legacyValue = (value) => (/^(0|false|no)$/i.test(value.trim()) ? '0' : '1');
const isSwitch = (key) => key === 'RDT_LEGACY_EVENTS' || key === 'RDT_REQUIRE_PC_TOKEN';
// This one is off unless the server finds a clear yes.
const switchValue = (key, value) => (key === 'RDT_LEGACY_EVENTS' ? legacyValue(value) : /^(1|true|yes)$/i.test(value.trim()) ? '1' : '0');

const savedCell = (from, value, hidden) => (from === value ? '' : from === null ? '<span class="muted">not set</span>' : `<s>${escapeHtml(masked(from, hidden)) || 'empty'}</s>`);

function iniRow(name, line, saved) {
  const from = saved.get(iniId(line))?.value ?? null;
  const hidden = isSecretKey(line.key);
  const id = `cfg-${name}-${line.index}`;
  const supplies = name === 'customsettings' && suppliers?.has(iniId(line));
  const stored = storedValues[name].has(iniId(line));
  return `<tr class="${from === line.value ? '' : 'on'}" data-line="${line.index}" data-ini-key="${escapeHtml(line.key)}">
    <td><label class="mono" for="${id}">${escapeHtml(line.key)}</label></td>
    <td>${valueCell({ id, attributes: `data-ini="${name}" data-index="${line.index}"`, value: line.value, secret: hidden, pair: pairOf(line.value), placeholder: stored ? 'kept on the server, not shown' : '' })}</td>
    <td class="mono ${supplies ? 'ok' : 'muted'}" ${supplies ? 'title="Supplies the value in the last simulation"' : ''}>[${escapeHtml(line.section)}]${supplies ? icon('check', 11, 2.6) : ''}</td>
    <td class="mono muted saved">${savedCell(from, line.value, hidden)}</td>
    <td class="muted effect">${escapeHtml(stored ? 'PCs get it from the server. Type a new value to replace it.' : effectOf.get(line.key.toLowerCase()) || '')}</td>
    <td class="more"><button type="button" class="icon-btn" data-set="remove" data-ini="${name}" data-index="${line.index}" title="Remove ${escapeHtml(line.key)}" aria-label="Remove ${escapeHtml(line.key)}">${icon('x', 12)}</button></td></tr>`;
}

const serverEffects = {
  RDT_TOKEN: 'Admin access to this console and its API.',
  RDT_TECH_TOKEN: 'Technician access. Empty turns the role off.',
  RDT_EVENT_TOKEN: 'Lets PCs report their progress, nothing else.',
  RDT_WEBHOOK_URL: 'Gets a message when a deployment fails or goes quiet.',
  RDT_LEGACY_EVENTS: 'Accept unverified reports on /MDTMonitorEvent/PostEvent.',
  RDT_REQUIRE_PC_TOKEN: 'Refuse reports with the shared EventToken. PCs need a current engine, which gets a token for each PC.',
  RDT_FINISH_RETENTION_DAYS: 'Finish summaries are deleted after this many days.',
  RDT_STATISTICS_DAYS: 'Records for the page Statistics are deleted after this many days. 0 keeps none.',
  RDT_BIND: 'Outside loopback the server refuses to start without RDT_TOKEN.',
  RDT_READ_ONLY: 'Blocks every change to the share.',
  RDT_ISO_DIR: 'Folder with Windows ISO files for the import.',
  RDT_SHARES: 'Further shares for the switcher.',
  RDT_STATE_DIR: 'Folder on this server for the monitoring list and the statistics.',
  RDT_VERSIONS_DIR: 'Folder of the version history. Must be outside the share.',
  RDT_VERSIONS_KEEP: 'Versions kept of each file. 100 when empty.',
  RDT_VERSIONS_DAYS: 'Versions are deleted after this many days. 365 when empty.',
  RDT_UPLOAD_LIMIT_GB: 'Largest upload of installers. 30 when empty.',
};

function serverRow(setting) {
  const { key, secret, editable, value, source, pending } = setting;
  const changed = key in settingsDraft.changes;
  const now = changed ? settingsDraft.changes[key] : value;
  const id = `cfg-${key}`;
  const control = !editable || !can('server:write')
    ? `<span class="mono">${secret ? (setting.set ? '•'.repeat(8) + (value ? ` ${escapeHtml(value)}` : '') : '<span class="muted">not set</span>') : escapeHtml(value) || '<span class="muted">default</span>'}</span>`
    : isSwitch(key) ? valueCell({ id, attributes: `data-server="${key}"`, value: switchValue(key, now), pair: ['1', '0'] })
      : `<span class="value">${valueCell({ id, attributes: `data-server="${key}"`, value: secret ? settingsDraft.changes[key] ?? '' : now, secret, number: key === 'RDT_FINISH_RETENTION_DAYS' || key === 'RDT_STATISTICS_DAYS', placeholder: secret ? (setting.set ? (value ? `set: ${value}` : 'set, not shown') : 'not set') : 'default' })}
        ${/_TOKEN$/.test(key) ? `<button type="button" class="icon-btn" data-set="rotate" data-key="${key}" title="Generate a new ${key}" aria-label="Generate a new ${key}">${icon('refresh', 13)}</button>` : ''}
        ${secret && setting.set && key !== 'RDT_TOKEN' ? `<button type="button" class="icon-btn" data-set="clear" data-key="${key}" title="Clear ${key}" aria-label="Clear ${key}">${icon('x', 12)}</button>` : ''}</span>`;
  return `<tr class="${changed ? 'on' : ''}" data-key="${key}"><td>${editable ? `<label class="mono" for="${id}">${key}</label>` : `<span class="mono">${key}</span>`}</td><td>${control}</td>
    <td class="mono muted">${{ file: '.env', environment: 'environment', default: 'default' }[source]}</td>
    <td class="muted saved">${changed ? `<s class="mono">${secret ? (setting.set ? '•'.repeat(8) : 'not set') : escapeHtml(value || 'default')}</s>` : pending ? badge('After a restart', 'warn') : ''}</td>
    <td class="muted effect">${escapeHtml(serverEffects[key])}</td><td></td></tr>`;
}

function fileHead(name, title, file, extra) {
  const open = !foldedFiles.has(name);
  return `<tr class="group"><th colspan="6"><div><button type="button" class="fold" data-set="fold" data-file="${name}" aria-expanded="${open}">${icon(open ? 'down' : 'right', 12)}<b>${escapeHtml(title)}</b><span class="mono muted">${escapeHtml(file)}</span></button><span class="grow"></span>${open ? extra : ''}</div></th></tr>`;
}

function propertyGrid() {
  const { ini, server } = settingsDraft;
  const files = Object.entries(iniFiles).map(([name, about]) => {
    const { text, saved } = ini[name];
    const raw = rawMode.has(name);
    const old = iniValues(saved);
    const lines = parseIni(text).filter((line) => line.key);
    const extra = `<button type="button" class="btn" data-set="add" data-file="${name}">Add key</button>
      <span class="switch" role="group" aria-label="Editor for ${about.file}">${[['guided', 'Guided'], ['raw', 'Raw']].map(([mode, label]) => `<button type="button" class="btn" data-ini-toggle="${name}" data-mode="${mode}" aria-pressed="${raw === (mode === 'raw')}">${label}</button>`).join('')}</span>`;
    const body = foldedFiles.has(name) ? '' : raw
      ? `<tr><td colspan="6" class="raw"><p class="hint">${escapeHtml(about.hint)}</p><textarea id="${name}-raw" class="code" data-raw="${name}" rows="18" spellcheck="false" aria-label="${about.file}">${escapeHtml(text)}</textarea></td></tr>`
      : lines.map((line) => iniRow(name, line, old)).join('') || `<tr class="none"><td colspan="6">${escapeHtml(about.hint)} The file has no keys yet.</td></tr>`;
    return `<tbody data-file="${name}">${fileHead(name, about.title, about.file, extra)}${body}</tbody>`;
  }).join('');
  const note = server.file ? `Read at start from ${server.file}. Saving writes the file; restart the server to use the new values.`
    : 'Start the server with RDT_ENV_FILE=<path of the .env file> to change these values here.';
  return `<table class="g props"><thead><tr><th>Key</th><th>Value</th><th>Set in</th><th>Saved value</th><th>Effect</th><th class="more"><span class="sr">Remove</span></th></tr></thead>${files}
    <tbody data-file="server">${fileHead('server', 'Server and tokens', server.file ? '.env' : 'environment', '')}
    ${foldedFiles.has('server') ? '' : `<tr class="note"><td colspan="6">${server.restart ? badge('Restart the server to use the saved values.', 'warn') : ''} ${escapeHtml(note)}</td></tr>${server.settings.map(serverRow).join('')}`}</tbody></table>`;
}

function drawSettings() {
  const host = $('#settings-grid');
  if (!host) return;
  const focus = host.contains(document.activeElement) && document.activeElement.id;
  host.innerHTML = propertyGrid();
  // Whoever may only read the rules gets no fields that look as if they could be saved.
  if (!can('settings:write')) $$('input, select, textarea, [data-set]', host).forEach((field) => { field.disabled = true; });
  if (focus) document.getElementById(focus)?.focus({ preventScroll: true });
  const { ini, server } = settingsDraft;
  const keys = Object.values(ini).reduce((sum, { text }) => sum + iniValues(text).size, server.settings.length);
  $('#settings-count').textContent = `${keys} keys in 3 files`;
  drawSaveBar();
}

function drawSaveBar() {
  const changes = settingsChanges();
  const bar = $('#save-bar');
  updateTree();
  bar.hidden = !changes.length;
  if (!changes.length) return;
  const files = new Set(changes.map((change) => change.file)).size;
  const show = (change) => change.text || `${change.from === null ? 'not set' : masked(change.from, change.hidden || isSecretKey(change.key)) || 'empty'} → ${change.to === null ? 'removed' : masked(change.to, change.hidden || isSecretKey(change.key)) || 'empty'}`;
  $('#save-count').textContent = plural(changes.length, 'unsaved change');
  $('#save-list').textContent = changes.map((change) => `${change.key}: ${show(change)}`).join('   ');
  $('#save-list').title = changes.map((change) => `${change.key}: ${show(change)}`).join('\n');
  $('#save-all').textContent = `Save to ${plural(files, 'file')}`;
}

// The grid keeps the focused field while typing: only its own row and the bar below change.
function editValue(input) {
  const value = input.type === 'checkbox' ? null : input.value;
  const row = input.closest('tr');
  if (input.dataset.server) {
    const key = input.dataset.server;
    const setting = serverSetting(key);
    const next = value ?? (input.checked ? '1' : '0');
    if (setting.secret ? next === '' : next === (isSwitch(key) ? switchValue(key, setting.value) : setting.value)) delete settingsDraft.changes[key];
    else settingsDraft.changes[key] = next.trim();
    if (value === null) $('.word', row).textContent = next;
    row.classList.toggle('on', key in settingsDraft.changes);
    $('.saved', row).innerHTML = key in settingsDraft.changes ? `<s class="mono">${setting.secret ? (setting.set ? '•'.repeat(8) : 'not set') : escapeHtml(setting.value || 'default')}</s>` : '';
  } else {
    const draft = settingsDraft.ini[input.dataset.ini];
    const line = parseIni(draft.text)[Number(input.dataset.index)];
    const next = value ?? pairOf(line.value)[input.checked ? 0 : 1];
    draft.text = setIniValue(draft.text, line.index, next);
    const from = iniValues(draft.saved).get(iniId(line))?.value ?? null;
    if (value === null) $('.word', row).textContent = next;
    row.classList.toggle('on', from !== next.trim());
    $('.saved', row).innerHTML = savedCell(from, next.trim(), isSecretKey(line.key));
  }
  drawSaveBar();
}

const randomToken = () => Array.from(crypto.getRandomValues(new Uint8Array(32)), (byte) => byte.toString(16).padStart(2, '0')).join('');

function settingsClick(event) {
  const toggle = event.target.closest('[data-ini-toggle]');
  if (toggle) {
    toggle.dataset.mode === 'raw' ? rawMode.add(toggle.dataset.iniToggle) : rawMode.delete(toggle.dataset.iniToggle);
    return drawSettings();
  }
  const button = event.target.closest('[data-set]');
  if (!button) return;
  const { set, file, key, id } = button.dataset;
  if (set === 'fold') foldedFiles.has(file) ? foldedFiles.delete(file) : foldedFiles.add(file);
  if (set === 'show') shownSecrets.has(id) ? shownSecrets.delete(id) : shownSecrets.add(id);
  if (set === 'add') return addKeyForm(file);
  if (set === 'remove') {
    const draft = settingsDraft.ini[button.dataset.ini];
    draft.text = removeIniLine(draft.text, Number(button.dataset.index));
  }
  if (set === 'rotate') {
    settingsDraft.changes[key] = randomToken();
    shownSecrets.add(`cfg-${key}`);
    toast(`New ${key} generated. Copy it now: after saving it is not shown again.`, 'info');
  }
  if (set === 'clear') settingsDraft.changes[key] = '';
  drawSettings();
}

function addKeyForm(name) {
  const draft = settingsDraft.ini[name];
  const sections = [...new Set(parseIni(draft.text).map((line) => line.section).filter(Boolean))];
  openModal(`Add key to ${iniFiles[name].file}`, `<form id="key-form"><div class="form-grid">
      <div class="field"><label for="key-section">Section</label><input type="text" id="key-section" class="mono" list="key-sections" required pattern="[^\\[\\]]+" value="${sections.includes('Default') ? 'Default' : ''}"><datalist id="key-sections">${sections.map((section) => `<option value="${escapeHtml(section)}"></option>`).join('')}</datalist><span class="hint">A new name adds the section. List it in Priority to use it.</span></div>
      <div class="field"><label for="key-name">Key</label><input type="text" id="key-name" class="mono" list="key-names" required pattern="[^=;#\\[\\s][^=]*"><datalist id="key-names">${Object.keys(effects).map((key) => `<option value="${key}"></option>`).join('')}</datalist></div>
      <div class="field span-2"><label for="key-value">Value</label><input type="text" id="key-value" class="mono"></div></div>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Add to draft</button></div></form>`);
  $('#key-name').focus();
  $('#key-form').onsubmit = (event) => {
    event.preventDefault();
    const section = $('#key-section').value.trim(), key = $('#key-name').value.trim();
    if (iniValues(draft.text).has(iniId({ section, key }))) return toast(`${key} is already set in [${section}].`, 'error');
    draft.text = addIniKey(draft.text, section, key, $('#key-value').value.trim());
    closeModal();
    drawSettings();
  };
}

// A line that goes takes its password on the server with it: ask first.
async function putRules(name, body) {
  try {
    await api(`/api/settings/${name}`, { method: 'PUT', body });
  } catch (error) {
    if (error.status !== 412) throw error;
    if (!window.confirm(`${error.message}. Undo cannot bring it back. Save anyway?`)) throw new Error('Not saved: the stored password would have been deleted.');
    await api(`/api/settings/${name}`, { method: 'PUT', body: { ...body, forget: true } });
  }
}

async function saveSettings(button) {
  await withBusy(button, async () => {
    let saved = 0;
    try {
      for (const name of Object.keys(iniFiles)) {
        // Typing goes on during the request: only what was sent counts as saved.
        const { text, saved: base } = settingsDraft.ini[name];
        if (text === base) continue;
        try {
          await putRules(name, { content: text, base });
        } catch (error) {
          if (error.status !== 409) throw error;
          await loadSettings();
          throw new Error(settingsDraft.ini[name].saved === base
            ? `Somebody else changed the same part of ${iniFiles[name].file}. Note your values, then discard the draft to load the new file.`
            : `Somebody else changed ${iniFiles[name].file}. Your edits are now on top of the new version: check them and save again.`);
        }
        settingsDraft.ini[name].saved = text;
        saved += 1;
      }
      // A new password is on the server now, and its line in the file is empty again.
      if (saved && Object.values(storedValues).some((set) => set.size)) await loadSettings();
      if (saved) toast(`Rules saved to ${plural(saved, 'file')}`);
      const sent = { ...settingsDraft.changes };
      if (Object.keys(sent).length) {
        try {
          settingsDraft.server = await api('/api/server', { method: 'PUT', body: { ...sent, revision: settingsDraft.server.revision } });
        } catch (error) {
          if (error.status !== 409) throw error;
          await loadSettings();
          throw new Error('The server was restarted, or somebody else changed its settings. Check your edits and save again: they replace what is there now.');
        }
        for (const [key, value] of Object.entries(sent)) if (settingsDraft.changes[key] === value) delete settingsDraft.changes[key];
        // Not one toast for both: undo puts files of the share back, not the .env file.
        toast('.env saved. Restart the server to use it.');
      }
    } catch (error) {
      toast(error.message, 'error');
    }
    drawSettings();
  });
}

function discardSettings() {
  if (!leaveRecord()) return;
  for (const draft of Object.values(settingsDraft.ini)) draft.text = draft.saved;
  settingsDraft.changes = {};
  toast('Draft discarded', 'info');
  render(); // Also loads what somebody else saved meanwhile.
}

async function viewSettings() {
  const [, winget, data, ops, branding] = await Promise.all([loadSettings(), optional('/api/winget', null), api('/api/state'), api('/api/ops/status'), optional('/api/branding', null)]);
  state.ops = ops;
  updateShell(data);
  setPage('Settings', '', [
    tool('sim-run', 'play', 'Simulate', { main: true }),
    tool('retry', 'refresh', 'Reload files'),
    tool('settings-backup', 'download', 'Download files'),
    tool('', 'clock', 'Versions', { href: '#/versions/Control/CustomSettings.ini' }),
  ].join(''));
  setView(`<div class="settings">
    <div class="settings-main">
      ${pane('Property grid', '<span class="muted" id="settings-count"></span>', '<div id="settings-grid"></div>')}
      <div class="settings-side">${integrationsPane(winget)}${branding ? brandingPane(branding) : ''}${alertsPane()}${simulatorPane()}</div>
    </div>
    <div id="save-bar" role="region" aria-label="Unsaved changes" hidden><b id="save-count" role="status"></b><span id="save-list" class="mono"></span>
      <button type="button" class="btn" data-action="sim-run">Simulate draft</button><button type="button" class="btn" data-action="settings-discard">Discard</button>
      <button type="button" class="btn btn-primary" data-need="settings:write" data-action="settings-save" id="save-all"></button></div></div>`);
  drawSettings();
  const host = $('#settings-grid');
  host.onclick = settingsClick;
  host.oninput = (event) => {
    if (event.target.dataset.raw) {
      const draft = settingsDraft.ini[event.target.dataset.raw];
      // A textarea only knows \n: without this every line would count as changed.
      draft.text = draft.saved.includes('\r\n') ? event.target.value.replace(/\n/g, '\r\n') : event.target.value;
      drawSaveBar();
    } else if (event.target.dataset.ini || event.target.dataset.server) editValue(event.target);
  };
  loadAlerts();
  wireSimulator();
  if (branding) wireBranding(branding);
}
