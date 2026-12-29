'use strict';

// Dashboard: key figures, live deployments, work queue, driver packs, images, runs per day, audit.
// Classic scripts loaded in order by index.html: they share one global scope.

// Braces of a GUID come percent-encoded; a refused call can hold anything.
function plainPath(entry) {
  try {
    return decodeURIComponent(entry.path);
  } catch {
    return entry.path;
  }
}

const OLD_IMAGE_DAYS = 35; // One month of cumulative updates plus a few days to roll it out.

// Failures first, then silent PCs, health checks and pending updates: one list, most urgent first.
function workQueue({ live = [], checks = [], ops = null, apps = [], versions = [], repeated = [], now = Date.now() / 1000 }) {
  const items = [];
  const add = (kind, title, detail, action) => items.push({ kind, title, detail, action });
  for (const d of live) {
    const [word] = deploymentStatus(d, now);
    const event = d.events?.at(-1)?.message || d.stepName;
    const log = { label: 'Open log', href: `#/monitoring/${enc(d.id)}` };
    if (word === 'Failed') add('error', `${d.computerName || d.id} failed${d.stepName ? ` at ${d.stepName}` : ''}`, event, log);
    if (word === 'Contact overdue') add('warn', `${d.computerName || d.id} silent since ${formatTime(d.lastSeen)}`, event, log);
    else if (isSlow(d)) add('warn', `${d.computerName || d.id} is slow at ${d.stepName}`, slowText(d), log);
  }
  repeated.forEach((failure) => add(...repeatedFailure(failure)));
  for (const check of checks) {
    if (check.level !== 'ok') add(check.level, check.message, check.page ? 'Health check of the share' : 'Fix it on the server', check.page && (can('settings:read') || check.page !== 'settings') && { label: 'Open', href: `#/${check.page}` });
  }
  for (const pack of ops?.driverPacks || []) {
    if (!pack.complete) add('warn', `${pack.make} ${pack.key}: driver pack incomplete`, pack.detail || 'The next sync downloads it again', { label: 'Sync', run: 'drivers' });
  }
  const queued = (ops?.modelQueue || []).filter((entry) => !entry.hasPack);
  if (queued.length) add('warn', `${plural(queued.length, 'model')} without a driver pack`, queued.map((entry) => `${entry.make} ${entry.key}`).join(', '), { label: 'Sync', run: 'drivers' });
  const missing = apps.filter((app) => !app.folderExists && !isProfile(app) && !isWinget(app));
  if (missing.length) add('warn', `${plural(missing.length, 'application')} without a payload folder`, missing.map((app) => app.name).join(', '), { label: 'Review', chip: 'missing' });
  const outdated = apps.filter((app) => isOutdated(app, versions));
  if (outdated.length) add('warn', `${plural(outdated.length, 'application')} with a newer version`, 'Compared with the winget catalog on the share', { label: 'Review', chip: 'outdated' });
  const old = (ops?.osServicing || []).filter((os) => os.exists && (now - os.modified) / 86400 > OLD_IMAGE_DAYS);
  if (old.length) add('warn', `${plural(old.length, 'image')} older than ${OLD_IMAGE_DAYS} days`, old.map((os) => os.name).join(', '), { label: 'Update', run: 'images' });
  const rank = { error: 0, warn: 1 };
  return items.sort((a, b) => rank[a.kind] - rank[b.kind]);
}

function queueHtml(items) {
  if (!items.length) return emptyState('Nothing to do', 'No failure, no silent PC, no health warning and no pending update.');
  return `<ul class="queue">${items.map(({ kind, title, detail, action }) => `<li><span class="${kind}">${icon(signs[kind], 13, 2.4)}</span>
    <span class="text"><b title="${escapeHtml(title)}">${escapeHtml(title)}</b><span title="${escapeHtml(detail)}">${escapeHtml(detail)}</span></span>
    ${!action ? '' : action.href ? `<a class="btn" href="${escapeHtml(action.href)}">${action.label}</a>`
      : `<button type="button" class="btn" data-action="queue-act" data-run="${action.run || ''}" data-chip="${action.chip || ''}">${action.label}</button>`}</li>`).join('')}</ul>`;
}

// The last `count` local days, oldest first.
function runsPerDay(runs, count = 14, today = new Date()) {
  const days = Array.from({ length: count }, (_, i) => {
    const date = new Date(today.getFullYear(), today.getMonth(), today.getDate() - (count - 1 - i));
    return { date, ok: 0, failed: 0 };
  });
  const byDay = new Map(days.map((day) => [day.date.toDateString(), day]));
  for (const run of runs) {
    const day = byDay.get(new Date(run.received * 1000).toDateString());
    if (day) day[run.result === 'Success' ? 'ok' : 'failed'] += 1;
  }
  return days;
}

function runsChart(runs) {
  const days = runsPerDay(runs);
  const peak = Math.max(...days.map((day) => day.ok + day.failed));
  if (!peak) return emptyState('No run in the last 14 days', 'Finished deployments appear here with their finish summary.');
  const total = (day) => day.ok + day.failed;
  const name = (day) => day.date.toLocaleDateString(dateLocale, { weekday: 'short', day: 'numeric', month: 'short' });
  const top = days.findLastIndex((day) => total(day) === peak);
  return `<div class="chart">
    <div class="bars">${days.map((day, i) => `<div class="day ${i < 3 ? 'first' : i > days.length - 4 ? 'last' : ''}" tabindex="0" role="img" aria-label="${name(day)}: ${day.ok} succeeded, ${day.failed} failed" data-tip="${name(day)}: ${day.ok} succeeded, ${day.failed} failed">
      ${i === top ? `<span class="mono">${peak}</span>` : ''}${day.failed ? `<i class="failed" style="flex-grow:${day.failed}"></i>` : ''}${day.ok ? `<i class="ok" style="flex-grow:${day.ok}"></i>` : ''}<i class="rest" style="flex-grow:${peak - total(day)}"></i></div>`).join('')}</div>
    <div class="days mono" aria-hidden="true">${days.map((day) => `<span>${day.date.getDate()}</span>`).join('')}</div>
    <p class="legend"><span><i class="ok"></i>Success</span><span><i class="failed"></i>Failed</span><a href="#/statistics">Statistics</a><a href="#/history">Open as a table</a></p></div>`;
}

const table = (heads, rows, none) => `<table class="g"><thead><tr>${heads.map(([label, num]) => `<th class="${num ? 'num' : ''}">${escapeHtml(label)}</th>`).join('')}</tr></thead>
  <tbody>${rows.join('') || `<tr class="none"><td colspan="${heads.length}">${escapeHtml(none)}</td></tr>`}</tbody></table>`;

function packRows(ops) {
  return [
    ...ops.driverPacks.map((p) => `<tr><td>${escapeHtml(p.make)}</td><td class="mono">${escapeHtml(p.key)}</td><td title="${escapeHtml(p.detail)}">${p.complete ? badge('Complete', 'ok') : badge('Incomplete', 'error')}</td></tr>`),
    ...pendingModels().map((m) => `<tr><td>${escapeHtml(m.make)}</td><td class="mono">${escapeHtml(m.key)}</td><td class="muted">Pending sync</td></tr>`),
  ];
}

const ageCell = (modified) => {
  const days = ageInDays(modified);
  return `<td class="num ${days > OLD_IMAGE_DAYS ? 'warn' : ''}" title="${escapeHtml(formatDate(modified))}">${days} d</td>`;
};

function imageRows(ops) {
  return [
    ...ops.osServicing.map((o) => `<tr><td><span class="truncate" title="${escapeHtml(o.imageFile)}">${escapeHtml(o.name)}</span></td><td class="num">${o.exists ? formatBytes(o.sizeBytes) : badge('Missing', 'error')}</td>${o.exists ? ageCell(o.modified) : '<td></td>'}</tr>`),
    ...ops.bootMedia.map((f) => `<tr><td class="mono">${escapeHtml(f.name)}</td><td class="num">${formatBytes(f.sizeBytes)}</td>${ageCell(f.modified)}</tr>`),
  ];
}

const auditRow = (e) => `<tr><td class="mono" title="${escapeHtml(formatDate(e.time))}">${escapeHtml(formatTime(e.time))}</td><td>${escapeHtml(e.user || roleNames[e.role] || e.role)}</td>
  <td class="wide"><span class="mono truncate" title="${escapeHtml(`${e.method} ${plainPath(e)}`)}">${escapeHtml(e.method)} ${escapeHtml(plainPath(e).replace('/api/', ''))}</span></td><td class="num ${e.status >= 400 ? 'error' : ''}">${e.status}</td></tr>`;

async function viewDashboard() {
  const part = (path) => optional(path, (error) => ({ error: error.message }));
  const [data, ops] = await Promise.all([api('/api/state'), part('/api/ops/status')]);
  updateShell(data);
  state.ops = ops.error ? null : ops;
  const load = () => Promise.all([part('/api/applications'), part('/api/winget/versions'), can('audit:read') ? part('/api/audit') : null]);
  let [apps, versions, audit] = await load();
  setPage('Dashboard', '', [
    tool('', 'plus', 'New task sequence', { main: true, need: 'sequences:write', href: '#/new-task-sequence' }),
    tool('machine-new', 'laptop', 'New machine', { need: 'machines:write' }),
    tool('os-import', 'disc', 'Import ISO', { need: 'images:write' }),
    tool('model-queue', 'chip', 'Queue model', { need: 'machines:write' }),
    tool('grid-export', 'download', 'Export grid'),
  ].join(''));
  const failed = (result) => banner('error', result.error);
  const auditRows = () => (audit.error ? failed(audit) : table([['Time'], ['User'], ['Call'], ['Status', 1]], audit.filter((e) => e.role !== 'agent').slice(0, 25).map(auditRow), 'No changes recorded yet.'));
  setView(`<div class="dash">
    <div id="kpis"></div>
    <div id="monitor-error" role="status"></div>
    <div class="dash-top">
      ${pane('Live deployments', '<span class="muted" id="live-note"></span>', '<div id="monitor-list" class="fill"></div>')}
      ${pane('Work queue', '<span class="muted">most urgent first</span>', '<div id="work-queue"></div>')}
    </div>
    <div class="dash-low">
      ${pane('Driver packs', '<button type="button" class="btn" data-need="machines:write" data-action="model-queue">Queue model</button>', '<div id="pack-rows"></div>')}
      ${pane('Operating system images', '<span class="muted" id="image-backups"></span>', '<div id="image-rows"></div>')}
      ${pane('Runs per day', '<span class="muted">14 days</span>', '<div id="runs-chart"></div>', 'data-kind="chart"')}
      ${audit ? pane('Audit trail', '<a href="#/audit">audit.jsonl</a>', '<div id="audit-rows"></div>') : ''}
    </div></div>`);
  const grid = createGrid($('#monitor-list'), {
    id: 'dashboard',
    label: 'Live deployments',
    rows: state.live,
    key: (d) => d.id,
    cols: liveColumns,
    filters: false,
    open: (d) => { location.hash = `#/monitoring/${enc(d.id)}`; },
    menu: liveMenu,
    empty: { title: 'No deployments reporting', text: 'PCs appear here once EventService in CustomSettings.ini points at this server.' },
  });
  exportGrid = () => grid.export('rdt-deployments.csv');
  const shown = {};
  const fill = (id, html) => { if (shown[id] !== html) $(`#${id}`).innerHTML = shown[id] = html; };
  let repeated = [];
  let frame = state.ui;
  await watchDeployments((runsChanged) => {
    grid.update(state.live);
    // The frame was read again because something changed on the share: so may have the rest of this page.
    if (state.ui !== frame) {
      frame = state.ui;
      load().then((next) => { [apps, versions, audit] = next; }, () => {});
    }
    $('#live-note').textContent = `${state.live.length} reporting, contact limit ${monitorOptions.minutes} min, ${liveNote()}`;
    // Shown with the next draw, a moment later.
    if (runsChanged) api('/api/statistics/repeated').then((list) => { repeated = list; }, () => {});
    const overdue = state.live.filter((d) => deploymentStatus(d)[0] === 'Contact overdue').length;
    const complete = packs().filter((p) => p.complete).length;
    fill('kpis', kpis([
      ...runKpis(finishSummaries),
      ['Overdue', overdue, overdue && 'warn', 'monitoring'],
      ['Packs', packs().length ? `${complete}/${packs().length}` : 0, complete < packs().length && 'warn', 'driver-packs'],
      ['Queued', pendingModels().length, '', 'driver-packs/queue'],
      ['Autopilot', state.ops?.autopilotCount ?? 0, '', 'autopilot'],
      ['Image backups', state.ops?.previousBackups ?? 0],
    ]));
    fill('work-queue', queueHtml(workQueue({ live: state.live, checks: state.ui.checks, ops: state.ops, apps: apps.error ? [] : apps, versions: versions.error ? [] : versions, repeated })));
    fill('pack-rows', state.ops ? table([['Make'], ['Key'], ['State']], packRows(state.ops), 'No vendor driver packs in DriverPacks\\ yet.') : failed(ops));
    fill('image-rows', state.ops ? table([['Name'], ['Size', 1], ['Age', 1]], imageRows(state.ops), 'No operating system images registered.') : failed(ops));
    fill('image-backups', state.ops ? plural(state.ops.previousBackups, 'backup') : '');
    if (audit && $('#audit-rows')) fill('audit-rows', auditRows());
    if (runsChanged) $('#runs-chart').innerHTML = runsChart(finishSummaries);
  }, showPollError);
}

const auditColumns = [
  { key: 'time', label: 'Time', width: 150, filter: false, time: true, value: (e) => e.time },
  { key: 'user', label: 'User', width: 170, value: (e) => e.user || '' },
  { key: 'role', label: 'Profile', width: 140, value: (e) => roleNames[e.role] || (e.role.startsWith('own-') ? 'Own profile' : e.role) },
  { key: 'method', label: 'Method', width: 80, value: (e) => e.method, html: (e) => `<span class="mono">${escapeHtml(e.method)}</span>` },
  { key: 'path', label: 'Path', value: plainPath, html: (e) => `<span class="mono">${escapeHtml(plainPath(e))}</span>` },
  { key: 'status', label: 'Status', width: 150, value: (e) => e.status, html: (e) => badge(e.status === 403 ? '403 refused' : String(e.status), e.status >= 400 ? 'error' : 'ok') },
];

async function viewAudit() {
  const entries = (await api('/api/audit')).map((entry, index) => ({ ...entry, id: String(index) }));
  setPage('Audit trail', 'newest changes in Logs\\audit.jsonl, refused calls included', tool('grid-export', 'download', 'Export grid'));
  setView('<div id="audit-list" class="fill"></div>');
  const grid = createGrid($('#audit-list'), {
    id: 'audit',
    label: 'Audit trail',
    rows: entries,
    key: (e) => e.id,
    cols: auditColumns,
    sort: 'time',
    dir: -1,
    bar: $('#page-filters'),
    chips: [{ id: 'refused', label: 'Failed or refused', test: (e) => e.status >= 400 }, { id: 'tech', label: 'Technician', test: (e) => e.role === 'technician' }],
    empty: { title: 'No changes recorded yet', text: 'Every change through this console or its API appears here.' },
  });
  exportGrid = () => grid.export('rdt-audit.csv');
}
