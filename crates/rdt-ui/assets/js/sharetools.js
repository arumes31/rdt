'use strict';

// Pages that look after the share: check, storage and cleanup, backups. Also the notes about a risky
// order of steps on the page of a task sequence.
// Classic scripts loaded in order by index.html: they share one global scope.

const shareToolRoutes = {
  check: () => viewCheck(),
  storage: () => viewStorage(),
  backups: () => viewBackups(),
  'mdt-import': () => viewMdtImport(),
};
const shareToolTitles = { check: 'Share check', storage: 'Storage & cleanup', backups: 'Backups', 'mdt-import': 'Import from MDT' };
const shareToolActions = {
  'check-run': () => checkForm(),
  'storage-run': () => startJob('storage', { duplicates: $('#storage-duplicates')?.checked || false }),
  'storage-archive': () => archiveSelected(),
  'archive-restore': (element) => restoreArchive(element.dataset.id, element),
  'archive-purge': () => purgeForm(),
  'backup-run': () => backupForm(),
  'job-cancel': (element) => reported(api(`/api/tools/jobs/${element.dataset.kind}`, { method: 'DELETE' })),
  'lint-ignore': (element) => changeLint(element, (ids) => [...ids, element.dataset.rule]),
  'lint-check': (element) => changeLint(element, (ids) => ids.filter((id) => id !== element.dataset.rule)),
  'mdt-import': () => mdtImportSelected(),
};

// ----- jobs on the server --------------------------------------------------

async function startJob(kind, body = {}) {
  try {
    await api(`/api/tools/jobs/${kind}`, { method: 'POST', body });
    closeModal();
    await render();
    return true;
  } catch (error) {
    toast(error.message, 'error');
    return false;
  }
}

function jobProgress(kind, { progress }) {
  const percent = progress.total ? Math.min(100, Math.floor((progress.done / progress.total) * 100)) : null;
  const far = percent !== null ? `${percent}%` : progress.done ? plural(progress.done, 'folder') : '';
  return `<div class="pad" role="status"><p><b>${escapeHtml(progress.step || 'Starting')}</b> ${far}</p>
    ${percent === null ? '' : `<p class="progress mt"><span class="meter info"><span style="width:${percent}%"></span></span></p>`}
    <p class="hint">The server goes on when you leave this page.</p>
    <p class="mt"><button type="button" class="btn" data-action="job-cancel" data-kind="${kind}">Cancel</button></p></div>`;
}

// Show the state of a job in `host` and ask again while it runs. `show` gets the job once it has ended.
async function followJob(kind, host, show) {
  try {
    for (;;) {
      const job = await api(`/api/tools/jobs/${kind}`).catch((error) => {
        if (error.name === 'AbortError' || error.status < 500) throw error;
        return null; // The connection broke or the server is busy. The job goes on.
      });
      if (!host.isConnected) return;
      if (!job) {
        host.innerHTML = `<div class="pad">${banner('warn', 'No answer from the server')}</div>`;
        await pause(5000);
        continue;
      }
      if (job.state !== 'running') return void show(job);
      host.innerHTML = jobProgress(kind, job);
      await pause(1000);
    }
  } catch (error) {
    if (error.name !== 'AbortError' && host.isConnected) host.innerHTML = `<div class="pad">${banner('error', error.message)}</div>`;
  }
}

// What stands where the result would be. Empty when there is a result.
function jobProblem(job, title, text, action) {
  if (job.state === 'none') return emptyState(title, text, action);
  if (job.state === 'failed') return `<div class="pad">${banner('error', job.error)}${action}</div>`;
  if (job.state === 'cancelled') return `<div class="pad">${banner('warn', 'Cancelled.')}${action}</div>`;
  return '';
}

const jobButton = (action, label) => `<button type="button" class="btn btn-primary" data-action="${action}">${escapeHtml(label)}</button>`;

// ----- share check ---------------------------------------------------------

const severityBadge = { error: ['Error', 'error'], warn: ['Warning', 'warn'], info: ['Note', 'info'] };
const checkColumns = [
  { key: 'severity', label: 'Severity', width: 90, value: (f) => severityBadge[f.severity][0], html: (f) => badge(...severityBadge[f.severity]) },
  { key: 'place', label: 'Where', width: 300, value: (f) => f.place, html: (f) => `<span class="truncate" title="${escapeHtml(f.place)}">${escapeHtml(f.place)}</span>` },
  { key: 'message', label: 'Problem', width: 520, value: (f) => f.message, html: (f) => `<span class="truncate" title="${escapeHtml(f.message)}">${escapeHtml(f.message)}</span>` },
  { key: 'id', label: 'Kind', width: 150, value: (f) => f.id, html: (f) => `<span class="mono">${escapeHtml(f.id)}</span>` },
];

async function viewCheck() {
  setPage('Share check', '', tool('check-run', 'play', 'Check now', { main: true }) + tool('grid-export', 'download', 'Export grid'));
  setView('<div id="check-result" class="fill"></div>');
  const host = $('#check-result');
  followJob('doctor', host, (job) => {
    host.innerHTML = jobProblem(job, 'Not checked yet', 'The check reads rules, task sequences, scripts and permissions, and looks for missing files. It changes nothing.', jobButton('check-run', 'Check now'));
    if (job.state !== 'done') return;
    const { findings, files, account } = job.result;
    $('#page-sub').textContent = `${formatDate(job.finished)}, ${formatCount(files)} files${account ? `, permissions of ${account}` : ''}`;
    const grid = createGrid(host, {
      id: 'check',
      label: 'Findings',
      rows: findings,
      key: (f) => `${f.id}|${f.place}|${f.message}`,
      cols: checkColumns,
      bar: $('#page-filters'),
      chips: [
        { id: 'errors', label: 'Errors', group: 'severity', test: (f) => f.severity === 'error' },
        { id: 'warnings', label: 'Warnings', group: 'severity', test: (f) => f.severity === 'warn' },
      ],
      record: {
        title: (f) => f.place,
        html: (f) => `<div class="pad"><p class="wrap">${escapeHtml(f.message)}</p>
          ${f.fix.startsWith('icacls ') ? `<p class="mt">Run this on the server as an administrator:</p><pre class="code mt">${escapeHtml(f.fix)}</pre>` : `<p class="wrap mt">${escapeHtml(f.fix)}</p>`}</div>`,
      },
      empty: { title: 'Nothing found', text: 'Rules, task sequences, content and scripts fit together.' },
    });
    exportGrid = () => grid.export('rdt-share-check.csv');
  });
}

function checkForm() {
  openModal('Check the share', `<form id="check-form">
    <p>Reads the whole share. With several hundred thousand files it takes some minutes.</p>
    <div class="field"><label for="check-account">Account of the PCs</label><input type="text" id="check-account" autocomplete="off" placeholder="The one in Bootstrap.ini">
      <span class="hint">Its permissions are checked on a Windows server, for example EXAMPLE\\svc-deploy.</span></div>
    <label class="check"><input type="checkbox" id="check-skip"><span>Leave the permissions out<small>Faster</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Check now</button></div></form>`);
  $('#check-form').onsubmit = (event) => {
    event.preventDefault();
    startJob('doctor', { account: $('#check-account').value.trim(), skipRights: $('#check-skip').checked });
  };
}

// ----- storage and cleanup -------------------------------------------------

const sizeCell = (bytes) => `<td class="num">${formatBytes(bytes)}</td>`;
const toolTable = (head, rows, none) => table(head.map((label) => [label, label === 'Size' || label === 'Files']), rows, none);
const folderRows = (folders) => folders.map((f) => `<tr><td class="wrap">${escapeHtml(f.path)}</td>${sizeCell(f.bytes)}<td class="num">${formatCount(f.files)}</td></tr>`);

async function viewStorage() {
  setPage('Storage & cleanup', '', tool('storage-run', 'refresh', 'Look now', { main: true }));
  setView('<div id="cleanup-result"></div><div id="storage-result"></div><div id="archive-list"></div>');
  const host = $('#storage-result');
  followJob('storage', host, (job) => {
    const duplicates = '<label class="check"><input type="checkbox" id="storage-duplicates"><span>Also look for the same file more than once<small>Reads every large file, which can take long</small></span></label>';
    host.innerHTML = jobProblem(job, 'Not looked at yet', 'Shows what takes the space of the share and what nothing uses. It changes nothing.', `${duplicates}${jobButton('storage-run', 'Look now')}`);
    if (job.state === 'done') host.innerHTML = `<div class="pad">${duplicates}</div>${storageHtml(job.result)}`;
    if (job.state === 'done') $('#page-sub').textContent = `As of ${formatDate(job.finished)}`;
  });
  const moved = $('#cleanup-result');
  followJob('cleanup', moved, (job) => {
    moved.innerHTML = job.state === 'done' ? outcomeHtml(job.result) : jobProblem(job, '', '', '');
    if (job.state === 'none') moved.innerHTML = '';
  });
  await showArchives();
}

function outcomeHtml({ archive, moved, problems }) {
  const count = moved.length ? banner('ok', `${plural(moved.length, 'item')} moved to the archive ${archive}. Look again to see the new sizes.`) : '';
  return `<div class="pad">${count}${problems.map((text) => banner('warn', text)).join('')}</div>`;
}

function storageHtml({ report, plan }) {
  const unused = plan.take.reduce((sum, item) => sum + item.bytes, 0);
  const item = (u) => `<tr><td class="tick"><input type="checkbox" name="unused" value="${escapeHtml(u.path)}" aria-label="Select ${escapeHtml(u.path)}"></td><td class="wrap">${escapeHtml(u.path)}</td>${sizeCell(u.bytes)}<td class="wrap">${escapeHtml(u.why)}</td></tr>`;
  const kept = (u) => `<tr><td></td><td class="wrap">${escapeHtml(u.path)}</td>${sizeCell(u.bytes)}<td class="wrap">${badge('Stays for now', 'warn')} ${escapeHtml(u.why)}</td></tr>`;
  return `<dl class="kpis"><div><dt>In the share</dt><dd>${formatBytes(report.bytes)}</dd></div><div><dt>Files</dt><dd>${formatCount(report.files)}</dd></div><div><dt>Unused</dt><dd>${formatBytes(unused)}</dd></div></dl>
    ${pane('Unused content', '<button type="button" class="btn" data-need="jobs:write delete" data-action="storage-archive">Move selected to the archive</button>',
    `${toolTable(['', 'Folder', 'Size', 'Why'], [...plan.take.map(item), ...plan.kept.map(kept)], 'Everything is in use, or may be.')}
      ${plan.notes.map((note) => `<p class="hint pad wrap">${escapeHtml(note)}</p>`).join('')}`)}
    ${report.idle.length ? pane('In the catalog, but used by nothing', '', toolTable(['Name', 'Folder', 'Size', 'Why'], report.idle.map((i) => `<tr><td>${escapeHtml(i.name)}</td><td class="wrap">${escapeHtml(i.path)}</td>${sizeCell(i.bytes)}<td class="wrap">${escapeHtml(i.why)}</td></tr>`), '')) : ''}
    ${pane('By folder', '', toolTable(['Folder', 'Size', 'Files'], folderRows(report.tops), 'The share is empty.'))}
    ${pane('Largest content', '', toolTable(['Folder', 'Size', 'Files'], folderRows(report.largest), 'No content yet.'))}
    ${pane('Largest files', '', toolTable(['File', 'Size'], report.largestFiles.map((f) => `<tr><td class="wrap">${escapeHtml(f.path)}</td>${sizeCell(f.bytes)}</tr>`), 'No files yet.'))}
    ${report.duplicates ? pane('Same content more than once', '', toolTable(['Files', 'Size'], report.duplicates.map((d) => `<tr><td class="wrap">${d.paths.map(escapeHtml).join('<br>')}</td>${sizeCell(d.bytes)}</tr>`), 'No large file is there twice.')) : ''}`;
}

function archiveSelected() {
  const items = $$('input[name="unused"]:checked', view).map((input) => input.value);
  if (!items.length) return toast('Select what to move first', 'error');
  confirmRemove({
    title: 'Move to the archive',
    body: `<p>${plural(items.length, 'item')} ${items.length === 1 ? 'leaves' : 'leave'} the share and ${items.length === 1 ? 'goes' : 'go'} to the archive on the same drive. You can put ${items.length === 1 ? 'it' : 'them'} back from this page.</p>
      <p>The space is free once the archive is emptied.</p>`,
    run: () => startJob('cleanup', { items }),
  });
}

async function showArchives() {
  const archives = await api('/api/tools/archives');
  const host = $('#archive-list');
  if (!host) return;
  const rows = archives.map((a) => `<tr><td>${escapeHtml(formatDate(a.created))}</td><td class="wrap">${a.items.map((i) => escapeHtml(i.path)).join('<br>')}</td>${sizeCell(a.items.reduce((sum, i) => sum + i.bytes, 0))}
    <td class="right"><button type="button" class="btn" data-need="jobs:write settings:write sequences:write apps:write drivers:write images:write" data-action="archive-restore" data-id="${escapeHtml(a.id)}">Put back</button></td></tr>`);
  host.innerHTML = pane('Archive', archives.length ? '<button type="button" class="btn" data-need="jobs:write delete" data-action="archive-purge">Delete old content</button>' : '',
    toolTable(['Moved', 'Content', 'Size', ''], rows, 'Nothing is in the archive.'));
}

async function restoreArchive(id, button) {
  await withBusy(button, async () => {
    try {
      const { moved, problems } = await api(`/api/tools/archives/${enc(id)}/restore`, { method: 'POST' });
      if (moved.length) toast(`${plural(moved.length, 'item')} put back`);
      problems.forEach((problem) => toast(problem, 'error'));
      await showArchives();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

function purgeForm() {
  openModal('Delete old content', `<form id="purge-form"><div class="confirm">${icon('warn', 26)}<div>
      <p>Deletes what has been in the archive for a while. It cannot be brought back.</p>
      <div class="field"><label for="purge-days">In the archive for at least this many days</label><input type="number" id="purge-days" min="1" value="30" required></div>
      <label class="check"><input type="checkbox" id="purge-also" required><span>I do not need this content any more</span></label></div></div>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-err" type="submit">Delete for good</button></div></form>`, false, true);
  $('#purge-form').onsubmit = async (event) => {
    event.preventDefault();
    if (!await startJob('purge', { days: Number($('#purge-days').value) })) return;
    const host = $('#archive-list');
    if (host) {
      followJob('purge', host, (job) => {
        if (job.state === 'failed') toast(job.error, 'error');
        else if (job.state === 'done') toast(job.result.length ? `${plural(job.result.length, 'archive')} deleted` : 'Nothing is old enough', job.result.length ? 'ok' : 'info');
        reported(showArchives());
      });
    }
  };
}

// ----- backups -------------------------------------------------------------

async function viewBackups() {
  setPage('Backups', '', tool('backup-run', 'download', 'Back up now', { main: true }));
  setView('<div id="backup-job"></div><div id="backup-list"></div>');
  const host = $('#backup-job');
  const show = async () => {
    const { folder, keep, backups } = await api('/api/tools/backups');
    const list = $('#backup-list');
    if (!list) return;
    const command = `rdt restore ${quoted(`${folder}${folder.includes('\\') ? '\\' : '/'}${backups[0]?.name || 'rdt-backup-….zip'}`)} ${quoted(share())}`;
    list.innerHTML = `${pane('On the server', `<span class="mono muted truncate" title="${escapeHtml(folder)}">${escapeHtml(folder)}</span>`,
      toolTable(['File', 'Made', 'Size'], backups.map((b) => `<tr><td class="mono">${escapeHtml(b.name)}</td><td>${escapeHtml(formatDate(b.modified))}</td>${sizeCell(b.bytes)}</tr>`), 'No backup yet.'))}
      <div class="pad"><p>The newest ${keep} are kept, those with content counted apart. They hold the passwords of the rules, so they are never offered for download. Copy them to another device: a backup on the same server does not survive its loss.</p>
      <p class="mt">To restore, run this on the server. It lists the changes first and writes them only with <span class="mono">--yes</span>.</p><pre class="code mt">${escapeHtml(command)}</pre></div>`;
  };
  followJob('backup', host, (job) => {
    host.innerHTML = job.state === 'done'
      ? `<div class="pad">${banner('ok', `Backed up ${formatCount(job.result.files)} files, ${formatBytes(job.result.bytes)}, on ${formatDate(job.finished)}. The file was read back and compared.`)}${job.result.skipped.length ? banner('warn', `Not in the backup: ${job.result.skipped.join(', ')}`) : ''}${job.result.problems.map((problem) => banner('warn', problem)).join('')}</div>`
      : job.state === 'none' ? '' : jobProblem(job, '', '', '');
    reported(show());
  });
}

function backupForm() {
  openModal('Back up the share', `<form id="backup-form">
    <p>Rules, catalogs, task sequences, scripts, machine records and settings go into one file on the server.</p>
    <label class="check"><input type="checkbox" id="backup-content"><span>Applications, images, drivers and packages too<small>As large as the share. What changes meanwhile is left out and named.</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Back up now</button></div></form>`);
  $('#backup-form').onsubmit = (event) => {
    event.preventDefault();
    startJob('backup', { content: $('#backup-content').checked });
  };
}

// ----- order of steps, on the page of a task sequence ----------------------

const lintHost = (id) => `<div id="lint" data-id="${escapeHtml(id)}"></div>`;

function drawLint({ hits, ignored }) {
  const host = $('#lint');
  if (!host) return;
  host.dataset.ignored = JSON.stringify(ignored.map(([id]) => id));
  const text = (title, note) => `<span class="text"><b>${escapeHtml(title)}</b><span>${escapeHtml(note)}</span></span>`;
  host.innerHTML = hits.length || ignored.length ? `<ul class="queue">${hits.map((hit) => `<li><span class="${hit.severity}">${icon(signs[hit.severity], 13, 2.4)}</span>
      ${text(`Step "${hit.step}": ${hit.title}`, hit.explanation)}
      <button type="button" class="btn" data-need="sequences:write" data-action="lint-ignore" data-rule="${escapeHtml(hit.rule)}">Ignore here</button></li>`).join('')}
    ${ignored.map(([id, title]) => `<li><span class="muted">${icon('eye', 13)}</span>${text(title || id, 'Not checked for this task sequence.')}
      <button type="button" class="btn" data-need="sequences:write" data-action="lint-check" data-rule="${escapeHtml(id)}">Check again</button></li>`).join('')}</ul>` : '';
}

async function showLint() {
  const host = $('#lint');
  if (!host) return;
  // A damaged sequence is reported on the page already.
  const found = await optional(`/api/task-sequences/${enc(host.dataset.id)}/lint`, null).catch(() => null);
  if (found) drawLint(found);
}

async function changeLint(button, change) {
  const host = $('#lint');
  await withBusy(button, async () => {
    try {
      const ignore = change(JSON.parse(host.dataset.ignored || '[]'));
      drawLint(await api(`/api/task-sequences/${enc(host.dataset.id)}/lint`, { method: 'PUT', body: { ignore } }));
      toast('Saved for this task sequence');
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}
