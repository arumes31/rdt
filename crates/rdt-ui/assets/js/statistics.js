'use strict';

// Statistics: runs per week, durations by sequence and model, slowest steps, repeated failures.
// Classic scripts loaded in order by index.html: they share one global scope.

const statisticsOptions = { days: 90 };
const failureKinds = { application: 'Application', step: 'Step', model: 'Model' };
const failureKey = (f) => `${f.kind}/${f.name}`;
const errorCodes = (f) => f.codes.map((code) => `error ${code}`).join(', ');

// One line of the work queue for something that failed again and again in the last seven days.
function repeatedFailure(f) {
  const title = f.kind === 'model' ? `${f.name}: ${f.failures} of ${plural(f.runs, 'run')} failed in 7 days`
    : `${f.kind === 'step' ? `Step ${f.name}` : f.name} failed ${f.failures} times in 7 days`;
  const detail = [`on ${plural(f.computers, 'PC')}`, errorCodes(f), f.kind !== 'model' && f.models.join(', ')].filter(Boolean).join(' · ');
  return ['warn', title, detail, { label: 'Show runs', href: `#/statistics/${f.kind}/${enc(f.name)}` }];
}

function weeksChart(weeks) {
  const total = (week) => week.ok + week.failed;
  const peak = Math.max(0, ...weeks.map(total));
  if (!peak) return emptyState('No run in this time', 'Deployments with EventToken appear here when they end.');
  const count = weeks.length;
  const date = (week, options) => new Date(week.start * 1000).toLocaleDateString(undefined, { ...options, timeZone: 'UTC' });
  const name = (week) => `Week of ${date(week, { day: 'numeric', month: 'short', year: 'numeric' })}`;
  const top = weeks.findLastIndex((week) => total(week) === peak);
  const step = Math.ceil(count / 8);
  return `<div class="chart weeks">
    <div class="bars">${weeks.map((week, i) => `<div class="day ${i < count / 4 ? 'first' : i >= count * 3 / 4 ? 'last' : ''}" tabindex="0" role="img" aria-label="${name(week)}: ${week.ok} succeeded, ${week.failed} failed" data-tip="${name(week)}: ${week.ok} succeeded, ${week.failed} failed">
      ${i === top ? `<span class="mono">${peak}</span>` : ''}${week.failed ? `<i class="failed" style="flex-grow:${week.failed}"></i>` : ''}${week.ok ? `<i class="ok" style="flex-grow:${week.ok}"></i>` : ''}<i class="rest" style="flex-grow:${peak - total(week)}"></i></div>`).join('')}</div>
    <div class="days mono" aria-hidden="true">${weeks.map((week, i) => `<span>${i % step ? '' : escapeHtml(date(week, { day: 'numeric', month: 'numeric' }))}</span>`).join('')}</div>
    <p class="legend"><span><i class="ok"></i>Success</span><span><i class="failed"></i>Failed</span></p></div>`;
}

const failureColumns = [
  { key: 'name', label: 'What failed', width: 220, value: (f) => f.name, html: (f) => `<strong>${escapeHtml(f.name)}</strong>` },
  { key: 'kind', label: 'Kind', width: 90, value: (f) => failureKinds[f.kind] },
  { key: 'failures', label: 'Failed', width: 60, num: true, filter: false, value: (f) => f.failures, html: (f) => `<span class="error">${f.failures}</span>` },
  { key: 'runs', label: 'Of runs', width: 60, num: true, filter: false, value: (f) => f.runs },
  { key: 'computers', label: 'PCs', width: 50, num: true, filter: false, value: (f) => f.computers },
  { key: 'codes', label: 'Error codes', width: 110, value: (f) => f.codes.join(', '), html: (f) => `<span class="mono">${f.codes.join(', ')}</span>` },
  { key: 'models', label: 'Models', width: 160, value: (f) => f.models.join(', '), html: (f) => `<span class="truncate" title="${escapeHtml(f.models.join(', '))}">${escapeHtml(f.models.join(', '))}</span>` },
  { key: 'last', label: 'Last', width: 150, filter: false, value: (f) => f.last, html: (f) => `<span class="mono">${escapeHtml(formatDate(f.last))}</span>` },
];

const failureRecord = (f) => `${f.failures > f.examples.length ? `<p class="pad muted">The newest ${f.examples.length} of ${f.failures} runs</p>` : ''}
  ${table([['Time'], ['Computer'], ['Site'], ['Sequence'], ['Model'], ['Failed step'], ['Error code', 1], ['Result'], ['Summary']], f.examples.map((run) => `<tr>
    <td class="mono">${escapeHtml(formatDate(run.time))}</td><td><strong>${escapeHtml(run.computer || '—')}</strong></td><td>${escapeHtml(run.site || 'Main')}</td>
    <td>${escapeHtml(run.sequence)}</td><td>${escapeHtml(run.model)}</td><td>${escapeHtml(run.step || '—')}</td><td class="num">${run.code ?? ''}</td>
    <td>${run.success ? badge('Success', 'ok') : badge('Failed', 'error')}</td>
    <td>${run.summary ? `<button type="button" class="btn" data-action="finish-view" data-id="${escapeHtml(run.summary)}" aria-label="Open the finish summary of ${escapeHtml(run.computer)}">Open</button>` : '<span class="muted">No longer kept</span>'}</td></tr>`), 'No runs.')}`;

const duration = (seconds) => `<td class="num">${seconds ? stepDuration(seconds) : '—'}</td>`;
const failedCell = (count) => `<td class="num ${count ? 'error' : 'muted'}">${count}</td>`;
const nameCell = (name) => `<td><span class="truncate" title="${escapeHtml(name)}">${escapeHtml(name || '—')}</span></td>`;
const partTable = (label, rows, none) => table([[label], ['Runs', 1], ['Failed', 1], ['Median', 1], ['1 in 10 over', 1]],
  rows.map((row) => `<tr>${nameCell(row.name)}<td class="num">${row.runs}</td>${failedCell(row.failed)}${duration(row.seconds)}${duration(row.long)}</tr>`), none);

const exportStatistics = (file) => reported(downloadText(`/api/statistics/${file}?days=${statisticsOptions.days}`, `rdt-${file}`));

async function viewStatistics([kind, name]) {
  // A link from the dashboard names one failure of the last days.
  if (name) {
    rememberOpen('statistics', `${kind}/${name}`);
    const memory = gridMemory.get('statistics');
    // The first visit begins with this row: the most frequent failures first, and room for the list above the record.
    if (!memory.sort) Object.assign(memory, { dir: -1, split: 150 });
  }
  const data = await api(`/api/statistics?days=${statisticsOptions.days}`);
  if (!data.enabled) {
    setPage('Statistics');
    setView(emptyState('No statistics on this server', data.reason));
    return;
  }
  const ranges = [7, 30, 90, 365, 730, 1825, 3650].filter((days) => days < data.keepDays).concat(data.keepDays);
  const chosen = ranges.find((days) => days >= data.days) || data.keepDays;
  setPage('Statistics', '', `
    <label class="tool-field">Time <select id="statistics-days">${ranges.map((days) => `<option value="${days}" ${days === chosen ? 'selected' : ''}>${days === data.keepDays ? `All kept records (${days} days)` : `Last ${days} days`}</option>`).join('')}</select></label>
    ${tool('statistics-runs', 'download', 'Export runs')}${tool('statistics-durations', 'download', 'Export durations')}`);
  const ok = data.runs - data.failed;
  setView(`<div class="stats">
    ${kpis([['Runs', data.runs], ['Success', ok], ['Failed', data.failed, data.failed && 'error'], ['Rate', data.runs ? `${Math.round((ok / data.runs) * 100)}%` : '—'],
    ['Median duration', data.seconds ? stepDuration(data.seconds) : '—'], ['1 in 10 over', data.long ? stepDuration(data.long) : '—']])}
    <div class="stats-top">
      ${pane('Runs per week', '', weeksChart(data.weeks), 'data-kind="chart"')}
      ${pane('Repeated failures', '<span class="muted">at least twice</span>', '<div id="failure-list" class="fill"></div>')}
    </div>
    <div class="stats-low">
      ${pane('Duration by sequence and model', '<span class="muted">successful runs</span>', table([['Task sequence'], ['Model'], ['Runs', 1], ['Success', 1], ['Median', 1], ['1 in 10 over', 1]],
    data.sequences.map((row) => `<tr>${nameCell(row.sequence)}${nameCell(row.model)}<td class="num">${row.runs}</td><td class="num">${Math.round(((row.runs - row.failed) / row.runs) * 100)}%</td>${duration(row.seconds)}${duration(row.long)}</tr>`), 'No runs in this time.'))}
      ${pane('Slowest steps', '<a href="#/monitoring">Monitoring</a>', partTable('Step', data.steps, 'No timed steps in this time.'))}
      ${pane('Slowest applications', '<a href="#/applications">Applications</a>', partTable('Application', data.applications, 'No installed applications in this time.'))}
    </div></div>`);
  const grid = createGrid($('#failure-list'), {
    id: 'statistics',
    label: 'Repeated failures',
    rows: data.failures,
    key: failureKey,
    cols: failureColumns,
    sort: 'failures',
    dir: -1,
    bar: $('#page-filters'),
    chips: Object.entries(failureKinds).map(([id, label]) => ({ id, label: `${label}s`, test: (f) => f.kind === id })),
    record: { title: (f) => f.name, note: (f) => failureKinds[f.kind], html: failureRecord },
    empty: { title: 'Nothing failed twice', text: 'An application, a step or a model that fails more than once in this time appears here.' },
  });
  exportGrid = () => grid.export('rdt-failures.csv');
  $('#statistics-days').onchange = (event) => {
    statisticsOptions.days = Number(event.target.value);
    render();
  };
}
