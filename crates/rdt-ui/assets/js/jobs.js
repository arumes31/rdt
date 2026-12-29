'use strict';

// Jobs of the server: what runs at which time, the last results and their logs.
// Classic scripts loaded in order by index.html: they share one global scope.

const weekdays = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const runOutcomes = {
  running: ['Running', 'info'], done: ['Finished', 'ok'], failed: ['Failed', 'error'],
  cancelled: ['Cancelled', 'warn'], interrupted: ['Interrupted', 'error'], missed: ['Missed', 'warn'],
};
const runBadge = (run) => badge(...runOutcomes[run.outcome]);
let jobData = { jobs: [] };

function scheduleText({ schedule }) {
  if (!schedule?.enabled) return 'Off';
  const { every, time, weekday, days } = schedule;
  if (every === 'weekly') return `${weekdays[weekday]}, ${time}`;
  if (every === 'patchDay') return `${days ? `${plural(days, 'day')} after` : 'On'} patch day, ${time}`;
  return `Every day, ${time}`;
}

const jobState = (job) => {
  if (job.active.length) return ['Running', 'info'];
  if (job.waiting) return ['Waiting', 'warn'];
  if (job.problem) return ['Cannot run here', job.schedule?.enabled ? 'error' : 'warn'];
  return job.last ? runOutcomes[job.last.outcome] : ['Not run yet', ''];
};

const jobColumns = [
  { key: 'name', label: 'Job', width: 200, value: (j) => j.name, html: (j) => `<strong>${escapeHtml(j.name)}</strong>` },
  { key: 'schedule', label: 'Schedule', width: 220, value: scheduleText, html: (j) => (j.schedule?.enabled ? escapeHtml(scheduleText(j)) : '<span class="muted">Off</span>') },
  { key: 'next', label: 'Next run', width: 160, filter: false, time: true, value: (j) => j.next ?? 0 },
  { key: 'state', label: 'State', width: 130, value: (j) => jobState(j)[0], html: (j) => badge(...jobState(j)) },
  { key: 'last', label: 'Last run', width: 160, filter: false, time: true, value: (j) => j.last?.started ?? 0 },
  { key: 'text', label: 'Last result', width: 320, value: (j) => j.last?.text ?? '', html: (j) => j.last && `<span class="truncate" title="${escapeHtml(j.last.text)}">${escapeHtml(j.last.text)}</span>` },
];

const jobRecord = (job) => `<div class="site-record"><p>${escapeHtml(job.about)}</p>
  ${job.problem ? banner('warn', job.problem) : ''}<div data-part="now"></div>
  <table class="g mt"><thead><tr><th>Started</th><th>By</th><th>Result</th><th class="num">Took</th><th class="wide">Details</th><th></th></tr></thead><tbody data-part="runs"></tbody></table></div>`;

function drawJobNow(body, job) {
  const part = $('[data-part="now"]', body);
  const html = `${job.waiting ? banner('info', job.waiting) : ''}${job.active.map((run) => runBar(job.id, run)).join('')}`;
  if (part.dataset.html === html) return;
  part.dataset.html = html;
  part.innerHTML = html;
}

async function loadJobRuns(body, job) {
  const mark = `${job.active.map((run) => run.id)} ${job.last?.id}`;
  if (body.dataset.mark === mark) return;
  body.dataset.mark = mark;
  try {
    const runs = await api(`/api/jobs/${enc(job.id)}/runs`);
    $('[data-part="runs"]', body).innerHTML = runs.map((run) => `<tr><td class="mono">${escapeHtml(formatDate(run.started))}</td>
      <td>${run.scheduled ? 'Schedule' : 'By hand'}</td><td>${runBadge(run)}</td>
      <td class="num">${run.finished && run.outcome !== 'missed' ? stepDuration(run.finished - run.started) : ''}</td>
      <td class="wide"><span class="truncate" title="${escapeHtml(run.text)}">${escapeHtml([run.items.join(', '), run.text].filter(Boolean).join(': '))}</span></td>
      <td><button type="button" class="btn" data-action="job-log" data-job="${escapeHtml(job.id)}" data-run="${escapeHtml(run.id)}">Log</button></td></tr>`).join('')
      || '<tr class="none"><td colspan="6">It has not run yet.</td></tr>';
  } catch (error) {
    delete body.dataset.mark;
    showError(error);
  }
}

// The clock of the server reads the time zone it has: "+01:00".
function serverZone({ now, clock }) {
  const minutes = Math.round((Date.parse(`${clock.replace(' ', 'T')}Z`) / 1000 - now) / 60);
  return `${minutes < 0 ? '-' : '+'}${new Date(Math.abs(minutes) * 60000).toISOString().slice(11, 16)}`;
}
const jobsNote = (data) => `Schedules are in the server's local time (UTC${serverZone(data)}), now ${data.clock.slice(0, 16)}`;

async function viewJobs([id]) {
  jobData = await api('/api/jobs');
  if (routeMoved && id) rememberOpen('jobs', id);
  setPage('Jobs', jobsNote(jobData), tool('grid-export', 'download', 'Export grid'));
  setView('<div id="job-list" class="fill"></div>');
  const live = (body, job) => {
    drawJobNow(body, job);
    loadJobRuns(body, job);
  };
  const grid = createGrid($('#job-list'), {
    id: 'jobs',
    label: 'Jobs',
    rows: jobData.jobs,
    key: (j) => j.id,
    cols: jobColumns,
    filters: false,
    record: {
      title: (j) => j.name,
      note: scheduleText,
      actions: (j) => `<button type="button" class="btn" data-need="jobs:write" data-action="job-schedule" data-id="${escapeHtml(j.id)}">Set schedule</button>
        <button type="button" class="btn btn-primary" data-need="jobs:write" data-action="job-run" data-id="${escapeHtml(j.id)}">Run now</button>`,
      html: jobRecord,
      wire: (record, job) => live($('.record-body', record), job),
      live,
    },
    menu: (j) => [
      { label: 'Run now', need: 'jobs:write', run: () => runJob(j) },
      { label: 'Set schedule', need: 'jobs:write', run: () => scheduleForm(j) },
      { label: 'Copy row', run: () => copyRow(jobColumns, j) },
    ],
  });
  exportGrid = () => grid.export('rdt-jobs.csv');
  const busy = () => jobData.jobs.some((job) => job.active.length);
  keepLoading(async () => {
    jobData = await api('/api/jobs');
    grid.update(jobData.jobs);
    $('#page-sub').textContent = jobsNote(jobData);
    return busy();
  }, busy());
}

const jobById = (id) => jobData.jobs.find((job) => job.id === id);

async function runJob(job, button) {
  await withBusy(button, async () => {
    try {
      await api(`/api/jobs/${enc(job.id)}/run`, { method: 'POST' });
      toast(`${job.name} started`);
      rememberOpen('jobs', job.id);
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

function scheduleForm(job) {
  const plan = job.schedule || { enabled: false, every: 'daily', weekday: 0, days: 3, time: '02:00', idle: true, catchUp: true };
  const option = (value, label, chosen) => `<option value="${escapeHtml(value)}" ${chosen ? 'selected' : ''}>${escapeHtml(label)}</option>`;
  openModal(`Schedule: ${job.name}`, `<form id="job-form">
    ${job.problem ? banner('warn', job.problem) : ''}
    <label class="check"><input type="checkbox" name="enabled" ${plan.enabled ? 'checked' : ''}><span>Run at set times</span></label>
    <div class="form-grid">
      <div class="field"><label for="job-every">When</label><select id="job-every" name="every">${option('daily', 'Every day', plan.every === 'daily')}${option('weekly', 'Every week', plan.every === 'weekly')}${option('patchDay', 'After patch day, each month', plan.every === 'patchDay')}</select></div>
      <div class="field"><label for="job-time">Time on the server</label><input type="time" id="job-time" name="time" required value="${escapeHtml(plan.time || '02:00')}"></div>
      <div class="field" data-when="weekly"><label for="job-weekday">Weekday</label><select id="job-weekday" name="weekday">${weekdays.map((name, i) => option(i, name, plan.weekday === i)).join('')}</select></div>
      <div class="field" data-when="patchDay"><label for="job-days">Days after patch day</label><input type="number" id="job-days" name="days" min="0" max="27" required value="${Number(plan.days)}"><span class="hint">Patch day is the second Tuesday of the month.</span></div>
      ${job.settings.map((setting) => `<div class="field"><label for="job-set-${escapeHtml(setting.key)}">${escapeHtml(setting.label)}</label><select id="job-set-${escapeHtml(setting.key)}" data-setting="${escapeHtml(setting.key)}">${setting.choices.map((choice) => option(choice, choice, choice === setting.value)).join('')}</select></div>`).join('')}
    </div>
    <label class="check"><input type="checkbox" name="idle" ${plan.idle ? 'checked' : ''}><span>Wait until no deployment runs<small>Also until no other program holds the share lock</small></span></label>
    <label class="check"><input type="checkbox" name="catchUp" ${plan.catchUp ? 'checked' : ''}><span>Make up for a missed run<small>When the server was off at that time, the job starts with the server</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Save</button></div></form>`);
  const form = $('#job-form');
  const fields = form.elements;
  const show = () => $$('[data-when]', form).forEach((field) => { field.hidden = field.dataset.when !== fields.every.value; });
  fields.every.onchange = show;
  show();
  form.onsubmit = (event) => {
    event.preventDefault();
    const settings = Object.fromEntries($$('[data-setting]', form).map((field) => [field.dataset.setting, field.value]));
    withBusy($('[type="submit"]', form), async () => {
      try {
        const saved = await api(`/api/jobs/${enc(job.id)}`, { method: 'PUT', body: {
          schedule: {
            enabled: fields.enabled.checked,
            every: fields.every.value,
            weekday: Number(fields.weekday.value),
            days: Number(fields.days.value) || 0,
            // Some browsers add the seconds.
            time: fields.time.value.slice(0, 5),
            idle: fields.idle.checked,
            catchUp: fields.catchUp.checked,
          },
          settings,
        } });
        toast(saved.next ? `${job.name}: next run ${formatDate(saved.next)}` : `${job.name} saved, its schedule is off`);
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

async function showRunLog({ job, run }) {
  const title = `Log: ${jobById(job)?.name || job}`;
  openModal(title, `<div id="run-log-state"></div><pre class="code" id="run-log" tabindex="0" aria-label="Log"></pre>
    <div class="modal-foot"><button class="btn" type="button" id="run-log-save">Download</button><button class="btn btn-primary" type="button" data-action="close-modal">Close</button></div>`, true);
  const log = $('#run-log');
  const head = $('#run-log-state');
  $('#run-log-save').onclick = () => saveFile(new Blob([log.textContent], { type: 'text/plain' }), `rdt-${job}-${run.slice(0, 8)}.log`);
  const load = async () => {
    if (!log.isConnected) return;
    let next = 0;
    try {
      const data = await api(`/api/jobs/${enc(job)}/runs/${enc(run)}`, { signal: AbortSignal.timeout(15000) });
      if (!log.isConnected) return;
      head.innerHTML = `<p>${runBadge(data)} ${escapeHtml(data.progress?.text || data.text)}</p>`;
      if (log.textContent !== data.log) {
        // Follow the end, unless somebody scrolled up to read.
        const follow = log.scrollTop + log.clientHeight >= log.scrollHeight - 30;
        log.textContent = data.log;
        if (follow) log.scrollTop = log.scrollHeight;
      }
      if (data.outcome === 'running') next = 2000;
    } catch (error) {
      if (error.name === 'AbortError' || error.status === 401 || !log.isConnected) return;
      head.innerHTML = banner('error', error.message);
      if (error.status !== 404) next = 10000;
    }
    if (next) setTimeout(load, next);
  };
  load();
}
