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
  if (d.status === 'Success') return ['Success', 'ok'];
  if (d.status === 'Failed') return ['Failed', 'error'];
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

// The finish page needs the editor token, so it opens from a fetch and not from a link.
async function openFinishSummary(id) {
  const page = window.open('', '_blank');
  if (!page) {
    toast('Allow pop-ups for this site to open the summary.', 'error');
    return;
  }
  page.opener = null;
  try {
    const html = await (await request(`/api/finish/${enc(id)}`)).text();
    page.document.open();
    page.document.write(html);
    page.document.close();
  } catch (error) {
    page.close();
    if (error.status !== 401) toast(error.status === 404 ? 'The summary is no longer kept.' : error.message, 'error');
  }
}

const liveColumns = [
  { key: 'computer', label: 'Computer', width: 130, value: (d) => d.computerName, html: (d) => `<strong>${escapeHtml(d.computerName || '—')}</strong>` },
  { key: 'site', label: 'Site', width: 100, value: (d) => d.site, html: (d) => (d.site ? escapeHtml(d.site) : '<span class="muted">Main</span>') },
  { key: 'sequence', label: 'Sequence', width: 110, value: (d) => d.taskSequence },
  { key: 'status', label: 'Status', width: 116, value: (d) => deploymentStatus(d)[0], html: (d) => badge(...deploymentStatus(d)) },
  { key: 'stepName', label: 'Current step', width: 190, value: (d) => d.stepName, html: (d) => d.stepName && `<span class="truncate" title="${escapeHtml(d.stepName)}">${escapeHtml(d.stepName)}</span>` },
  { key: 'step', label: 'Step', width: 60, num: true, filter: false, value: (d) => d.currentStep, html: (d) => (d.totalSteps ? `${d.currentStep}/${d.totalSteps}` : '—') },
  { key: 'percent', label: 'Progress', width: 136, filter: false, value: (d) => d.percent,
    html: (d) => `<span class="progress"><span class="meter ${deploymentStatus(d)[1]}" role="progressbar" aria-label="Progress of ${escapeHtml(d.computerName)}" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${d.percent}"><span style="width:${Number(d.percent)}%"></span></span><span class="mono">${d.percent}%</span></span>` },
  { key: 'elapsed', label: 'Elapsed', width: 76, num: true, filter: false, value: (d) => Math.round(elapsed(d)), html: (d) => stepDuration(elapsed(d)) },
  { key: 'warnings', label: 'W', width: 34, num: true, filter: false, value: (d) => d.warnings, html: (d) => issues(d.warnings, 'warn') },
  { key: 'errors', label: 'E', width: 34, num: true, filter: false, value: (d) => d.errors, html: (d) => issues(d.errors, 'error') },
  { key: 'model', label: 'Model', width: 130, value: (d) => d.model, html: (d) => d.model && `<span class="mono truncate" title="${escapeHtml(d.model)}">${escapeHtml(d.model)}</span>` },
  { key: 'lastSeen', label: 'Contact', width: 80, num: true, filter: false, value: (d) => d.lastSeen, html: (d) => `<span title="${escapeHtml(formatDate(d.lastSeen))}">${escapeHtml(formatTime(d.lastSeen))}</span>` },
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
    toast(error.message, 'error');
  }
}

const canViewScreen = (d) => Boolean(d.site) && d.status !== 'Success';

// The PC sends its screen only while this dialog asks for it. View only.
function viewScreen(d) {
  const name = d.computerName || d.id;
  openModal(`Screen of ${name}`, `<p id="screen-state" class="muted" role="status">Asking the PC. This takes a few seconds.</p>
    <img id="screen-picture" class="screen" alt="Current screen of ${escapeHtml(name)}" hidden>
    <p class="hint">View only. The person at the PC sees a note while you look.</p>`, true);
  $('#modal .modal-card').classList.add('huge');
  const picture = $('#screen-picture');
  const text = $('#screen-state');
  const started = Date.now();
  let have = 0;
  const look = async () => {
    if (!picture.isConnected) return;
    try {
      const answer = await api(`/api/monitoring/${enc(d.id)}/screen?have=${have}`, { signal: AbortSignal.timeout(15000) });
      if (!picture.isConnected) return;
      if (answer.picture) {
        picture.src = answer.picture;
        picture.hidden = false;
        have = answer.number;
      }
      const silent = answer.age === null ? (Date.now() - started) / 1000 : answer.age;
      text.textContent = !answer.online ? `The agent at ${d.site} is not connected.`
        : answer.note === 'locked' ? 'The PC shows the sign-in or lock screen, which cannot be sent.'
          : silent > 15 ? 'No picture from the PC. It restarts, Windows Setup runs, or its progress screen is closed.'
            : have ? `Live from ${d.site}` : 'Asking the PC. This takes a few seconds.';
    } catch (error) {
      if (!picture.isConnected) return;
      text.textContent = error.message;
    }
    setTimeout(look, 1000);
  };
  look();
}

function liveMenu(d) {
  const summary = d.authenticated && finishByUid.get(d.id);
  return [
    { label: 'Show event log', run: () => { rememberOpen('monitoring', d.id); currentRoute().name === 'monitoring' ? render() : location.hash = '#/monitoring'; } },
    ...(summary ? [{ label: 'Open finish summary', run: () => openFinishSummary(summary) }] : []),
    ...(canViewScreen(d) ? [{ label: 'View screen', need: 'read', run: () => viewScreen(d) }] : []),
    { label: 'Open machine record', run: () => openMachineOf(d) },
    { label: 'Copy row', run: () => copyRow(liveColumns, d) },
    '-',
    ...(d.taskSequence ? [{ label: 'Filter by this sequence', run: () => filterPage('monitoring', 'monitoring', 'sequence', d.taskSequence) }] : []),
    ...(d.model ? [{ label: 'Filter by this model', run: () => filterPage('monitoring', 'monitoring', 'model', d.model) }] : []),
    '-',
    { label: 'Simulate rules', need: 'read', run: () => openSimulator({ Model: d.model, MacAddress001: d.macAddress }) },
    { label: 'Dismiss from monitoring', danger: true, need: 'any', run: async () => {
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

// Calls `draw(runsChanged)` after every answer until another page opens. `state.live` holds the
// deployments, `finishSummaries` the kept runs.
async function watchDeployments(draw, fail) {
  const page = pageLoad.signal;
  let finished;
  let polls = 0;
  let failures = 0;
  async function poll() {
    if (page.aborted) return;
    try {
      state.live = await api('/api/monitoring', { signal: AbortSignal.timeout(15000) });
      if (page.aborted) return;
      // A summary arrives just after its deployment ends: list them again then, every fifth poll
      // while a deployment that ended in the last two minutes has none yet, and every twentieth
      // poll anyway (a summary can arrive while its last progress report was lost).
      const ended = state.live.filter((d) => d.status !== 'Running').length;
      const waiting = state.live.some((d) => d.authenticated && d.status !== 'Running' && Date.now() / 1000 - d.lastSeen < 120 &&
        !finishByUid.has(d.id));
      let changed = false;
      if (ended !== finished || ++polls % (waiting ? 5 : 20) === 0) {
        const summaries = await api('/api/finish', { signal: AbortSignal.timeout(15000) });
        if (page.aborted) return;
        changed = finished === undefined || JSON.stringify(summaries) !== JSON.stringify(finishSummaries);
        setFinishSummaries(summaries);
        finished = ended;
      }
      failures = 0;
      fail('');
      draw(changed);
      updateTree();
    } catch (error) {
      if (page.aborted || error.status === 401) return;
      failures = Math.min(failures + 1, 4);
      fail(`${error.message} · Last results may be stale. Retrying in ${3 * 2 ** failures} s.`);
    }
    setTimeout(poll, 3000 * 2 ** failures);
  }
  await poll();
}

const showPollError = (message) => {
  const target = $('#monitor-error');
  if (target) target.innerHTML = message ? banner('warn', message) : '';
};

const eventLog = (d) => d.events.slice().reverse()
  .map((e) => `<li><time class="mono">${escapeHtml(formatTime(e.time))}</time><span>${escapeHtml(e.message)}</span></li>`).join('');

const facts = (rows) => `<dl class="facts">${rows.map(([name, value]) => `<dt>${escapeHtml(name)}</dt><dd>${value || '<span class="muted">—</span>'}</dd>`).join('')}</dl>`;

function liveRecord(d) {
  const summary = d.authenticated && finishByUid.get(d.id);
  const running = d.status === 'Running' && !d.rebootPending;
  return `<div class="record-cols">${facts([
    ['Status', badge(...deploymentStatus(d))],
    ['Reports', d.authenticated ? badge('Authenticated', 'ok') : badge('Legacy · unverified', 'warn')],
    ['Site', d.site && `<a href="#/sites">${escapeHtml(d.site)}</a>`],
    ...(canViewScreen(d) && isAdmin() ? [['Screen', `<button type="button" class="btn" data-action="screen-view" data-id="${escapeHtml(d.id)}">View screen</button>`]] : []),
    ['Current step', escapeHtml(d.stepName)],
    ['In this step', d.stepName && `<span class="mono">${stepDuration((running ? Date.now() / 1000 : d.lastSeen) - (d.stepStarted || d.started))}</span>`],
    ['Task sequence', escapeHtml(d.taskSequence)],
    ['Model', escapeHtml(d.model)],
    ['MAC address', d.macAddress && `<span class="mono">${escapeHtml(d.macAddress)}</span>`],
    ['Started', escapeHtml(formatDate(d.started))],
    ['Last contact', escapeHtml(formatDate(d.lastSeen))],
    ['ID', `<span class="mono">${escapeHtml(d.id)}</span>`],
    ...(summary ? [['Summary', `<button type="button" class="btn" data-action="finish-view" data-id="${escapeHtml(summary)}">Open finish summary</button>`]] : []),
  ])}<ol class="event-log" aria-label="Event log, newest first">${eventLog(d)}</ol></div>`;
}

async function viewMonitoring([id]) {
  if (id) rememberOpen('monitoring', id);
  setPage('Monitoring', 'refreshed every 3 seconds', `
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
    ],
    menu: liveMenu,
    record: {
      title: (d) => d.computerName || d.id,
      note: (d) => d.taskSequence,
      html: liveRecord,
      live: (body, d) => {
        const next = liveRecord(d);
        // Not while someone marks a line of the log to copy it.
        if (body.dataset.html === next || body.contains(document.activeElement) || !getSelection().isCollapsed) return;
        const top = $('.event-log', body).scrollTop;
        body.innerHTML = next;
        body.dataset.html = next;
        $('.event-log', body).scrollTop = top;
      },
    },
    empty: {
      title: 'No deployments reporting',
      text: `Set EventService=${location.origin}${base.replace(/\/$/, '')} in CustomSettings.ini. For authenticated reporting, configure EventToken and RDT_EVENT_TOKEN.`,
      action: isAdmin() ? '<a class="btn btn-primary" href="#/settings">Edit settings</a>' : '',
    },
  });
  exportGrid = () => grid.export('rdt-deployments.csv');
  $('#monitor-minutes').onchange = (event) => { monitorOptions.minutes = Number(event.target.value); grid.draw(); updateTree(); };
  await watchDeployments(() => grid.update(state.live), showPollError);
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
  { key: 'site', label: 'Site', width: 100, value: (s) => s.site, html: (s) => (s.site ? escapeHtml(s.site) : '<span class="muted">Main</span>') },
  { key: 'sequence', label: 'Task sequence', width: 170, value: (s) => s.taskSequence },
  { key: 'os', label: 'Operating system', width: 170, value: (s) => s.operatingSystem },
  { key: 'result', label: 'Result', width: 90, value: (s) => (s.result === 'Success' ? 'Success' : 'Failed'), html: (s) => (s.result === 'Success' ? badge('Success', 'ok') : badge('Failed', 'error')) },
  { key: 'duration', label: 'Duration', width: 80, num: true, filter: false, value: (s) => Number(s.activeSeconds) || 0, html: (s) => (Number(s.activeSeconds) > 0 ? stepDuration(Number(s.activeSeconds)) : '—') },
  { key: 'timing', label: 'Timing', width: 300, value: (s) => s.timingBreakdown || (s.topStep?.name ? `Slowest: ${s.topStep.name} (${stepDuration(s.topStep.seconds)})` : '') },
  { key: 'warnings', label: 'W', width: 34, num: true, filter: false, value: (s) => Number(s.warnings), html: (s) => issues(s.warnings, 'warn') },
  { key: 'errors', label: 'E', width: 34, num: true, filter: false, value: (s) => Number(s.errors), html: (s) => issues(s.errors, 'error') },
  { key: 'received', label: 'Received', width: 150, filter: false, value: (s) => s.received, html: (s) => `<span class="mono">${escapeHtml(formatDate(s.received))}</span>` },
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
    open: (s) => openFinishSummary(s.id),
    menu: (s) => [
      { label: 'Open finish summary', run: () => openFinishSummary(s.id) },
      { label: 'Copy row', run: () => copyRow(historyColumns, s) },
      '-',
      { label: 'Filter by this computer', run: () => filterPage('history', 'history', 'computer', s.computerName) },
      { label: 'Filter by this sequence', run: () => filterPage('history', 'history', 'sequence', s.taskSequence) },
    ],
    empty: { title: 'No finished deployments kept', text: 'With EventToken in CustomSettings.ini a PC sends its finish summary here. The server keeps it for RDT_FINISH_RETENTION_DAYS.' },
  });
  exportGrid = () => grid.export('rdt-history.csv');
}
