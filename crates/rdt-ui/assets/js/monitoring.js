'use strict';

// Live deployments and the deployment history.
// Classic scripts loaded in order by index.html: they share one global scope.

let finishSummaries = [];
let finishByUid = new Map();
const contactMinutes = [1, 5, 10, 30, 60];
const monitorOptions = { minutes: 10 };

function setFinishSummaries(list) {
  finishSummaries = list;
  finishByUid = new Map();
  for (const s of list) {
    if (s.uniqueId) finishByUid.set('verified:' + s.uniqueId, s.id);
  }
}

function deploymentStatus(d, now = Date.now() / 1000) {
  if (d.status === 'Success') return d.canFinish ? ['Success, steps failed', 'warn'] : ['Success', 'ok'];
  if (d.status === 'Failed') return ['Failed', 'error'];
  if (d.failure?.waiting) return ['Waiting for a decision', 'error'];
  const limit = monitorOptions.minutes * 60;
  // Restarts get twice the time.
  if (now - d.lastSeen >= (d.rebootPending ? 2 * limit : limit)) return ['Contact overdue', 'warn'];
  return d.rebootPending ? ['Restarting', 'info'] : ['Running', 'info'];
}

function stepDuration(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  return [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(x => String(x).padStart(2, '0')).join(':');
}

const elapsed = (d) => (d.status === 'Running' ? Date.now() / 1000 : d.lastSeen) - d.started;
const issues = (count, kind) => (count ? `<span class="${kind}">${count}</span>` : '<span class="muted">0</span>');

// A page of the server that needs the token, which a plain link cannot send. The window opens first, or the
// browser blocks it.
async function openPage(path, gone) {
  const page = window.open('', '_blank');
  if (!page) {
    toast('Allow pop-ups for this site to open the page.', 'error');
    return;
  }
  page.opener = null;
  try {
    const html = await (await request(path)).text();
    page.document.open();
    page.document.write(html);
    page.document.close();
  } catch (error) {
    page.close();
    if (error.status !== 401) toast((error.status === 404 && gone) || error.message, 'error');
  }
}
const openFinishSummary = (id) => openPage(`/api/finish/${enc(id)}`, 'The summary is no longer kept.');

const liveColumns = [
  { key: 'computer', label: 'Computer', width: 130, value: (d) => d.computerName, html: (d) => `<strong>${escapeHtml(d.computerName || '—')}</strong>` },
  { key: 'site', label: 'Site', width: 100, value: (d) => d.site || 'Main', html: (d) => (d.site ? escapeHtml(d.site) : '<span class="muted">Main</span>') },
  { key: 'sequence', label: 'Sequence', width: 110, value: (d) => d.taskSequence },
  { key: 'status', label: 'Status', width: 116, value: (d) => deploymentStatus(d)[0], html: (d) => badge(...deploymentStatus(d)) },
  { key: 'stepName', label: 'Current step', width: 190, value: (d) => d.stepName, html: (d) => d.stepName && (isSlow(d)
    ? `<span class="st warn" title="${escapeHtml(`${d.stepName}: slower than usual. ${slowText(d)}`)}">${icon('clock', 12, 2.4)}<span class="truncate">${escapeHtml(d.stepName)}</span><span class="sr">, slower than usual</span></span>`
    : `<span class="truncate" title="${escapeHtml(d.stepName)}">${escapeHtml(d.stepName)}</span>`) },
  { key: 'step', label: 'Step', width: 60, num: true, filter: false, value: (d) => d.currentStep, html: (d) => (d.totalSteps ? `${d.currentStep}/${d.totalSteps}` : '—') },
  { key: 'percent', label: 'Progress', width: 136, filter: false, value: (d) => d.percent,
    html: (d) => `<span class="progress"><span class="meter ${deploymentStatus(d)[1]}" role="progressbar" aria-label="Progress of ${escapeHtml(d.computerName)}" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${d.percent}"><span style="width:${Number(d.percent)}%"></span></span><span class="mono">${d.percent}%</span></span>` },
  { key: 'elapsed', label: 'Elapsed', width: 76, num: true, filter: false, value: (d) => Math.round(elapsed(d)), html: (d) => stepDuration(elapsed(d)) },
  { key: 'warnings', label: 'W', width: 34, num: true, filter: false, value: (d) => d.warnings, html: (d) => issues(d.warnings, 'warn') },
  { key: 'errors', label: 'E', width: 34, num: true, filter: false, value: (d) => d.errors, html: (d) => issues(d.errors, 'error') },
  { key: 'model', label: 'Model', width: 130, value: (d) => d.model, html: (d) => d.model && `<span class="mono truncate" title="${escapeHtml(d.model)}">${escapeHtml(d.model)}</span>` },
  { key: 'lastSeen', label: 'Contact', width: 80, num: true, filter: false, time: true, value: (d) => d.lastSeen, html: (d) => `<span title="${escapeHtml(formatDate(d.lastSeen))}">${escapeHtml(formatTime(d.lastSeen))}</span>` },
];

// Show one catalog page with a single column filter set.
function filterPage(id, page, column, value) {
  rememberOpen(id);
  gridMemory.get(id).filters[column] = value;
  if (location.hash === `#/${page}`) render();
  else location.hash = `#/${page}`;
}

async function openMachineOf(d) {
  try {
    const plain = (mac) => String(mac).replace(/[^0-9a-f]/gi, '').toLowerCase();
    const machine = (await api('/api/machines')).find((m) =>
      (d.macAddress && m.macAddresses.some((mac) => plain(mac) === plain(d.macAddress))) ||
      (d.computerName && machineVar(m, 'OSDComputerName').toLowerCase() === d.computerName.toLowerCase()));
    if (machine) location.hash = `#/machines/${enc(machine.guid)}`;
    else toast(`${d.computerName || d.id} has no machine record.`, 'error');
  } catch (error) {
    showError(error);
  }
}

function liveMenu(d) {
  const summary = d.authenticated && finishByUid.get(d.id);
  return [
    { label: 'Show event log', run: () => { rememberOpen('monitoring', d.id); currentRoute().name === 'monitoring' ? render() : location.hash = '#/monitoring'; } },
    ...(summary ? [{ label: 'Open run and log', href: `#/run/${summary}` }] : []),
    ...(summary ? [{ label: 'Open finish summary', run: () => openFinishSummary(summary) }, { label: 'Print label', need: 'machines:write', run: () => printLabel({ id: summary, computerName: d.computerName, site: d.site }) }] : []),
    ...(canViewScreen(d) ? [{ label: 'View screen', need: 'screen:use', run: () => viewScreen(d) }] : []),
    { label: 'Open machine record', run: () => openMachineOf(d) },
    { label: 'Copy row', run: () => copyRow(liveColumns, d) },
    '-',
    ...(d.taskSequence ? [{ label: 'Filter by this sequence', run: () => filterPage('monitoring', 'monitoring', 'sequence', d.taskSequence) }] : []),
    ...(d.model ? [{ label: 'Filter by this model', run: () => filterPage('monitoring', 'monitoring', 'model', d.model) }] : []),
    '-',
    { label: 'Simulate rules', need: 'settings:read', run: () => openSimulator({ Model: d.model, MacAddress001: d.macAddress }) },
    { label: 'Dismiss from monitoring', danger: true, need: 'machines:write', run: async () => {
      try {
        await api(`/api/monitoring/${enc(d.id)}`, { method: 'DELETE' });
        toast(`${d.computerName || d.id} dismissed. It returns with its next report.`);
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    } },
  ];
}

const showPollError = (message) => {
  const target = $('#monitor-error');
  if (target) target.innerHTML = message ? banner('warn', message) : '';
};

const eventLog = (d) => d.events.slice().reverse()
  .map((e) => `<li><time class="mono">${escapeHtml(formatTime(e.time))}</time><span>${escapeHtml(e.message)}</span></li>`).join('');

// The raw code with what it means and what to do; '' when nothing failed.
function failureHtml(f) {
  if (!f || !(f.code || f.waiting)) return '';
  return [
    f.code && `<span class="mono">${escapeHtml(`${f.source} ${f.code}`.trim())}</span>`,
    f.cause && `<span translate="yes">${escapeHtml(f.cause)}</span>`,
    f.action && `<span class="muted">${escapeHtml(f.action)}</span>`,
    f.waiting && '<span translate="yes">The PC waits: retry, skip or stop on its screen.</span>',
  ].filter(Boolean).join('<br>');
}

const facts = (rows) => `<dl class="facts">${rows.map(([name, value]) => `<dt>${escapeHtml(name)}</dt><dd>${value || '<span class="muted">—</span>'}</dd>`).join('')}</dl>`;

function liveRecord(d) {
  const summary = d.authenticated && finishByUid.get(d.id);
  return `<div class="record-cols">${facts([
    ['Status', badge(...deploymentStatus(d))],
    ['Reports', d.authenticated ? badge('Authenticated', 'ok') : badge('Legacy · unverified', 'warn')],
    ['Site', d.site && `<a href="#/sites">${escapeHtml(d.site)}</a>`],
    ...(canViewScreen(d) && can('screen:use') ? [['Screen', `<button type="button" class="btn" data-action="screen-view" data-id="${escapeHtml(d.id)}">View screen</button>`]] : []),
    ['Current step', escapeHtml(d.stepName)],
    ...(d.failure ? [['Error', failureHtml(d.failure)]] : []),
    ...(d.canFinish ? [['Can be finished', '<span translate="yes">At the PC: "Finish RDT deployment" on its desktop repeats failed steps or runs the rest.</span>']] : []),
    ['In this step', d.stepName && `<span class="mono">${stepDuration(inStep(d))}</span>${isSlow(d) ? ` ${badge('Slower than usual', 'warn')}` : ''}`],
    ...(d.usual ? [['Usually', `<span class="mono">${stepDuration(d.usual.seconds)}</span> <span class="muted">${plural(d.usual.runs, 'run')} on this model, slow after ${stepDuration(d.usual.limit)}</span>`]] : []),
    ['Task sequence', escapeHtml(d.taskSequence)],
    ['Model', escapeHtml(d.model)],
    ['MAC address', d.macAddress && `<span class="mono">${escapeHtml(d.macAddress)}</span>`],
    ['Started', escapeHtml(formatDate(d.started))],
    ['Last contact', escapeHtml(formatDate(d.lastSeen))],
    ['ID', `<span class="mono">${escapeHtml(d.id)}</span>`],
    ...(summary ? [['Summary', `<button type="button" class="btn" data-action="finish-view" data-id="${escapeHtml(summary)}">Open finish summary</button> <a class="btn" href="#/run/${escapeHtml(summary)}">Run and log</a>`]] : []),
  ])}<ol class="event-log" aria-label="Event log, newest first">${eventLog(d)}</ol></div>`;
}

async function viewMonitoring([id]) {
  if (routeMoved && id) rememberOpen('monitoring', id);
  setPage('Monitoring', liveNote(), `
    <label class="tool-field">Contact timeout <select id="monitor-minutes">${contactMinutes.map((n) => `<option value="${n}" ${n === monitorOptions.minutes ? 'selected' : ''}>${n} min</option>`).join('')}</select></label>
    ${tool('grid-export', 'download', 'Export grid')}`);
  setView('<div id="monitor-error" role="status"></div><div id="monitor-list" class="fill"></div>');
  const grid = createGrid($('#monitor-list'), {
    id: 'monitoring',
    label: 'Live deployments',
    rows: state.live,
    key: (d) => d.id,
    cols: liveColumns,
    bar: $('#page-filters'),
    chips: [
      { id: 'running', label: 'In progress', test: (d) => d.status === 'Running' },
      { id: 'errors', label: 'Errors', test: (d) => d.status === 'Failed' || d.errors > 0 },
      { id: 'warnings', label: 'Warnings', test: (d) => d.warnings > 0 },
      { id: 'overdue', label: 'Contact overdue', test: (d) => deploymentStatus(d)[0] === 'Contact overdue' },
      { id: 'slow', label: 'Slow step', test: isSlow },
    ],
    menu: liveMenu,
    record: {
      title: (d) => d.computerName || d.id,
      note: (d) => d.taskSequence,
      html: liveRecord,
      live: (body, d) => {
        const top = $('.event-log', body).scrollTop;
        redrawRecord(body, liveRecord(d));
        $('.event-log', body).scrollTop = top;
      },
    },
    empty: {
      title: 'No deployments reporting',
      text: `Set EventService=${location.origin}${base.replace(/\/$/, '')} in CustomSettings.ini. For authenticated reporting, configure EventToken and RDT_EVENT_TOKEN.`,
      action: can('settings:read') ? '<a class="btn btn-primary" href="#/settings">Edit settings</a>' : '',
    },
  });
  exportGrid = () => grid.export('rdt-deployments.csv');
  $('#monitor-minutes').onchange = (event) => { monitorOptions.minutes = Number(event.target.value); grid.draw(); updateTree(); };
  await watchDeployments(() => {
    grid.update(state.live);
    if ($('#page-sub').textContent !== liveNote()) $('#page-sub').textContent = liveNote();
  }, showPollError);
}

// ----- history ---------------------------------------------------------------

function runTotals(runs) {
  const ok = runs.filter((s) => s.result === 'Success').length;
  const timed = runs.filter((s) => Number(s.activeSeconds) > 0);
  const sum = (field) => runs.reduce((total, s) => total + Number(s[field] || 0), 0);
  return {
    total: runs.length,
    ok,
    failed: runs.length - ok,
    rate: runs.length ? `${Math.round((ok / runs.length) * 100)}%` : '—',
    average: timed.length ? stepDuration(timed.reduce((total, s) => total + Number(s.activeSeconds), 0) / timed.length) : '—',
    warnings: sum('warnings'),
    errors: sum('errors'),
  };
}

// [label, value, kind, page]: a value with a page is a link.
const kpis = (items) => `<dl class="kpis">${items.map(([label, value, kind = '', page = '']) => `<div><dt>${escapeHtml(label)}</dt>
  <dd class="${kind}">${page ? `<a href="#/${page}">${escapeHtml(value)}</a>` : escapeHtml(value)}</dd></div>`).join('')}</dl>`;

const runKpis = (runs) => {
  const t = runTotals(runs);
  return [['Kept runs', t.total, '', 'history'], ['Success', t.ok], ['Failed', t.failed, t.failed && 'error'], ['Rate', t.rate], ['Average', t.average],
    ['Warnings', t.warnings, t.warnings && 'warn'], ['Errors', t.errors, t.errors && 'error']];
};

const historyColumns = [
  { key: 'computer', label: 'Computer', width: 130, value: (s) => s.computerName, html: (s) => `<strong>${escapeHtml(s.computerName || '—')}</strong>` },
  { key: 'site', label: 'Site', width: 100, value: (s) => s.site || 'Main', html: (s) => (s.site ? escapeHtml(s.site) : '<span class="muted">Main</span>') },
  { key: 'sequence', label: 'Task sequence', width: 170, value: (s) => s.taskSequence },
  { key: 'os', label: 'Operating system', width: 170, value: (s) => s.operatingSystem },
  { key: 'result', label: 'Result', width: 90, value: (s) => (s.result === 'Success' ? 'Success' : 'Failed'), html: (s) => (s.result === 'Success' ? badge('Success', 'ok') : badge('Failed', 'error')) },
  { key: 'reason', label: 'Error', width: 220, value: (s) => (s.failure ? `${s.failure.source} ${s.failure.code} ${s.failure.cause}`.trim() : ''), html: (s) => s.failure && `<span class="truncate" title="${escapeHtml(`${s.failure.cause} ${s.failure.action}`.trim())}"><span class="mono">${escapeHtml(s.failure.code)}</span> ${escapeHtml(s.failure.cause)}</span>` },
  { key: 'duration', label: 'Duration', width: 80, num: true, filter: false, value: (s) => Number(s.activeSeconds) || 0, html: (s) => (Number(s.activeSeconds) > 0 ? stepDuration(Number(s.activeSeconds)) : '—') },
  { key: 'timing', label: 'Timing', width: 300, value: (s) => s.timingBreakdown || (s.topStep?.name ? `Slowest: ${s.topStep.name} (${stepDuration(s.topStep.seconds)})` : '') },
  { key: 'warnings', label: 'W', width: 34, num: true, filter: false, value: (s) => Number(s.warnings), html: (s) => issues(s.warnings, 'warn') },
  { key: 'errors', label: 'E', width: 34, num: true, filter: false, value: (s) => Number(s.errors), html: (s) => issues(s.errors, 'error') },
  { key: 'received', label: 'Received', width: 150, filter: false, time: true, value: (s) => s.received },
];

async function viewHistory() {
  const runs = await api('/api/finish');
  setFinishSummaries(runs);
  setPage('Deployment history & timing', 'kept on the share for the retention window', tool('grid-export', 'download', 'Export grid'));
  setView(`${kpis(runKpis(runs))}<div id="finish-list" class="fill"></div>`);
  const grid = createGrid($('#finish-list'), {
    id: 'history',
    label: 'Deployment history',
    rows: runs,
    key: (s) => s.id,
    cols: historyColumns,
    sort: 'received',
    dir: -1,
    bar: $('#page-filters'),
    chips: [
      { id: 'failed', label: 'Failed', test: (s) => s.result !== 'Success' },
      { id: 'issues', label: 'With warnings or errors', test: (s) => s.warnings > 0 || s.errors > 0 },
    ],
    open: (s) => { location.hash = `#/run/${s.id}`; },
    menu: (s) => [
      { label: 'Open run and log', href: `#/run/${s.id}` },
      { label: 'Open finish summary', run: () => openFinishSummary(s.id) },
      ...(s.earlier || []).map((id, i, all) => ({ label: `Open earlier part ${all.length - i}`, href: `#/run/${id}` })),
      { label: 'Print label', need: 'machines:write', run: () => printLabel(s) },
      { label: 'Copy row', run: () => copyRow(historyColumns, s) },
      '-',
      { label: 'Filter by this computer', run: () => filterPage('history', 'history', 'computer', s.computerName) },
      { label: 'Filter by this sequence', run: () => filterPage('history', 'history', 'sequence', s.taskSequence) },
    ],
    empty: { title: 'No finished deployments kept', text: 'With EventToken in CustomSettings.ini a PC sends its finish summary here. The server keeps it for RDT_FINISH_RETENTION_DAYS.' },
  });
  exportGrid = () => grid.export('rdt-history.csv');
}
