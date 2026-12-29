'use strict';

// Step editor: the groups and steps of any task sequence as a tree, with a property sheet for the selected one.
// The server keeps everything in TS.xml that has no field here.
// Classic scripts loaded in order by index.html: they share one global scope.

const phaseNames = { '': 'Any', WinPE: 'Windows PE', FullOS: 'Installed Windows', WinPEandFullOS: 'Both' };

// The words for the kinds of step in steptypes.rs, by the same IDs.
// fields: [variable, label, kind of input, hint]; an array instead of a kind is a list to choose from.
const stepKinds = {
  command: { group: 'General', label: 'Run command line', hint: 'Runs a program or script. Variables such as %SCRIPTROOT% are filled in.' },
  powershell: { group: 'General', label: 'Run PowerShell script', hint: 'Runs a script from the Scripts folder of the share.',
    fields: [['ScriptName', 'Script', 'text', 'File name in Scripts, or a path in the share.'], ['Parameters', 'Parameters', 'text', '-Name Value']] },
  script: { group: 'General', label: 'Run your own script', hint: 'A PowerShell script that is part of this sequence.',
    fields: [['ScriptText', 'Script', 'code', 'Runs in PowerShell 7. A code other than 0 or 3010 at the end (exit 1) counts as an error.'], ['Parameters', 'Parameters', 'text', 'For param() at the start of the script, such as -Name "%OSDComputerName%"']] },
  variable: { group: 'General', label: 'Set variable', hint: 'Later steps and conditions can use the variable.',
    fields: [['VariableName', 'Variable', 'text'], ['VariableValue', 'Value', 'value']] },
  restart: { group: 'General', label: 'Restart computer', hint: 'The deployment continues with the next step after the restart.' },
  gather: { group: 'General', label: 'Gather', hint: 'Reads make, model, serial number and network of the PC.' },
  nextphase: { group: 'General', label: 'Next phase', hint: 'Moves the variable PHASE on. Imported sequences use it in the conditions of their groups.' },
  validate: { group: 'General', label: 'Validate', hint: 'Stops when the PC is too small for Windows.',
    fields: [['ImageMemory', 'Memory in MB', 'text'], ['ImageProcessorSpeed', 'Processor speed in MHz', 'text'], ['ImageSize', 'Disk space in MB', 'text'], ['VerifyOS', 'Current system must be', [['CLIENT', 'Client'], ['SERVER', 'Server']]]] },
  'disk-uefi': { group: 'Disk', label: 'Format and partition disk (UEFI)', hint: 'Erases the disk.', fields: [['OSDDiskIndex', 'Disk number', 'text']] },
  'disk-bios': { group: 'Disk', label: 'Format and partition disk (BIOS)', hint: 'Erases the disk.', fields: [['OSDDiskIndex', 'Disk number', 'text']] },
  wipe: { group: 'Disk', label: 'Wipe disk', hint: 'Overwrites every local disk. It only runs with the setting below, or WipeDisk=TRUE in the rules.', fields: [['WipeDisk', 'Wipe all disks', [['', 'As the rules say'], ['TRUE', 'Yes']]]] },
  configure: { group: 'Windows', label: 'Configure', hint: 'Fills in the answer file. It belongs before the image.' },
  'install-os': { group: 'Windows', label: 'Install operating system', hint: 'Applies the Windows image.',
    fields: [['OSGUID', 'Operating system', 'os'], ['ImageChoices', 'Also offer', 'os-list', 'The wizard then asks for edition and language. Without the wizard, the rules WindowsEdition and WindowsLanguage choose.']] },
  drivers: { group: 'Windows', label: 'Inject drivers', hint: 'Always installs the driver pack of the model. A selection profile adds registered drivers.', fields: [['DriverSelectionProfile', 'Driver selection profile', 'profile']] },
  'updates-offline': { group: 'Windows', label: 'Apply update packages', hint: 'Installs registered packages into the applied image.', fields: [['PackageSelectionProfile', 'Selection profile', 'text']] },
  cleanup: { group: 'Windows', label: 'Clean up after the image', hint: 'Removes the temporary account and the driver folder in the new Windows.' },
  'windows-update': { group: 'Windows', label: 'Windows Update', hint: 'Installs updates in the new Windows.' },
  'language-packs': { group: 'Windows', label: 'Install language packs', hint: 'Installs the language packs that the rules name.' },
  application: { group: 'Applications', label: 'Install an application', hint: 'Installs one application and what it depends on.', fields: [['ApplicationGUID', 'Application', 'app']] },
  applications: { group: 'Applications', label: 'Install chosen applications', hint: 'Installs what the technician picks in the wizard and what the rules name.' },
  roles: { group: 'Settings', label: 'Install roles and features', hint: 'For Windows Server.',
    fields: [['OSRoles', 'Roles', 'text'], ['OSRoleServices', 'Role services', 'text'], ['OSFeatures', 'Features', 'text']] },
  domain: { group: 'Settings', label: 'Recover from domain', hint: 'Checks that the PC joined the domain, and joins it when it did not.',
    fields: [['JoinDomain', 'Domain', 'text', 'Empty: the domain of the rules. The step is skipped when there is none.'], ['MachineObjectOU', 'Organizational unit', 'text'], ['DomainErrorRecovery', 'When it did not', [['AUTO', 'Join and restart'], ['MANUAL', 'Ask'], ['FAIL', 'Stop']]]] },
  bitlocker: { group: 'Settings', label: 'Enable BitLocker', hint: 'Uses the BitLocker rules, such as BdeInstall.' },
  'bitlocker-suspend': { group: 'Settings', label: 'Suspend BitLocker', hint: 'For one restart, for example before a firmware update.' },
  network: { group: 'Settings', label: 'Apply network settings', hint: 'Sets static addresses from the rules.' },
  policy: { group: 'Settings', label: 'Apply local GPO package', hint: 'Needs ApplyGPOPack in the rules.', fields: [['GPOPackPath', 'Folder of the package', 'text']] },
  tattoo: { group: 'Settings', label: 'Tattoo', hint: 'Writes into the registry which sequence made this PC.' },
  'vendor-update': { group: 'Settings', label: 'Vendor driver and firmware updates', hint: 'Needs VendorUpdate=YES in the rules.' },
  firmware: { group: 'Settings', label: 'BIOS and firmware updates', hint: 'With the tool of the maker. Needs mains power, and suspends BitLocker by itself.' },
  'firmware-settings': { group: 'Settings', label: 'BIOS settings', hint: 'Compares the BIOS with the rules. It changes something only with BIOSSettingsMode=APPLY in the rules.' },
  'built-in-apps': { group: 'Windows', label: 'Remove built-in apps', hint: 'Removes the apps chosen for the image on the page Built-in apps.' },
  compliance: { group: 'Settings', label: 'Check compliance', hint: 'Compares the PC with the Compliance rules. It belongs at the end.' },
  autopilot: { group: 'Settings', label: 'Collect Autopilot hash', hint: 'Saves the hardware hash for Intune.' },
  'groups-capture': { group: 'User data', label: 'Capture groups', hint: 'Remembers the members of the local groups.' },
  'groups-restore': { group: 'User data', label: 'Restore groups', hint: 'Adds the remembered members again.' },
  'state-capture': { group: 'User data', label: 'Capture user state', hint: 'Saves user files and settings with USMT.' },
  'state-restore': { group: 'User data', label: 'Restore user state', hint: 'Brings the saved user files and settings back.' },
  sysprep: { group: 'Capture', label: 'Run Sysprep', hint: 'Prepares the installed Windows for a capture.' },
  'winpe-stage': { group: 'Capture', label: 'Copy Windows PE to the disk', hint: 'So that the PC can start it for the capture.' },
  'winpe-boot': { group: 'Capture', label: 'Start Windows PE next', hint: 'Adds Windows PE to the boot menu for the next restart.' },
  capture: { group: 'Capture', label: 'Capture image', hint: 'Writes the disk to an image file.' },
  'roles-remove': { group: 'Settings', label: 'Remove roles and features', hint: 'For Windows Server.',
    fields: [['OSRoles', 'Roles', 'text'], ['OSRoleServices', 'Role services', 'text'], ['OSFeatures', 'Features', 'text']] },
  'winpe-start': { group: 'Capture', label: 'Start Windows PE', hint: 'Puts Windows PE on the disk and starts it at the next restart, to replace the installed Windows.' },
  oem: { group: 'Windows', label: 'Copy OEM folders', hint: 'Copies the $OEM$ folders of the share into the new Windows.' },
  'bios-check': { group: 'General', label: 'Check BIOS', hint: 'Stops when the BIOS is on the list ZTIBIOSCheck.xml in Scripts.' },
  // From MDT. `old`: named, but not offered under "Add step".
  reporting: { group: 'Settings', old: true, label: 'Opt in to CEIP and WER', hint: 'Turns on the customer experience program and error reports of older Windows versions.' },
  recovery: { group: 'Windows', old: true, label: 'Add Windows Recovery (WinRE)', hint: 'Does nothing on Windows 10 and 11: the image has its recovery. It can go.' },
  'copy-scripts': { group: 'General', old: true, label: 'Copy scripts', hint: 'Does nothing in RDT, which brings its scripts by itself. It can go.' },
  'migration-file': { group: 'User data', old: true, label: 'Generate application migration file', hint: 'Does nothing with the current USMT. It can go.' },
  rollback: { group: 'Windows', old: true, label: 'Setup rollback', hint: 'Part of an upgrade with the Windows setup.' },
  vhd: { group: 'Disk', old: true, label: 'Create virtual hard disk', hint: 'For a deployment into a VHD.' },
};

let stepEdit = null; // The open editor: { id, tree, saved, past, future, selected, closed, field, types, guided }
let stepKey = 0;

const stepsDirty = () => Boolean(stepEdit && $('#step-tree') && JSON.stringify(stepEdit.tree) !== stepEdit.saved);
// Given up: the answer brings the edits back when the action behind it fails.
function discardSteps() {
  const { saved } = stepEdit;
  const edit = stepEdit;
  edit.saved = JSON.stringify(edit.tree);
  return () => { edit.saved = saved; };
}

// ----- the tree ------------------------------------------------------------------

function eachStep(nodes, visit, parent = null, level = 1) {
  nodes.forEach((node, index) => {
    visit({ node, list: nodes, index, parent, level });
    eachStep(node.children, visit, node, level + 1);
  });
}

function findStep(key) {
  let found = null;
  eachStep(stepEdit.tree.nodes, (place) => { if (place.node.key === key) found = place; });
  return found;
}

function visibleSteps() {
  const rows = [];
  const add = (nodes, parent, level) => nodes.forEach((node, index) => {
    rows.push({ node, list: nodes, index, parent, level });
    if (node.group && !stepEdit.closed.has(node.key)) add(node.children, node, level + 1);
  });
  add(stepEdit.tree.nodes, null, 1);
  return rows;
}

// The server sends the XML of each step to look at. It must only go back when somebody edited it.
function adoptStep(node) {
  node.key = ++stepKey;
  node.source = node.xml || '';
  delete node.xml;
  node.children.forEach(adoptStep);
  return node;
}

const actionParts = (action) => {
  const match = String(action || '').toLowerCase().match(/([a-z]+\.wsf)"?\s*(.*)$/);
  return match ? [match[1], match[2].replace(/["\s]+/g, ' ').trim()] : [String(action || '').trim().toLowerCase(), ''];
};
const stepVariable = (node, name) => node.variables.find((v) => (v.name || v.property).toLowerCase() === name.toLowerCase());

// Which entry of stepKinds an existing step is, or `command`.
function kindOf(node) {
  if (node.kind) return node.kind;
  const [file, options] = actionParts(node.action);
  if (file === 'ztidiskpart.wsf') return stepVariable(node, 'OSDPartitionStyle')?.value === 'GPT' ? 'disk-uefi' : 'disk-bios';
  if (node.type === 'BDD_InstallApplication' || file === 'ztiapplications.wsf') return stepVariable(node, 'ApplicationGUID')?.value ? 'application' : 'applications';
  if (stepVariable(node, 'ScriptText')) return 'script';
  const known = stepEdit.types.filter(({ node: type }) => type.action);
  const same = known.find(({ node: type }) => { const parts = actionParts(type.action); return parts[0] === file && parts[1] === options; })
    || known.find(({ node: type }) => type.type && type.type === node.type && !/RunCommandLine/.test(type.type))
    || (file.endsWith('.wsf') && known.find(({ node: type }) => actionParts(type.action)[0] === file));
  return same?.id || 'command';
}

const stepTitle = (node) => (node.xml ? node.xml.match(/<step[^>]*?\sname="([^"]*)"/)?.[1] : node.name) || t(node.group ? 'Group without a name' : 'Step without a name');

function stepRow({ node, level }) {
  const selected = stepEdit.selected === node.key;
  const open = !stepEdit.closed.has(node.key);
  const marks = [
    node.disable ? badge('Off') : '',
    node.condition ? `<span title="Has a condition" class="muted">${icon('sliders', 12)}<span class="sr">Has a condition</span></span>` : '',
    node.runIn && node.runIn !== 'WinPEandFullOS' ? `<span class="muted">${escapeHtml(phaseNames[node.runIn] || node.runIn)}</span>` : '',
    node.xml ? badge('XML') : '',
  ].join('');
  return `<div class="node ${node.group ? 'group' : ''} ${node.disable ? 'off' : ''}" role="treeitem" data-key="${node.key}" aria-level="${level}" aria-selected="${selected}" ${node.group ? `aria-expanded="${open}"` : ''}
      tabindex="${selected ? 0 : -1}" draggable="${stepsWritable()}" style="padding-left:${level * 16 - 8}px">
    ${node.group ? `<span class="fold" data-fold>${icon(open ? 'down' : 'right', 11)}</span>` : '<span class="fold"></span>'}
    <span class="name truncate">${escapeHtml(stepTitle(node))}</span><span class="grow"></span>${marks}</div>`;
}

const stepsWritable = () => allowed({ need: 'sequences:write' });

// While somebody types in a field, the page must not move: on a phone the tree lies above the fields.
function drawStepTree(focus = false, scroll = true) {
  const tree = $('#step-tree');
  if (!tree) return;
  focus ||= tree.contains(document.activeElement);
  const root = stepEdit.selected === 0;
  tree.innerHTML = `<div class="node root" role="treeitem" data-key="0" aria-level="1" aria-selected="${root}" tabindex="${root ? 0 : -1}">${icon('list', 13)}<b class="name truncate">${escapeHtml(stepEdit.tree.name)}</b></div>
    ${visibleSteps().map(stepRow).join('')}`;
  if (focus) $('[tabindex="0"]', tree)?.focus();
  if (scroll) $('[tabindex="0"]', tree)?.scrollIntoView({ block: 'nearest' });
  drawStepBar();
}

function drawStepBar() {
  const dirty = stepsDirty();
  for (const [action, on] of [['steps-save', dirty], ['steps-undo', stepEdit.past.length], ['steps-redo', stepEdit.future.length]]) {
    const button = $(`[data-action="${action}"]`);
    if (button) button.disabled = !on;
  }
  $('#step-count').textContent = `${plural(countSteps(), 'step')}${dirty ? ', not saved' : ''}`;
}

function countSteps() {
  let count = 0;
  eachStep(stepEdit.tree.nodes, ({ node }) => { if (!node.group) count += 1; });
  return count;
}

// ----- changes, undo and redo ------------------------------------------------------

const stepSnapshot = () => JSON.stringify({ tree: stepEdit.tree, selected: stepEdit.selected });

// Typing in one field is one step back. Everything else is a step of its own.
function changeSteps(edit, field = '') {
  if (!field || field !== stepEdit.field) {
    stepEdit.past.push(stepSnapshot());
    if (stepEdit.past.length > 100) stepEdit.past.shift();
    stepEdit.future = [];
  }
  stepEdit.field = field;
  edit();
  drawStepTree(false, !field);
  if (!field) drawStepFields();
}

function travelSteps(from, to) {
  if (!from.length) return;
  to.push(stepSnapshot());
  const { tree, selected } = JSON.parse(from.pop());
  Object.assign(stepEdit, { tree, selected, field: '' });
  drawStepTree();
  drawStepFields();
}

const tellSteps = (text) => { $('#step-status').textContent = text; };

function selectStep(key, focus = true) {
  stepEdit.selected = key;
  stepEdit.field = '';
  drawStepTree(focus);
  drawStepFields();
}

function toggleStep(key, open = stepEdit.closed.has(key)) {
  if (open) stepEdit.closed.delete(key);
  else stepEdit.closed.add(key);
  // The selection must not stay on a row that is hidden now.
  if (!open && stepEdit.selected && !visibleSteps().some((row) => row.node.key === stepEdit.selected)) return selectStep(key);
  drawStepTree();
}

const holdsStep = (node, key) => node.key === key || node.children.some((child) => holdsStep(child, key));

// Put a node into `list` before `index`, both counted before it leaves its place.
function moveStep(key, list, index, parent) {
  const from = findStep(key);
  if (!from || (parent && holdsStep(from.node, parent.key))) return;
  if (from.list === list && (index === from.index || index === from.index + 1)) return;
  changeSteps(() => {
    from.list.splice(from.index, 1);
    list.splice(from.list === list && index > from.index ? index - 1 : index, 0, from.node);
    if (parent) stepEdit.closed.delete(parent.key);
  });
  const at = findStep(key);
  tellSteps(`${stepTitle(at.node)}: position ${at.index + 1} of ${at.list.length}${at.parent ? ` in ${stepTitle(at.parent)}` : ''}`);
}

// One place up or down through the visible tree: into open groups and out of them again.
function nudgeStep(key, step) {
  const at = findStep(key);
  if (!at) return;
  const next = at.list[at.index + step];
  if (next?.group && !stepEdit.closed.has(next.key)) moveStep(key, next.children, step > 0 ? 0 : next.children.length, next);
  else if (next) moveStep(key, at.list, step > 0 ? at.index + 2 : at.index - 1, at.parent);
  else if (at.parent) leaveGroup(key, step > 0);
}

function leaveGroup(key, after = true) {
  const at = findStep(key);
  if (!at?.parent) return;
  const outer = findStep(at.parent.key);
  moveStep(key, outer.list, outer.index + (after ? 1 : 0), outer.parent);
}

function enterGroup(key) {
  const at = findStep(key);
  const before = at?.list[at.index - 1];
  if (before?.group) moveStep(key, before.children, before.children.length, before);
}

function insertStep(node) {
  const at = findStep(stepEdit.selected);
  const into = at?.node.group && !stepEdit.closed.has(at.node.key);
  changeSteps(() => {
    if (into) at.node.children.unshift(node);
    else if (at) at.list.splice(at.index + 1, 0, node);
    else stepEdit.tree.nodes.push(node);
    stepEdit.selected = node.key;
  });
  $('#step-name')?.select();
}

const emptyStep = { group: false, type: '', name: '', description: '', disable: false, continueOnError: false, successCodes: '', runIn: '', startIn: '', retryCount: '', retryPauseSeconds: '', timeLimitMinutes: '', required: false, action: '', variables: [], condition: '', other: [], children: [] };

function addStepOf(id) {
  const type = stepEdit.types.find((entry) => entry.id === id);
  insertStep({ ...adoptStep(structuredClone({ ...emptyStep, ...type.node })), kind: id });
}

const addGroup = () => insertStep(adoptStep({ ...structuredClone(emptyStep), group: true, name: 'New group' }));

function duplicateStep(key) {
  const at = findStep(key);
  if (!at) return;
  const copy = structuredClone(at.node);
  const renew = (node) => { node.key = ++stepKey; node.children.forEach(renew); };
  renew(copy);
  changeSteps(() => {
    at.list.splice(at.index + 1, 0, copy);
    stepEdit.selected = copy.key;
  });
}

function deleteStep(key) {
  const at = findStep(key);
  if (!at) return;
  changeSteps(() => {
    at.list.splice(at.index, 1);
    stepEdit.selected = (at.list[at.index] || at.list[at.index - 1] || at.parent)?.key ?? 0;
  });
  tellSteps(`${stepTitle(at.node)} deleted`);
}

function stepAddMenu(anchor) {
  const offered = Object.entries(stepKinds).filter(([, kind]) => !kind.old);
  const groups = [...new Set(offered.map(([, kind]) => kind.group))];
  openMenu(anchor, groups.map((group) => ({
    label: group,
    sub: offered.filter(([, kind]) => kind.group === group).map(([id, kind]) => ({ label: kind.label, run: () => addStepOf(id) })),
  })));
}

// ----- fields ------------------------------------------------------------------------

function conditionLines(xml) {
  const doc = new DOMParser().parseFromString(xml, 'application/xml');
  const text = (node, name) => [...node.children].find((c) => c.getAttribute('name')?.toLowerCase() === name)?.textContent ?? node.getAttribute(name) ?? '';
  const words = { equals: '=', notequals: '≠', greaterthan: '>', lessthan: '<', greaterthanorequals: '≥', lessthanorequals: '≤' };
  const line = (node) => {
    if (node.nodeName === 'operator') return `(${[...node.children].map(line).join(/^or$/i.test(node.getAttribute('type')) ? ' or ' : ' and ')})`;
    if (!/VariableCondition/.test(node.getAttribute('type') || '')) return 'a rule that is only shown as XML';
    const operator = text(node, 'operator');
    return `${text(node, 'variable')} ${words[operator.toLowerCase()] || operator} ${text(node, 'value') || '(empty)'}`;
  };
  return [...doc.documentElement.children].map(line);
}

const optionList = (choices, value) => choices.map(([key, label]) => `<option value="${escapeHtml(key)}" ${String(key).toLowerCase() === String(value).toLowerCase() ? 'selected' : ''}>${escapeHtml(label)}</option>`).join('');
const stepText = (id, label, value, { mono = false, hint = '', placeholder = '', source = 'field' } = {}) => sheetRow(label, `<input type="text" id="${id}" class="${mono ? 'mono' : ''}" data-${source}="${id.slice(5)}" ${id === 'step-name' ? 'maxlength="250"' : ''} value="${escapeHtml(value)}" placeholder="${escapeHtml(placeholder)}" ${mono ? 'autocomplete="off" spellcheck="false"' : ''}>`, { id, hint });
const stepNumber = (field, label, node, max, unit, placeholder, hint) => sheetRow(label, unitField(unit, `<input type="number" id="step-${field}" data-field="${field}" min="0" max="${max}" value="${escapeHtml(node[field])}" placeholder="${escapeHtml(placeholder)}">`), { id: `step-${field}`, hint });
// `not`: the sequence notes the opposite of what the switch says.
const stepSwitch = (flag, label, on, hint = '', not = false) => sheetRow(label, onOff(`step-${flag}`, label, on, `data-flag="${flag}" ${not ? 'data-not' : ''}`), { hint });

function kindField(node, [name, label, kind, hint], number) {
  const value = stepVariable(node, name)?.value ?? '';
  const id = `step-field-${number}`;
  const attributes = `id="${id}" data-variable="${escapeHtml(name)}"`;
  const select = (choices) => {
    const known = choices.some(([key]) => (kind === 'app' || kind === 'os' ? catalogKey(key) === catalogKey(value) : key.toLowerCase() === value.toLowerCase()));
    return sheetRow(label, `<select ${attributes}>${known ? '' : `<option value="${escapeHtml(value)}" selected>${value ? `Unavailable · ${escapeHtml(value)}` : 'Choose…'}</option>`}${optionList(choices, value)}</select>`, { hint, id });
  };
  if (Array.isArray(kind)) return select(kind);
  if (kind === 'app') return select(state.apps.map((app) => [app.guid, [app.name, app.version].filter(Boolean).join(' ')]));
  if (kind === 'os') return select(state.os.map((os) => [os.guid, os.name]));
  if (kind === 'os-list') return imageOffer(node, label, hint);
  if (kind === 'code') return `<div class="row wide">${`<label for="${id}">${escapeHtml(label)}</label>`}<div class="val"><textarea ${attributes} class="code" rows="14" spellcheck="false">${escapeHtml(value)}</textarea><span class="hint">${escapeHtml(hint)}</span></div></div>`;
  if (kind === 'profile') return select([['Nothing', 'Vendor driver pack only'], ...(state.ui?.selectionProfiles || []).filter((profile) => profile !== 'Nothing').map((profile) => [profile, profile])]);
  const secret = kind === 'value' ? isSecretKey(stepVariable(node, 'VariableName')?.value || '') : isSecretKey(name);
  return sheetRow(label, `<input type="${secret ? 'password' : 'text'}" ${attributes} class="mono" value="${escapeHtml(value)}" autocomplete="off" spellcheck="false">`, { hint, id });
}

function variableTable(variables, note, shown = []) {
  const hidden = new Set(shown.map((name) => name.toLowerCase()));
  const rows = variables.map((variable, index) => [variable, index]).filter(([variable]) => !hidden.has((variable.name || variable.property).toLowerCase()));
  const edit = stepsWritable();
  return `${rows.length ? `<table class="cells"><thead><tr><th>Variable</th><th class="value">Value</th>${edit ? '<th class="end"></th>' : ''}</tr></thead><tbody>${rows.map(([variable, index]) => {
    const name = variable.name || variable.property;
    return `<tr><td><input type="text" class="mono" data-var-name="${index}" value="${escapeHtml(name)}" aria-label="Name of the variable" spellcheck="false"></td>
      <td><input type="${isSecretKey(name) ? 'password' : 'text'}" class="mono" data-var-value="${index}" value="${escapeHtml(variable.value)}" placeholder="Empty" aria-label="Value of ${escapeHtml(name)}" autocomplete="off" spellcheck="false"></td>
      ${edit ? `<td class="end"><button type="button" class="icon-btn" data-var-remove="${index}" title="Remove variable" aria-label="Remove variable">${icon('x', 12)}</button></td>` : ''}</tr>`;
  }).join('')}</tbody></table>` : ''}
    <div class="cells-foot">${edit ? `<button type="button" class="btn" data-var-add>${icon('plus', 12)}<span>Add variable</span></button>` : ''}<span class="hint">${note}</span></div>`;
}

const drawPartitions = (node) => {
  const parts = partitionsOf(node);
  if (parts) $('#partitions').innerHTML = partitionTable(node, parts);
  else drawStepFields();
};

const variableCount = (variables) => `<span class="muted">${variables.length || ''}</span>`;

function drawStepFields() {
  const pane = $('#step-pane');
  if (!pane) return;
  const at = findStep(stepEdit.selected);
  const button = (action, name, label) => `<button type="button" class="icon-btn" data-step="${action}" title="${label}" aria-label="${label}">${icon(name, 13)}</button>`;
  const head = (title, tools = '') => `<header><h2 class="truncate">${escapeHtml(title)}</h2><span class="grow"></span>${stepsWritable() ? tools : ''}</header>`;
  if (!at) {
    const { tree } = stepEdit;
    pane.innerHTML = `${head('Sequence')}<div class="pane-body"><form id="step-form" class="sheet" data-edit="sequences:write">
        ${stepText('step-name', 'Name', tree.name, { source: 'tree' })}${stepText('step-description', 'Description', tree.description, { source: 'tree', placeholder: 'Optional' })}
        ${sheetHead('Variables of the whole sequence', variableCount(tree.variables))}${variableTable(tree.variables, 'Set before the first step runs.')}</form></div>`;
    return lockForms();
  }
  const { node } = at;
  const kind = node.group ? null : kindOf(node);
  const about = stepKinds[kind];
  const tools = `${button('up', 'up', 'Move up')}${button('down', 'down', 'Move down')}${button('copy', 'copy', 'Duplicate')}${button('delete', 'trash', 'Delete')}`;
  if (node.xml) {
    pane.innerHTML = `${head(stepTitle(node), tools)}<div class="pane-body pad"><form id="step-form" data-edit="sequences:write" class="xml">
      <p class="hint">Edited as XML. Save the sequence to use its fields again.</p>
      <textarea class="code" data-xml spellcheck="false" aria-label="XML of the step">${escapeHtml(node.xml)}</textarea>
      <div class="inline-actions"><button type="button" class="btn" data-step="xml-drop">Discard the XML edit</button></div></form></div>`;
    return lockForms();
  }
  const fields = about?.fields || [];
  const command = kind === 'command';
  const action = sheetRow(command ? 'Command line' : 'Action', `<textarea id="step-action" class="mono" data-field="action" rows="${command ? 3 : 1}" spellcheck="false">${escapeHtml(node.action)}</textarea>${command ? '' : '<span class="hint">Tells the engine and other tools what this step does.</span>'}`, { id: 'step-action' });
  const conditions = node.condition ? conditionLines(node.condition) : [];
  const parts = kind?.startsWith('disk-') ? partitionsOf(node) : null;
  const phases = Object.entries(phaseNames);
  if (!(node.runIn in phaseNames)) phases.push([node.runIn, node.runIn]);
  const shown = fields.map(([name]) => name);
  const variables = () => variableTable(node.variables, 'Set when the step starts, for this and all later steps.', shown);
  pane.innerHTML = `${head(node.group ? 'Group' : about.label, tools)}<div class="pane-body"><form id="step-form" class="sheet" data-edit="sequences:write">
      ${about?.hint ? `<p class="lead">${escapeHtml(about.hint)}</p>` : ''}
      ${stepText('step-name', 'Name', node.name)}${stepText('step-description', 'Description', node.description, { placeholder: 'Optional' })}
      ${fields.map((field, number) => kindField(node, field, number)).join('')}${command ? action : ''}
      ${stepSwitch('disable', 'Enabled', !node.disable, 'Off: the sequence passes over it.', true)}
      ${sheetRow('Runs in', switchField('step-runIn', 'Runs in', phases, node.runIn, 'data-field="runIn"'))}
      ${sheetRow('Conditions', `${conditions.length ? `<ul class="mono">${conditions.map((line) => `<li>${escapeHtml(line)}</li>`).join('')}</ul>` : '<span class="hint">None: it always runs.</span>'}${conditions.length > 1 ? '<span class="hint">All of them must be true.</span>' : ''}<span class="grow"></span>
        ${stepsWritable() ? '<button type="button" class="btn" data-step="conditions">Edit conditions</button>' : ''}`)}
      ${parts ? `${sheetHead('Partitions', `<span class="muted">${parts.length}, ${escapeHtml(partitionStyle(node))}</span>`)}<div id="partitions">${partitionTable(node, parts)}</div>` : ''}
      ${sheetHead('When it fails')}
      ${stepSwitch('continueOnError', 'Continue after an error', node.continueOnError)}
      ${node.group ? '' : `${stepText('step-successCodes', 'Success codes', node.successCodes, { mono: true, placeholder: '0 3010', hint: '3010 also asks for a restart.' })}
      ${stepNumber('retryCount', 'Repeat', node, 20, 'times', 'As the rules say', '0 to 20')}
      ${stepNumber('retryPauseSeconds', 'Pause before a repeat', node, 3600, 'seconds', '30', '0 to 3600')}
      ${stepNumber('timeLimitMinutes', 'Time limit', node, 10080, 'minutes', 'No limit', 'Ends the step with everything it started.')}
      ${stepSwitch('required', 'May be skipped', !node.required, 'By somebody at the failure screen.', true)}
      ${parts ? '' : sheetHead('Variables', variableCount(node.variables)) + variables()}
      ${sheetHead('Advanced')}
      ${parts ? `${sheetRow('Variables', `<span class="hint">${node.variables.length}, set by the table above</span><span class="grow"></span><button type="button" class="btn" data-step="variables" aria-expanded="${Boolean(stepEdit.allVariables)}">${stepEdit.allVariables ? 'Hide' : 'Show all'}</button>`)}${stepEdit.allVariables ? variables() : ''}` : ''}
      ${command ? '' : action}
      ${stepText('step-type', 'Type', node.type, { mono: true })}${stepText('step-startIn', 'Start in', node.startIn, { mono: true, placeholder: 'Not set' })}
      ${!stepsWritable() ? '' : sheetRow('XML', node.source ? '<button type="button" class="btn" data-step="xml">Edit this step as XML</button>' : '<span class="hint">Save the sequence to edit this step as XML.</span>')}`}
      ${node.other.length ? `${sheetHead('Kept as it is')}<p class="lead">This editor has no field for it.</p><pre class="code">${escapeHtml(node.other.join('\n'))}</pre>` : ''}
    </form></div>`;
  lockForms();
}

function setStepVariable(node, name, value) {
  const variable = stepVariable(node, name);
  if (variable) variable.value = value;
  else node.variables.push({ name, property: name, value });
}

function editStepField(input) {
  const at = findStep(stepEdit.selected);
  const target = at?.node || stepEdit.tree;
  const { field, tree, flag, variable, varName, varValue, part } = input.dataset;
  const id = `${stepEdit.selected}/${input.id || JSON.stringify(input.dataset)}`;
  if (part) editPartition(target, input);
  else if (field || tree) changeSteps(() => { target[field || tree] = input.value; }, id);
  // A switch says what is on; some of the marks in the sequence say what is off.
  else if (flag) changeSteps(() => { target[flag] = Boolean(input.value) !== ('not' in input.dataset); }, id);
  else if ('xml' in input.dataset) changeSteps(() => { target.xml = input.value; }, id);
  else if (varName) changeSteps(() => { Object.assign(target.variables[varName], { name: input.value, property: input.value }); }, id);
  else if (varValue) changeSteps(() => { target.variables[varValue].value = input.value; }, id);
  else if ('offer' in input.dataset) changeSteps(() => setImageOffer(target), id);
  else if (variable) {
    const app = variable === 'ApplicationGUID' && state.apps.find((entry) => entry.guid === input.value);
    const old = stepVariable(target, variable)?.value || '';
    const named = target.name === 'Install application' || target.name === `Install ${state.apps.find((entry) => catalogKey(entry.guid) === catalogKey(old))?.name}`;
    changeSteps(() => {
      setStepVariable(target, variable, input.value);
      if (app && named) target.name = `Install ${app.name}`;
    }, id);
    if (app && named) $('#step-name').value = target.name;
  }
}

function clickStepField(event) {
  const target = event.target.closest('[data-step], [data-var-remove], [data-var-add], [data-part-remove], [data-part-add]');
  if (!target) return;
  const at = findStep(stepEdit.selected);
  const owner = at?.node || stepEdit.tree;
  const { step, varRemove, partRemove } = target.dataset;
  if ('varAdd' in target.dataset) {
    changeSteps(() => owner.variables.push({ name: '', property: '', value: '' }));
    return $$('[data-var-name]').at(-1).focus();
  }
  if ('partAdd' in target.dataset) {
    let added = 0;
    changeSteps(() => { added = addPartition(owner); });
    return $(`#part-${added}-VolumeName`).select();
  }
  if (partRemove) return changeSteps(() => removePartition(owner, Number(partRemove)));
  if (varRemove) return changeSteps(() => owner.variables.splice(Number(varRemove), 1));
  if (step === 'up' || step === 'down') nudgeStep(at.node.key, step === 'up' ? -1 : 1);
  if (step === 'copy') duplicateStep(at.node.key);
  if (step === 'delete') deleteStep(at.node.key);
  if (step === 'xml') {
    // The XML came from the server: it does not have what the fields changed since.
    const before = JSON.parse(stepEdit.saved);
    let same = false;
    eachStep(before.nodes, ({ node }) => { if (node.key === at.node.key) same = JSON.stringify(node) === JSON.stringify(at.node); });
    if (!same) return toast('Save the sequence first: the XML does not have your other changes to this step yet.', 'error');
    changeSteps(() => { at.node.xml = at.node.source; });
  }
  if (step === 'xml-drop') changeSteps(() => { delete at.node.xml; });
  if (step === 'conditions') editStepConditions(at.node);
  if (step === 'variables') {
    stepEdit.allVariables = !stepEdit.allVariables;
    drawStepFields();
    $('[data-step="variables"]').focus({ preventScroll: true });
  }
}

function editStepConditions(node) {
  const kind = node.group ? 'group' : 'step';
  editConditions({
    value: `<sequence><${kind} name="${escapeHtml(node.name)}">${node.condition}</${kind}></sequence>`,
    note: 'Custom conditions may require XML editing afterwards.',
    apply: (doc) => {
      const condition = doc.querySelector('sequence > * > condition');
      changeSteps(() => { node.condition = condition ? new XMLSerializer().serializeToString(condition) : ''; });
    },
  });
}

// ----- mouse and keyboard --------------------------------------------------------------

function stepTreeKey(event) {
  const row = event.target.closest('[data-key]');
  if (!row || event.ctrlKey || event.metaKey) return;
  const key = Number(row.dataset.key);
  const rows = [0, ...visibleSteps().map((place) => place.node.key)];
  const at = rows.indexOf(key);
  const place = findStep(key);
  const group = place?.node.group;
  const open = group && !stepEdit.closed.has(key);
  const go = (next) => { if (next !== undefined) selectStep(next); };
  const move = event.altKey && place && stepsWritable();
  const moves = event.altKey ? (move ? {
    ArrowUp: () => nudgeStep(key, -1),
    ArrowDown: () => nudgeStep(key, 1),
    ArrowLeft: () => leaveGroup(key),
    ArrowRight: () => enterGroup(key),
  } : {}) : {
    ArrowUp: () => go(rows[at - 1]),
    ArrowDown: () => go(rows[at + 1]),
    Home: () => go(0),
    End: () => go(rows.at(-1)),
    ArrowRight: () => (group && !open ? toggleStep(key, true) : group && place.node.children.length ? go(rows[at + 1]) : null),
    ArrowLeft: () => (open ? toggleStep(key, false) : go(place?.parent?.key)),
    Enter: () => $('#step-name')?.focus(),
    ...(stepsWritable() && place ? { Delete: () => deleteStep(key) } : {}),
  };
  if (!moves[event.key]) return;
  event.preventDefault();
  moves[event.key]();
}

// Where a dragged row would land: before, after or into the row below the pointer.
function dropPlace(event, dragged) {
  const row = event.target.closest('#step-tree [data-key]');
  if (!row) return null;
  if (row.dataset.key === '0') return { row, side: 'after', list: stepEdit.tree.nodes, index: 0, parent: null };
  const at = findStep(Number(row.dataset.key));
  const moving = findStep(dragged);
  if (!at || !moving || holdsStep(moving.node, at.node.key)) return null;
  const box = row.getBoundingClientRect();
  const part = (event.clientY - box.top) / box.height;
  if (at.node.group && part > 0.25 && (part < 0.75 || !stepEdit.closed.has(at.node.key))) {
    // Below the head of an open group is its first place.
    const first = !stepEdit.closed.has(at.node.key);
    return { row, side: 'into', list: at.node.children, index: first ? 0 : at.node.children.length, parent: at.node };
  }
  const after = part > 0.5;
  return { row, side: after ? 'after' : 'before', list: at.list, index: at.index + (after ? 1 : 0), parent: at.parent };
}

function wireStepTree(tree) {
  let dragged = 0;
  const clear = () => $$('.drop-before, .drop-after, .drop-into', tree).forEach((row) => row.classList.remove('drop-before', 'drop-after', 'drop-into'));
  tree.onclick = (event) => {
    const key = Number(event.target.closest('[data-key]')?.dataset.key ?? NaN);
    if (Number.isNaN(key)) return;
    if (event.target.closest('[data-fold]')) toggleStep(key);
    else if (key !== stepEdit.selected) selectStep(key);
  };
  tree.ondblclick = (event) => {
    const at = findStep(Number(event.target.closest('[data-key]')?.dataset.key));
    if (at?.node.group && !event.target.closest('[data-fold]')) toggleStep(at.node.key);
  };
  tree.onkeydown = stepTreeKey;
  tree.ondragstart = (event) => {
    dragged = Number(event.target.closest('[data-key]')?.dataset.key);
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData('text/plain', stepTitle(findStep(dragged).node));
  };
  tree.ondragover = (event) => {
    clear();
    const place = dragged && dropPlace(event, dragged);
    if (!place) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'move';
    place.row.classList.add(`drop-${place.side}`);
  };
  tree.ondragleave = (event) => { if (!tree.contains(event.relatedTarget)) clear(); };
  tree.ondrop = (event) => {
    const place = dragged && dropPlace(event, dragged);
    clear();
    if (!place) return;
    event.preventDefault();
    const key = dragged;
    stepEdit.selected = key;
    moveStep(key, place.list, place.index, place.parent);
    drawStepTree(true);
    drawStepFields();
  };
  tree.ondragend = () => { dragged = 0; clear(); };
}

// ----- page ----------------------------------------------------------------------------

// Where the selected step is, as numbers, to find it again after a save gave every step a new key.
function stepPath() {
  const path = [];
  for (let at = findStep(stepEdit.selected); at; at = at.parent && findStep(at.parent.key)) path.unshift(at.index);
  return path;
}

// What an imported sequence has besides its steps. One of the guided builder has a page for that.
function stepMoreMenu(anchor) {
  const id = stepEdit.id;
  openMenu(anchor, [
    { label: 'Edit as XML', href: `#/task-sequences/${enc(id)}/xml` },
    { label: 'Duplicate', need: 'sequences:write', run: () => duplicateSequence(id, openSequence.name || id) },
    { label: 'Versions', need: 'audit:read', href: versionLink(`Control/${id}`) },
    ...(siteContent.sites.length ? [{ label: 'Available at', need: 'sites:write', run: () => { if (leaveRecord()) releaseForm({ sequences: [openSequence] }); } }] : []),
    '-',
    { label: 'Delete', danger: true, need: 'sequences:write delete', run: () => deleteSequence(id) },
  ]);
}

async function viewStepEditor(id) {
  const again = stepEdit?.id === id && !routeMoved ? { path: stepPath(), closed: stepEdit.closed.size } : null;
  const [data, apps, systems, ui] = await Promise.all([api(`/api/task-sequences/${enc(id)}/steps`), api('/api/applications'), api('/api/operating-systems'), api('/api/state'), loadSiteContent()]);
  state.apps = apps;
  state.os = systems;
  updateShell(ui);
  data.tree.nodes.forEach(adoptStep);
  stepEdit = { id: data.id, tree: data.tree, saved: JSON.stringify(data.tree), past: [], future: [], selected: 0, closed: new Set(), field: '', types: data.types, guided: data.guided };
  openSequence = data.summary;
  if (again) {
    let list = data.tree.nodes;
    for (const index of again.path) {
      if (!list[index]) break;
      stepEdit.selected = list[index].key;
      list = list[index].children;
    }
  }
  setPage(data.summary.name || data.tree.name || data.id, `Control/${data.id}/TS.xml`, `${tool('steps-save', 'check', 'Save steps', { main: true, need: 'sequences:write' })}
    ${tool('step-add', 'plus', 'Add step', { need: 'sequences:write' })}
    ${tool('step-add-group', 'layers', 'Add group', { need: 'sequences:write' })}
    ${tool('steps-undo', 'undo', 'Undo', { need: 'sequences:write' })}
    ${tool('steps-redo', 'redo', 'Redo', { need: 'sequences:write' })}
    ${data.guided ? tool('', 'list', 'Back to the sequence', { href: `#/task-sequences/${enc(data.id)}` }) : `${tool('steps-more', 'more', 'More')}${tool('', 'list', 'Back to list', { href: '#/task-sequences' })}`}`);
  setView(`<div class="step-editor">
    <section class="pane"><header><h2>Steps</h2><span class="grow"></span><span class="muted" id="step-count"></span></header>
      ${data.guided ? `<div class="banner info">${icon('list', 14)}<span>Made with the guided builder. If you change more here than the builder has fields for, only this editor and XML can edit the sequence afterwards.</span></div>` : ''}
      <div id="convert-banner">${convertBanner(data.old)}</div>${data.guided ? '' : lintHost(data.id)}
      <div class="pane-body"><div id="step-tree" role="tree" aria-label="Steps" aria-describedby="step-keys"></div>
        <p id="step-keys" class="pad hint" ${stepsWritable() ? '' : 'hidden'}>Drag a step to move it, or press Alt and an arrow key. Delete removes it.</p></div></section>
    <section class="pane" id="step-pane"></section><span id="step-status" class="sr" role="status"></span></div>`);
  if (!data.guided) showLint();
  wireStepTree($('#step-tree'));
  const pane = $('#step-pane');
  pane.oninput = (event) => editStepField(event.target);
  pane.onclick = clickStepField;
  pane.onsubmit = (event) => event.preventDefault();
  // A kind or a name decides which fields and which mask apply.
  pane.onchange = (event) => {
    // The own image leaves the list of the others.
    if (event.target.matches('select[data-variable="OSGUID"]') && $('#image-offer')) setImageOffer(findStep(stepEdit.selected).node);
    // One of all the variables below the table of the partitions.
    if (event.target.matches('[data-var-value]') && $('#partitions')) drawPartitions(findStep(stepEdit.selected).node);
    if (event.target.matches('select[data-variable], [data-var-name], [data-variable="VariableName"], [data-field="type"]')) setTimeout(() => { if (!pane.contains(document.activeElement)) drawStepFields(); }); };
  drawStepTree();
  drawStepFields();
}

function stepProblem() {
  let problem = null;
  eachStep(stepEdit.tree.nodes, ({ node }) => {
    if (problem) return;
    if (node.kind === 'application' && !stepVariable(node, 'ApplicationGUID')?.value) problem = [node, 'choose an application'];
    if (node.kind === 'install-os' && !stepVariable(node, 'OSGUID')?.value) problem = [node, 'choose an operating system'];
    if (node.kind === 'script' && !stepVariable(node, 'ScriptText')?.value.trim()) problem = [node, 'enter the script'];
    if (node.kind === 'command' && !node.action.trim()) problem = [node, 'enter a command line'];
    if (!node.xml && !node.name.trim()) problem = [node, 'enter a name'];
    if (!node.xml && node.variables.some((v) => !v.name.trim() && !v.property.trim())) problem = [node, 'enter a name for every variable, or remove it'];
  });
  return problem;
}

async function saveSteps(button) {
  const problem = stepProblem();
  if (problem) {
    eachStep(stepEdit.tree.nodes, ({ node }) => { if (holdsStep(node, problem[0].key) && node !== problem[0]) stepEdit.closed.delete(node.key); });
    selectStep(problem[0].key);
    return toast(`${stepTitle(problem[0])}: ${problem[1]}`, 'error');
  }
  const plain = ({ key, kind, source, other, children, ...node }) => ({ ...node, children: children.map(plain) });
  const { tree, id } = stepEdit;
  const sent = JSON.stringify(tree);
  // The answer has new numbers for every step, so an edit made now could not be saved after it: the
  // editor takes none until it is back.
  const parts = [$('.step-editor'), $('#page-actions')];
  const focused = document.activeElement?.id;
  parts.forEach((part) => { part.inert = true; });
  await withBusy(button, async () => {
    try {
      await api(`/api/task-sequences/${enc(id)}/steps`, { method: 'PUT', body: { ...tree, nodes: tree.nodes.map(plain) } });
      stepEdit.saved = sent;
      toast('Task sequence saved');
      await render();
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      parts.forEach((part) => { part.inert = false; });
      if (focused) document.getElementById(focused)?.focus({ preventScroll: true });
    }
  });
  if ($('#step-tree')) drawStepBar();
}

document.addEventListener('keydown', (event) => {
  if (!stepEdit || !$('#step-tree') || !modalRoot.hidden || $('.step-editor').inert || event.altKey || !(event.ctrlKey || event.metaKey)) return;
  const key = event.key.toLowerCase();
  if (key === 's') {
    event.preventDefault();
    if (stepsDirty() && stepsWritable()) saveSteps($('[data-action="steps-save"]'));
  } else if (!event.target.closest('input, textarea') && (key === 'z' || key === 'y')) {
    event.preventDefault();
    if (key === 'y' || event.shiftKey) travelSteps(stepEdit.future, stepEdit.past);
    else travelSteps(stepEdit.past, stepEdit.future);
  }
});
