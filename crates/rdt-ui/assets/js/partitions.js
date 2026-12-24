'use strict';

// The partitions of a disk step as a table. The step keeps them in variables, OSDPartitions<number><name>; the
// table offers what the engine takes (Get-RdtDiskpartPlan) and leaves alone what it does not know.
// Classic scripts loaded in order by index.html: they share one global scope.

const partitionTypes = [['EFI', 'EFI'], ['MSR', 'MSR'], ['Primary', 'Primary'], ['Recovery', 'Recovery'], ['Hidden', 'Hidden'], ['Extended', 'Extended'], ['Logical', 'Logical']];
const fileSystems = [['NTFS', 'NTFS'], ['FAT32', 'FAT32'], ['FAT', 'FAT'], ['exFAT', 'exFAT'], ['ReFS', 'ReFS'], ['NONE', 'Not formatted']];
const sizeUnits = [['MB', 'MB'], ['GB', 'GB'], ['TB', 'TB'], ['%', '%']];
const windowsDrives = ['osdisk', 'destinationosdriveletter', 'destinationdrive'];

const partitionValue = (node, index, part) => stepVariable(node, `OSDPartitions${index}${part}`)?.value ?? '';

// Null when the step has no plain number of partitions: then only its variables can be edited.
function partitionsOf(node) {
  const count = stepVariable(node, 'OSDPartitions')?.value.trim() ?? '';
  if (!/^[1-9]\d?$/.test(count)) return null;
  // What is missing is what the engine takes for it.
  return Array.from({ length: Number(count) }, (_, index) => {
    const type = partitionValue(node, index, 'Type') || 'Primary';
    const unit = partitionValue(node, index, 'SizeUnits') || '%';
    return {
      name: partitionValue(node, index, 'VolumeName'),
      type,
      system: partitionValue(node, index, 'FileSystem') || (type.toUpperCase() === 'EFI' ? 'FAT32' : 'NTFS'),
      size: partitionValue(node, index, 'Size') || '100',
      unit: /^percent$/i.test(unit) ? '%' : unit,
      boot: /^true$/i.test(partitionValue(node, index, 'Bootable')),
      quick: !/^false$/i.test(partitionValue(node, index, 'QuickFormat')),
      drive: partitionValue(node, index, 'VolumeLetterVariable'),
      // They hold no files: the engine reads neither a name nor a file system for them.
      bare: ['MSR', 'EXTENDED'].includes(type.toUpperCase()),
    };
  });
}

const partitionStyle = (node) => (stepVariable(node, 'OSDPartitionStyle')?.value || 'GPT').toUpperCase();

function setPartition(node, index, part, value) {
  const variable = stepVariable(node, `OSDPartitions${index}${part}`);
  if (variable) variable.value = value;
  else node.variables.push({ name: `OSDPartitions${index}${part}`, property: `Partitions${index}${part}`, value });
}

// Give every partition from `first` on a number that is `step` higher.
function renumberPartitions(node, first, step) {
  for (const variable of node.variables) {
    for (const key of ['name', 'property']) {
      variable[key] = variable[key].replace(/^((?:OSD)?Partitions)(\d+)(?=\D)/i, (all, start, number) => (Number(number) >= first ? start + (Number(number) + step) : all));
    }
  }
}

const countPartitions = (node, step) => { const count = stepVariable(node, 'OSDPartitions'); count.value = String(Number(count.value) + step); };

function removePartition(node, index) {
  const own = new RegExp(`^OSDPartitions${index}\\D`, 'i');
  node.variables = node.variables.filter((variable) => !own.test(variable.name || variable.property));
  renumberPartitions(node, index + 1, -1);
  countPartitions(node, -1);
}

// Behind a partition that takes the rest of the disk nothing fits, so the new one goes before it.
function addPartition(node) {
  const parts = partitionsOf(node);
  const at = takesRest(parts.at(-1)) ? parts.length - 1 : parts.length;
  renumberPartitions(node, at, 1);
  countPartitions(node, 1);
  const values = { VolumeName: 'Data', Type: 'Primary', FileSystem: 'NTFS', Size: '50', SizeUnits: '%', Bootable: 'False', QuickFormat: 'True', VolumeLetterVariable: '' };
  for (const [part, value] of Object.entries(values)) setPartition(node, at, part, value);
  return at;
}

const takesRest = (part) => part.unit === '%' && Number(part.size) >= 100;

// What the engine or diskpart would refuse.
function partitionProblems(parts, style) {
  const problems = [];
  parts.forEach(({ size, unit }, index) => {
    if (size.includes('%')) return; // A variable: only the deployment knows it.
    if (!(Number(size) > 0) || (unit === '%' && Number(size) > 100)) problems.push(`Partition ${index + 1} needs a size above 0, and at most 100 %.`);
  });
  const outer = parts.map((part, index) => ({ ...part, number: index + 1 })).filter((part) => part.type.toUpperCase() !== 'LOGICAL');
  const rest = outer.findIndex(takesRest);
  if (rest >= 0 && rest < outer.length - 1) problems.push(`Partition ${outer[rest + 1].number} does not fit: partition ${outer[rest].number} takes the rest of the disk.`);
  if (style === 'MBR' && outer.length > 4) problems.push('An MBR disk holds four partitions. For more, make one of them an extended partition.');
  if (style !== 'MBR' && parts.some((part) => /^(extended|logical)$/i.test(part.type))) problems.push('Extended and logical partitions need an MBR disk.');
  return problems;
}

const partitionBar = (parts) => `<div class="disk" aria-hidden="true" translate="no">${parts.map((part) => `<div class="${windowsDrives.includes(part.drive.toLowerCase()) ? 'main' : ''}"><b>${escapeHtml(part.name && !part.bare ? part.name : part.type)}</b><small>${escapeHtml(part.size)} ${escapeHtml(part.unit)}${part.bare ? '' : ` · ${escapeHtml(part.system)}`}</small></div>`).join('')}</div>`;
const partitionNotes = (node, parts) => partitionProblems(parts, partitionStyle(node)).map((text) => banner('warn', text)).join('');

function partitionTable(node, parts) {
  const mbr = partitionStyle(node) === 'MBR';
  const edit = stepsWritable();
  const field = (index, part, label) => `id="part-${index}-${part}" data-part="${index}" data-part-name="${part}" aria-label="${label}"`;
  const choose = (index, part, label, choices, value) => {
    const known = choices.some(([key]) => key.toLowerCase() === value.toLowerCase());
    return `<select ${field(index, part, label)}>${known ? '' : `<option value="${escapeHtml(value)}" selected>${escapeHtml(value)}</option>`}${optionList(choices, value)}</select>`;
  };
  const text = (index, part, label, value, placeholder = '', mono = true) => `<input type="text" ${field(index, part, label)} class="${mono ? 'mono' : ''}" value="${escapeHtml(value)}" placeholder="${placeholder}" autocomplete="off" spellcheck="false">`;
  const tick = (index, part, label, on) => `<input type="checkbox" ${field(index, part, label)} ${on ? 'checked' : ''}>`;
  // Extended and logical ones exist on MBR disks only.
  const types = partitionTypes.filter(([key]) => mbr || !['Extended', 'Logical'].includes(key));
  const none = '<td class="none">–</td>';
  return `<div id="partition-bar">${partitionBar(parts)}</div><div id="partition-notes">${partitionNotes(node, parts)}</div>
    <div class="cells-scroll"><table class="cells partitions"><thead><tr><th class="n"></th><th>Name</th><th class="type">Type</th><th class="system">File system</th><th class="size">Size</th><th class="unit-cell">Unit</th>
      ${mbr ? '<th class="mark" title="The PC starts from it">Active</th>' : ''}<th class="mark" title="Quick format">Quick</th><th class="drive">Drive variable</th>${edit ? '<th class="end"></th>' : ''}</tr></thead>
    <tbody>${parts.map((part, index) => `<tr><td class="n">${index + 1}</td>
      ${part.bare ? none : `<td>${text(index, 'VolumeName', 'Name', part.name, 'No name', false)}</td>`}
      <td>${choose(index, 'Type', 'Type', types, part.type)}</td>
      ${part.bare ? none : `<td>${choose(index, 'FileSystem', 'File system', fileSystems, part.system)}</td>`}
      <td>${text(index, 'Size', 'Size', part.size)}</td><td>${choose(index, 'SizeUnits', 'Unit', sizeUnits, part.unit)}</td>
      ${mbr ? `<td class="mark">${tick(index, 'Bootable', 'Active', part.boot)}</td>` : ''}
      ${part.bare ? none : `<td class="mark">${tick(index, 'QuickFormat', 'Quick format', part.quick)}</td>`}
      ${part.bare ? none : `<td>${text(index, 'VolumeLetterVariable', 'Drive variable', part.drive, 'None')}</td>`}
      ${edit ? `<td class="end">${parts.length > 1 ? `<button type="button" class="icon-btn" data-part-remove="${index}" title="Remove partition" aria-label="Remove partition">${icon('x', 12)}</button>` : ''}</td>` : ''}</tr>`).join('')}</tbody></table></div>
    <div class="cells-foot">${edit ? `<button type="button" class="btn" data-part-add>${icon('plus', 12)}<span>Add partition</span></button>` : ''}<span class="hint">% is a share of the space that is still free. Windows goes to the partition with the drive variable OSDisk.</span></div>`;
}

function editPartition(node, input) {
  const { part, partName } = input.dataset;
  const value = input.type === 'checkbox' ? (input.checked ? 'True' : 'False') : input.value;
  const change = () => setPartition(node, Number(part), partName, value);
  // The type decides which cells the row has.
  if (partName === 'Type') {
    changeSteps(change);
    return document.getElementById(input.id)?.focus({ preventScroll: true });
  }
  changeSteps(change, `${stepEdit.selected}/${input.id}`);
  const parts = partitionsOf(node);
  $('#partition-bar').innerHTML = partitionBar(parts);
  $('#partition-notes').innerHTML = partitionNotes(node, parts);
  // The same value may stand in the list of all variables below.
  for (const shown of $$('#step-form [data-var-value]')) shown.value = node.variables[shown.dataset.varValue]?.value ?? '';
}
