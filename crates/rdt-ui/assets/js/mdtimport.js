'use strict';

// Import from MDT: look at an existing deployment share, choose, copy.
// Classic scripts loaded in order by index.html: they share one global scope.

const mdtKinds = {
  applications: 'Applications', systems: 'Operating systems', drivers: 'Drivers', packages: 'Updates & packages', sequences: 'Task sequences',
  profiles: 'Selection profiles', rules: 'Rules', scripts: 'Scripts', other: 'Left behind',
};
const mdtStates = {
  'as-is': ['As it is', 'ok'], converted: ['Converted', 'info'], attention: ['Needs attention', 'warn'], 'no-equivalent': ['No equivalent', 'error'],
};
// The path survives a change of page, so that the import uses the one that was looked at.
let mdtSource = { source: '', address: '' };

async function viewMdtImport() {
  setPage('Import from MDT', 'Copies from an existing deployment share. The old share is only read.');
  setView('<div id="mdt-import"></div><div id="mdt-form"></div><div id="mdt-analysis"></div>');
  const done = $('#mdt-import');
  const analysis = $('#mdt-analysis');
  followJob('mdt-import', done, (job) => {
    done.innerHTML = job.state === 'done' ? mdtDone(job.result) : job.state === 'none' ? '' : jobProblem(job, '', '', '');
    drawMdtForm();
    followJob('mdt-analysis', analysis, (look) => {
      if (look.state === 'done') {
        if (!mdtSource.source) {
          mdtSource.source = look.result.source;
          drawMdtForm();
        }
        analysis.innerHTML = mdtHtml(look.result);
        wireMdt(analysis);
      } else {
        analysis.innerHTML = look.state === 'none' ? '' : jobProblem(look, '', '', '');
      }
    });
  });
}

function drawMdtForm() {
  const host = $('#mdt-form');
  if (!host) return;
  host.innerHTML = `<form id="mdt-look" class="pad" data-edit="jobs:write settings:write sequences:write apps:write drivers:write images:write"><div class="form-grid">
      <div class="field"><label for="mdt-source">MDT share</label><input type="text" id="mdt-source" class="mono" required value="${escapeHtml(mdtSource.source)}" placeholder="\\\\old01\\DeploymentShare$">
        <span class="hint">A folder on this server or an address. The account of the RDT server must be able to read it.</span></div>
      <div class="field"><label for="mdt-address">Address of this share for the PCs</label><input type="text" id="mdt-address" class="mono" value="${escapeHtml(mdtSource.address)}" placeholder="From Bootstrap.ini">
        <span class="hint">Takes the place of the old address in command lines and rules.</span></div></div>
    <button type="submit" class="btn" data-need="jobs:write settings:write sequences:write apps:write drivers:write images:write">Look at it</button></form>`;
  $('#mdt-look').onsubmit = (event) => {
    event.preventDefault();
    mdtSource = { source: $('#mdt-source').value.trim(), address: $('#mdt-address').value.trim() };
    startJob('mdt-analysis', mdtSource);
  };
  lockForms();
}

function mdtHtml({ source, entries, rules }) {
  const row = (entry) => `<tr>
    <td class="tick">${entry.id ? `<input type="checkbox" name="mdt" value="${escapeHtml(entry.id)}" data-bytes="${entry.bytes}" aria-label="Select ${escapeHtml(entry.name)}" ${entry.present ? '' : 'checked'}>` : ''}</td>
    <td class="wrap">${escapeHtml(entry.name)}${entry.present ? ` ${badge('There already')}` : ''}</td>
    <td>${badge(...mdtStates[entry.state])}</td>${sizeCell(entry.bytes)}
    <td class="wrap">${entry.notes.map(escapeHtml).join('<br>')}</td></tr>`;
  const groups = Object.entries(mdtKinds).map(([kind, label]) => {
    const list = entries.filter((entry) => entry.kind === kind);
    if (!list.length) return '';
    const all = kind === 'other' ? '' : `<label class="check"><input type="checkbox" data-mdt-all="${kind}"><span>All</span></label>`;
    return `<div data-mdt-kind="${kind}">${pane(`${label} (${list.length})`, all, toolTable(['', 'Name', 'State', 'Size', 'Notes'], list.map(row), ''))}</div>`;
  }).join('');
  const changes = Object.entries(rules).filter(([, lines]) => lines.length).map(([file, lines]) => pane(`${file}: lines that change`, '', toolTable(['Line', 'Section', 'Name', 'Result', 'Why'],
    lines.map((line) => `<tr><td class="num">${line.line}</td><td>${escapeHtml(line.section)}</td><td>${escapeHtml(line.key)}</td><td>${line.action === 'off' ? 'Becomes a comment' : 'Changed'}</td><td class="wrap">${escapeHtml(line.why)}</td></tr>`), ''))).join('');
  return `<div class="pad inline-actions"><button type="button" class="btn btn-primary" data-need="jobs:write settings:write sequences:write apps:write drivers:write images:write" data-action="mdt-import">Import selected</button>
      <label class="check"><input type="checkbox" id="mdt-replace"><span>Replace what this share has already</span></label>
      <span id="mdt-sum" class="muted" role="status"></span><span class="grow"></span><span class="mono muted">${escapeHtml(source)}</span></div>${groups}${changes}`;
}

function wireMdt(root) {
  const update = () => {
    const picked = $$('input[name="mdt"]:checked', root);
    $('#mdt-sum').textContent = `${picked.length} selected, ${formatBytes(picked.reduce((sum, input) => sum + Number(input.dataset.bytes), 0))}`;
    for (const all of $$('[data-mdt-all]', root)) {
      const boxes = $$(`[data-mdt-kind="${all.dataset.mdtAll}"] input[name="mdt"]`, root);
      const on = boxes.filter((box) => box.checked).length;
      all.checked = on > 0 && on === boxes.length;
      all.indeterminate = on > 0 && on < boxes.length;
    }
  };
  root.onchange = (event) => {
    const kind = event.target.dataset.mdtAll;
    if (kind) $$(`[data-mdt-kind="${kind}"] input[name="mdt"]`, root).forEach((box) => { box.checked = event.target.checked; });
    update();
  };
  update();
}

function mdtImportSelected() {
  const items = $$('input[name="mdt"]:checked', view).map((input) => input.value);
  if (!items.length) return toast('Select what to import first', 'error');
  const replace = $('#mdt-replace').checked;
  const start = () => startJob('mdt-import', { ...mdtSource, items, replace });
  if (!replace) return start();
  confirmRemove({
    title: 'Import and replace',
    body: `<p>Entries, scripts and rules this share has already are replaced by the selected ones of the MDT share. The old ones are gone.</p>`,
    also: 'I have a backup of this share',
    run: start,
  });
}

function mdtDone(result) {
  const done = Object.entries(result.done).map(([kind, names]) => [mdtKinds[kind] || kind, escapeHtml(names.join(', '))]);
  return pane('Last import', '<a class="btn" href="#/check">Check the share</a>', `<div class="pad">${banner('ok', `${plural(result.copiedFiles, 'file')} copied, ${formatBytes(result.copiedBytes)}. ${formatCount(result.reusedFiles)} were there already.`)}</div>
    ${done.length ? facts(done) : ''}
    ${result.added.length ? `<p class="pad wrap">Also imported: ${escapeHtml(result.added.join(', '))}.</p>` : ''}
    ${result.skipped.map((text) => `<p class="pad wrap">${badge('Left out', 'warn')} ${escapeHtml(text)}</p>`).join('')}
    <p class="hint pad">Report: ${escapeHtml(result.report)}</p>`);
}
