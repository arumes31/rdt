'use strict';

// Driver packs: what the share has, downloads on the server, the Models.txt queue and the coverage report.
// Classic scripts loaded in order by index.html: they share one global scope.

const packKey = (entry) => `${entry.make} ${entry.key}`.toLowerCase();
const packName = (entry) => `${entry.make} ${entry.key}`;
const packStates = { Complete: 'ok', Loading: 'info', Failed: 'error', Incomplete: 'error', 'Pending sync': 'warn' };

// Asks again until another page opens: every two seconds while `load` says something runs, else every 20.
function keepLoading(load, busy) {
  const page = pageLoad.signal;
  const later = (soon) => setTimeout(async () => {
    if (page.aborted) return;
    let running = false;
    try {
      running = !document.hidden && await load();
    } catch (error) {
      if (page.aborted || error.status === 401) return;
    }
    if (!page.aborted) later(running);
  }, soon ? 2000 : 20000);
  later(busy);
}

// How far a run of a job is, with its cancel button.
function runBar(job, run) {
  const { text = '', done = 0, total = 0 } = run.progress || {};
  const percent = total ? Math.min(100, Math.floor(done / total * 100)) : 0;
  const size = done ? `${formatBytes(done)}${total ? ` of ${formatBytes(total)}` : ''}` : '';
  return `<div class="run-bar" role="status">${badge(run.progress ? 'Running' : 'Starting', 'info')}
    ${total ? `<span class="meter info" role="progressbar" aria-label="Progress of this download" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${percent}"><span style="width:${percent}%"></span></span>` : ''}
    <span class="truncate" title="${escapeHtml(text)}">${escapeHtml(text)}</span><span class="mono">${escapeHtml(size)}</span><span class="grow"></span>
    <button type="button" class="btn" data-need="jobs:write" data-action="run-cancel" data-job="${escapeHtml(job)}" data-run="${escapeHtml(run.id)}">Cancel</button></div>`;
}

async function cancelRun(element) {
  await withBusy(element, async () => {
    try {
      await api(`/api/jobs/${enc(element.dataset.job)}/runs/${enc(element.dataset.run)}/cancel`, { method: 'POST' });
      toast('Cancelling. What is complete stays.', 'info');
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

const packColumns = [
  { key: 'make', label: 'Make', width: 90, value: (p) => p.make, html: (p) => `<strong>${escapeHtml(p.make)}</strong>` },
  { key: 'key', label: 'Model key', width: 90, value: (p) => p.key, html: (p) => `<span class="mono">${escapeHtml(p.key)}</span>` },
  { key: 'model', label: 'Model', width: 210, value: (p) => p.record?.model ?? '', html: (p) => p.record && `<span class="truncate" title="${escapeHtml(p.record.model)}">${escapeHtml(p.record.model)}</span>` },
  { key: 'state', label: 'State', width: 120, value: (p) => p.state, html: (p) => badge(p.state, packStates[p.state]) },
  { key: 'release', label: 'Version', width: 120, value: (p) => (p.record ? `${p.record.os} ${p.record.release.replaceAll('*', '')}`.trim() : '') },
  { key: 'date', label: 'Pack date', width: 96, value: (p) => p.record?.date ?? '', html: (p) => p.record && `<span class="mono">${escapeHtml(p.record.date)}</span>` },
  { key: 'size', label: 'Size', width: 80, num: true, filter: false, value: (p) => p.record?.bytes ?? 0, html: (p) => (p.record?.bytes ? formatBytes(p.record.bytes) : '') },
  { key: 'modified', label: 'Downloaded', width: 150, filter: false, time: true, value: (p) => p.modified },
  lastUsedColumn,
  { key: 'queued', label: 'In Models.txt', width: 96, filter: false, value: (p) => (p.queued ? 'Yes' : 'No'), html: (p) => (p.queued ? 'Yes' : '<span class="muted">No</span>') },
  { key: 'problem', label: 'Problem', width: 260, value: (p) => p.error?.text || p.record?.warnings.join(' ') || '', html: (p) => {
    const text = p.error?.text || p.record?.warnings.join(' ');
    return text && `<span class="${p.error ? 'error' : 'warn'} truncate" title="${escapeHtml(text)}">${escapeHtml(text)}</span>`;
  } },
];

function vendorPackRows({ packs, queue, active }) {
  const queued = new Set(queue.map(packKey));
  // A run without items updates everything.
  const wanted = new Set(active.flatMap((run) => run.items).map((item) => item.toLowerCase()));
  const loading = active.map((run) => run.progress?.text.toLowerCase() || '');
  const stateOf = (entry, rest) => {
    const name = packKey(entry);
    if (wanted.has(name) || loading.some((text) => text.startsWith(`${name}:`))) return 'Loading';
    return entry.error ? 'Failed' : rest;
  };
  return [
    ...packs.map((p) => ({ ...p, queued: queued.has(packKey(p)), state: stateOf(p, p.complete ? 'Complete' : 'Incomplete') })),
    ...queue.filter((m) => !m.hasPack && !packs.some((p) => packKey(p) === packKey(m)))
      .map((m) => ({ ...m, record: null, queued: true, modified: 0, state: stateOf(m, 'Pending sync') })),
  ];
}

function packRecord(p) {
  const link = p.record?.url && /^https:\/\//.test(p.record.url)
    ? `<a class="mono" href="${escapeHtml(p.record.url)}" target="_blank" rel="noopener noreferrer">${escapeHtml(p.record.url)}</a>` : '';
  return `${p.error ? banner('error', `${formatDate(p.error.time)}: ${p.error.text}`) : ''}${(p.record?.warnings || []).map((text) => banner('warn', text)).join('')}
    ${p.managed ? '' : banner('info', 'This folder was added by hand. RDT updates packs from Lenovo, Dell and HP only.')}
    ${facts([
    ['Folder', `<span class="mono">${escapeHtml(`DriverPacks\\${p.make}\\${p.key}`)}</span>`],
    ['Source', link],
    ['Content', p.record?.files ? `${formatCount(p.record.files)} files, ${formatBytes(p.record.bytes)}` : ''],
    ['Unpacked with', escapeHtml(p.record?.unpacked)],
    ['SHA-256', p.record?.sha256 && `<span class="mono">${escapeHtml(p.record.sha256)}</span>`],
  ])}`;
}

async function viewDriverPacks([part]) {
  if (part === 'coverage') return viewCoverage();
  let data = await api('/api/driver-packs');
  if (routeMoved && part === 'queue') rememberOpen('driver-packs', null, 'queue');
  setPage('Driver packs', `for ${data.os} up to ${data.release}`, [
    tool('model-queue', 'plus', 'Add model', { main: true, need: 'machines:write' }),
    tool('driver-sync', 'refresh', 'Update all'),
    tool('', 'eye', 'Coverage', { href: '#/driver-packs/coverage' }),
    ...(can('settings:read') ? [tool('', 'clock', 'Schedule', { href: '#/jobs/drivers' })] : []),
    tool('grid-export', 'download', 'Export grid'),
  ].join(''));
  setView('<div id="pack-run"></div><div id="pack-list" class="fill"></div>');
  const grid = createGrid($('#pack-list'), {
    id: 'driver-packs',
    label: 'Driver packs',
    rows: vendorPackRows(data),
    key: packKey,
    cols: packColumns,
    bar: $('#page-filters'),
    chips: [
      { id: 'queue', label: 'In Models.txt', test: (p) => p.queued },
      { id: 'open', label: 'Needs attention', test: (p) => p.state !== 'Complete' || p.record?.warnings.length > 0 },
      ...lastUsedChips,
    ],
    select: true,
    bulk: () => [
      tool('packs-update', 'refresh', 'Update', { main: true, need: 'drivers:write' }),
      '<button type="button" class="btn err" data-need="drivers:write delete" data-action="packs-remove">Remove</button>',
    ].join(''),
    record: { title: packName, note: (p) => p.record?.model || '', html: packRecord, live: (body, p) => redrawRecord(body, packRecord(p)) },
    menu: (p) => [
      ...(p.managed ? [{ label: p.complete ? 'Update' : 'Download now', need: 'drivers:write', run: () => updatePacks([p]) }] : []),
      { label: 'Copy row', run: () => copyRow(packColumns, p) },
      '-',
      p.queued ? { label: 'Remove from Models.txt', danger: true, need: 'machines:write', run: () => changeQueue(p.make, p.key, false) }
        : { label: 'Add to Models.txt', need: 'machines:write', run: () => changeQueue(p.make, p.key, true) },
      ...(p.modified ? [{ label: 'Remove pack', danger: true, need: 'drivers:write delete', run: () => removePacks([p]) }] : []),
    ],
    empty: {
      title: 'No models queued for rdt drivers sync.',
      text: 'Add the models you deploy. The server downloads the driver pack of each from Lenovo, Dell or HP.',
      action: '<button type="button" class="btn btn-primary" data-need="machines:write" data-action="model-queue">Add model</button>',
    },
  });
  exportGrid = () => grid.export('rdt-driver-packs.csv');
  const draw = () => {
    const html = data.active.map((run) => runBar('drivers', run)).join('');
    const bar = $('#pack-run');
    if (bar.dataset.html === html) return;
    const focused = bar.contains(document.activeElement) && document.activeElement.dataset.run;
    bar.dataset.html = html;
    bar.innerHTML = html;
    if (focused) $(`[data-run="${CSS.escape(focused)}"]`, bar)?.focus();
  };
  draw();
  keepLoading(async () => {
    const before = data.active.length;
    data = await api('/api/driver-packs');
    grid.update(vendorPackRows(data));
    draw();
    if (data.active.length < before) {
      const { last } = data;
      if (last) toast(`Driver packs: ${last.text || last.outcome}`, last.outcome === 'failed' ? 'error' : 'ok');
      refreshShellSoon();
    }
    return data.active.length > 0;
  }, data.active.length > 0);
}

// Without packs: all of them and the queue.
async function updatePacks(packs) {
  const models = packs.filter((p) => p.managed !== false).map(packName);
  if (packs.length && !models.length) {
    toast('RDT downloads packs from Lenovo, Dell and HP only.', 'error');
    return false;
  }
  try {
    await api('/api/driver-packs/update', { method: 'POST', body: { models } });
    toast(models.length === 1 ? `Checking ${models[0]}` : `Checking ${models.length || 'all'} driver packs`);
    if (currentRoute().name === 'driver-packs' && currentRoute().rest[0] !== 'coverage') render();
    else location.hash = '#/driver-packs';
    return true;
  } catch (error) {
    toast(error.message, 'error');
    return false;
  }
}

function updateAllPacks() {
  openModal('Update all driver packs', `<form id="packs-form">
    <p>The server compares every pack and the queued models with the catalogs of Lenovo, Dell and HP and downloads what is new, one after the other. A pack has 1 to 5 GB.</p>
    <p class="hint">It goes on when you close this page. PCs keep using the old pack until the new one is complete.</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Update all</button></div></form>`);
  $('#packs-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('#packs-form [type="submit"]'), () => updatePacks([]));
  };
}

function removePacks(chosen) {
  const packs = chosen.filter((p) => p.modified);
  if (!packs.length) return toast('These models have no pack on the share', 'error');
  const one = packs.length === 1;
  const size = packs.reduce((sum, p) => sum + (p.record?.bytes || 0), 0);
  confirmRemove({
    title: one ? 'Remove pack' : `Remove ${packs.length} packs`,
    body: `<p><b>${escapeHtml(packs.slice(0, 10).map(packName).join(', '))}</b>${packs.length > 10 ? ` <span>and ${packs.length - 10} more</span>` : ''}${size ? ` <span class="muted">${formatBytes(size)}</span>` : ''}</p>
      <p>The drivers are deleted from the share, and the models leave Models.txt. The next PC of such a model brings its pack back.</p>`,
    run: async () => {
      const failed = [];
      let removed = 0;
      for (const p of packs) {
        try {
          await api('/api/driver-packs/remove', { method: 'POST', body: { make: p.make, key: p.key } });
          removed += 1;
        } catch (error) {
          failed.push(`${packName(p)}: ${error.message}`);
        }
      }
      if (removed) toast(one ? `${packName(packs[0])} removed` : `${removed} packs removed`);
      if (failed.length) toast(failed.join(' '), 'error');
      render();
    },
  });
}

async function changeQueue(make, key, add) {
  const send = (on) => api(`/api/ops/models${on ? '' : '/remove'}`, { method: 'POST', body: { make, key } });
  try {
    const { modelQueue, changed } = await send(add);
    if (state.ops) state.ops.modelQueue = modelQueue;
    if (changed) toast(`${make} ${key} ${add ? 'queued' : 'removed from Models.txt'}`, 'ok', () => send(!add));
    else toast(`${make} ${key} ${add ? 'is already in' : 'is not in'} Models.txt`);
    if (['dashboard', 'driver-packs'].includes(currentRoute().name)) render();
    else closeModal();
    return true;
  } catch (error) {
    toast(error.message, 'error');
    return false;
  }
}

function queueForm() {
  const admin = allowed({ need: 'drivers:write' });
  openModal('Add model', `<form id="model-add-form">
    <div class="form-grid">
      <div class="field"><label for="model-make">Manufacturer</label><select id="model-make"><option>Lenovo</option><option>Dell</option><option>HP</option></select></div>
      <div class="field"><label for="model-key">Model key</label><input type="text" id="model-key" class="mono" required maxlength="4" pattern="[A-Za-z0-9]{4}" title="Four letters or digits" placeholder="21NX"><span class="hint">Lenovo machine type, Dell system SKU or HP board ID.</span></div>
    </div>
    <p class="hint">The entry goes to DriverPacks\\Models.txt, so every sync keeps its pack current.</p>
    ${admin ? '<label class="check"><input type="checkbox" id="model-now"><span>Download its pack now</span></label>' : ''}
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Add model</button></div></form>`);
  $('#model-key').focus();
  $('#model-add-form').onsubmit = (event) => {
    event.preventDefault();
    const [make, key, now] = [$('#model-make').value, $('#model-key').value.trim().toUpperCase(), $('#model-now')?.checked];
    if (key) withBusy($('#model-add-form [type="submit"]'), async () => {
      if (await changeQueue(make, key, true) && now) await updatePacks([{ make, key }]);
    });
  };
}

// ----- coverage --------------------------------------------------------------

const coverageStates = { missing: ['Missing', 'error'], outdated: ['Outdated', 'warn'], noOfficialPack: ['No official pack', 'info'], covered: ['Covered', 'ok'] };
const coverageSources = { record: 'machine record', history: 'deployment', queue: 'Models.txt', pack: 'share' };
let coverageGrid = null;

const coverageColumns = [
  { key: 'make', label: 'Make', width: 100, value: (r) => r.make, html: (r) => `<strong>${escapeHtml(r.make)}</strong>` },
  { key: 'key', label: 'Model key', width: 110, value: (r) => r.key, html: (r) => r.key && `<span class="mono truncate" title="${escapeHtml(r.key)}">${escapeHtml(r.key)}</span>` },
  { key: 'model', label: 'Model', width: 230, value: (r) => r.model, html: (r) => r.model && `<span class="truncate" title="${escapeHtml(r.model)}">${escapeHtml(r.model)}</span>` },
  { key: 'state', label: 'State', width: 140, value: (r) => coverageStates[r.state][0], html: (r) => badge(...coverageStates[r.state]) },
  { key: 'pcs', label: 'PCs', width: 56, num: true, filter: false, value: (r) => r.pcs },
  { key: 'seen', label: 'Last deployment', width: 150, filter: false, time: true, value: (r) => r.lastSeen },
  { key: 'have', label: 'In the share', width: 120, value: (r) => r.have, html: (r) => r.have && `<span class="mono">${escapeHtml(r.have)}</span>` },
  { key: 'newest', label: 'Newest', width: 120, value: (r) => r.newest, html: (r) => r.newest && `<span class="mono">${escapeHtml(r.newest)}</span>` },
  { key: 'sources', label: 'Known from', width: 170, value: (r) => r.sources.map((source) => coverageSources[source]).join(', ') },
  { key: 'note', label: 'Note', width: 260, value: (r) => r.note, html: (r) => `${r.note ? escapeHtml(r.note) : ''}${r.page ? ` <a href="${escapeHtml(r.page)}" target="_blank" rel="noopener noreferrer">Vendor page</a>` : ''}`.trim() },
];
const downloadable = (r) => ['missing', 'outdated'].includes(r.state) && Object.hasOwn(packVendors, r.make) && /^[A-Z0-9]{4}$/i.test(r.key);
const packVendors = { Lenovo: 1, Dell: 1, HP: 1 };

function catalogText({ catalogs }) {
  const read = catalogs.filter((c) => c.read);
  if (!read.length) return 'The catalogs of the vendors were not read yet';
  return `Catalogs: ${catalogs.map((c) => `${c.make} ${c.read ? formatDay(c.read) : 'not read'}`).join(', ')}`;
}

async function viewCoverage() {
  let data = await api('/api/driver-packs/report');
  const wanted = data.rows.filter(downloadable);
  setPage('Driver pack coverage', catalogText(data), [
    tool('coverage-load', 'download', `Download ${wanted.length || 'missing'}`, { main: true, need: 'drivers:write' }),
    tool('coverage-refresh', 'refresh', 'Read catalogs', { need: 'drivers:write' }),
    tool('', 'chip', 'Driver packs', { href: '#/driver-packs' }),
    tool('coverage-csv', 'download', 'Export CSV'),
  ].join(''));
  setView('<div id="coverage-note"></div><div id="coverage-list" class="fill"></div>');
  const note = () => {
    $('#coverage-note').innerHTML = data.active ? banner('info', 'The server reads the catalogs or downloads packs. This list follows.')
      : data.catalogs.some((c) => !c.read) ? banner('warn', 'Without the catalogs nobody knows which packs exist or are outdated. Choose Read catalogs.') : '';
  };
  note();
  coverageGrid = createGrid($('#coverage-list'), {
    id: 'driver-coverage',
    label: 'Driver pack coverage',
    rows: data.rows,
    key: (r) => `${r.make} ${r.key} ${r.key ? '' : r.model}`,
    cols: coverageColumns,
    sort: 'state',
    dir: -1,
    bar: $('#page-filters'),
    chips: Object.entries(coverageStates).map(([id, [label]]) => ({ id, label, group: 'state', test: (r) => r.state === id })),
    select: true,
    bulk: (rows) => tool('coverage-load', 'download', `Download ${plural(rows.filter(downloadable).length, 'pack')}`, { main: true, need: 'drivers:write' }),
    menu: (r) => [
      ...(downloadable(r) ? [{ label: 'Download pack', need: 'drivers:write', run: () => updatePacks([r]) }] : []),
      ...(downloadable(r) && !r.sources.includes('queue') ? [{ label: 'Add to Models.txt', need: 'machines:write', run: () => changeQueue(r.make, r.key, true) }] : []),
      ...(r.page ? [{ label: 'Open the vendor page', run: () => window.open(r.page, '_blank', 'noopener,noreferrer') }] : []),
      { label: 'Copy row', run: () => copyRow(coverageColumns, r) },
    ],
    empty: {
      title: 'No models known yet',
      text: 'Models come from machine records, finished deployments, DriverPacks\\Models.txt and the packs in the share.',
      action: '<button type="button" class="btn btn-primary" data-need="machines:write" data-action="model-queue">Add model</button>',
    },
  });
  keepLoading(async () => {
    const before = data.active;
    data = await api('/api/driver-packs/report');
    coverageGrid.update(data.rows);
    $('#page-sub').textContent = catalogText(data);
    note();
    if (before && !data.active) refreshShellSoon();
    return data.active;
  }, data.active);
}

function loadCoverage() {
  const picked = coverageGrid.picked();
  const rows = (picked.length ? picked : coverageGrid.visible()).filter(downloadable);
  if (!rows.length) return toast('No pack to download among these models.', 'error');
  return updatePacks(rows);
}

async function refreshCoverage(button) {
  await withBusy(button, async () => {
    try {
      await api('/api/jobs/driver-catalogs/run', { method: 'POST' });
      toast('Reading the catalogs of Lenovo, Dell and HP', 'info');
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}
