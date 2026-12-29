'use strict';

// One finished run: its steps, its log and its hardware, the support bundle and the AI draft.
// Also the hardware of all deployed PCs.
// Classic scripts loaded in order by index.html: they share one global scope.

const LOG_LINE = 18; // Height of a line in pixels, as in app.css.
const LOG_WIDTH = 4000; // Longer lines are cut on screen. The download has all of them.
const logLevels = [['e', 'Errors'], ['w', 'Warnings'], ['i', 'Info'], ['d', 'Debug']];
const stepStates = { done: ['Done', 'ok'], failed: ['Failed', 'error'], running: ['Interrupted', 'error'], skipped: ['Skipped', ''] };

const plainId = (id) => String(id || '').replace(/[{}]/g, '').toLowerCase();

// The QR code on a failure screen knows only the ID of the deployment. '' when nothing is kept about it.
async function findRun(id) {
  if (/^[0-9a-f]{32}$/.test(id)) return id;
  const run = (await api('/api/finish')).find((s) => s.uniqueId && plainId(s.uniqueId) === plainId(id));
  if (run) return run.id;
  // Its summary is still on the way, or it never sent one.
  const live = (await api('/api/monitoring')).find((d) => plainId(d.id.replace(/^verified:/, '')) === plainId(id));
  if (!live) return '';
  location.replace(`#/monitoring/${enc(live.id)}`);
  return null;
}

const gigabytes = (megabytes) => (megabytes ? `${(megabytes / 1024).toFixed(megabytes % 1024 ? 1 : 0)} GB` : '');
const joined = (list) => list.filter(Boolean).join(', ');
// A PC chooses what it sends, and an older server hands it on as it is.
const listOf = (value) => (Array.isArray(value) ? value.filter(Boolean) : []);
const diskText = (disk) => joined([disk.Model, disk.SizeGB && `${disk.SizeGB} GB`, disk.Bus, disk.Media, disk.Health !== 'Healthy' && disk.Health]);
const batteryText = (battery) => (!battery ? '' : battery.HealthPercent ? `${battery.HealthPercent}% of the original capacity` : 'Present');

const hardwareRows = (h) => [
  ['Model', escapeHtml(joined([h.Manufacturer, h.Model]))],
  ['Serial number', h.SerialNumber && `<span class="mono">${escapeHtml(h.SerialNumber)}</span>`],
  ['Asset tag', escapeHtml(h.AssetTag)],
  ['Firmware', escapeHtml(joined([h.FirmwareVersion, h.FirmwareDate, h.FirmwareType]))],
  ['Secure Boot', escapeHtml(h.SecureBoot)],
  ['TPM', escapeHtml(h.Tpm)],
  ['Processor', escapeHtml(joined([h.Processor, h.Cores && plural(h.Cores, 'core')]))],
  ['Memory', escapeHtml(joined([gigabytes(h.MemoryMB), listOf(h.MemoryModules).length && plural(h.MemoryModules.length, 'module')]))],
  ['Disks', listOf(h.Disks).map((disk) => escapeHtml(diskText(disk))).join('<br>')],
  ['Network', listOf(h.Network).map((n) => `${escapeHtml(n.Name)} <span class="mono">${escapeHtml(n.Mac)}</span>`).join('<br>')],
  ['Battery', escapeHtml(batteryText(h.Battery))],
];

async function viewRun([id, line]) {
  const known = await findRun(id || '');
  if (known === null) return;
  if (!known) {
    setPage('Deployment run', id || '');
    return setView(emptyState('Nothing is kept about this deployment', 'Its summary is older than RDT_FINISH_RETENTION_DAYS, or the PC never reached this server.', '<a class="btn" href="#/history">Deployment history</a>'));
  }
  const run = await api(`/api/finish/${enc(known)}/details`);
  const { summary } = run;
  const failed = summary.Result !== 'Success';
  const name = summary.ComputerName || 'Deployment';
  setPage(`${name}, ${failed ? 'failed' : 'finished'} run`, `${summary.TaskSequence || ''} · ${formatDate(run.received)}`, [
    tool('run-summary', 'eye', 'Finish summary'),
    tool('run-log', 'download', 'Download log'),
    can('settings:read') ? tool('run-bundle', 'box', 'Support bundle') : '',
    can('settings:write') && failed ? tool('run-ai', 'search', 'Draft a cause (AI)') : '',
  ].join(''));
  setView(`<div class="run">
    <div class="run-side">
      ${pane('This run', failed ? badge('Failed', 'error') : badge('Success', 'ok'), facts([
        ...(failed ? [['Reason', escapeHtml(summary.Message)], ['Exit code', escapeHtml(summary.ExitCode)]] : []),
        ['Site', escapeHtml(summary.Site)],
        ['Operating system', escapeHtml(summary.OperatingSystem)],
        ['Started', escapeHtml(summary.Started)],
        ['Deployment time', Number(summary.ActiveSeconds) > 0 && stepDuration(Number(summary.ActiveSeconds))],
        ['Warnings, errors', `${escapeHtml(summary.Warnings ?? 0)}, ${escapeHtml(summary.Errors ?? 0)}`],
      ].filter(([, value]) => value)))}
      ${pane('Steps', `<span class="muted">${run.steps.length}</span>`, `<ol class="run-steps">${run.steps.map(runStepRow).join('') || '<li class="muted">The PC reported no steps.</li>'}</ol>`)}
      ${summary.Hardware ? pane('Hardware', '', facts(hardwareRows(summary.Hardware).filter(([, value]) => value))) : ''}
    </div>
    <section class="pane" id="run-viewer" aria-label="Deployment log"></section></div>`);
  openRun = run;
  const viewer = logViewer($('#run-viewer'), run);
  $('.run-steps').onclick = (event) => {
    const button = event.target.closest('[data-step]');
    if (button) viewer.step(Number(button.dataset.step), button.dataset.go === 'problem');
  };
  const wanted = /^L(\d+)$/.exec(line || '');
  if (wanted) viewer.go(Number(wanted[1]) - 1);
  else if (failed) viewer.problem(-1); // The last error is the one that stopped it.
}

let openRun = null; // The run the buttons of the page work on.

function runStepRow(step, index) {
  const [word, kind] = stepStates[step.status] || ['Not run', ''];
  const problems = step.errors || step.warnings;
  return `<li data-row="${index}"><button type="button" class="open" data-step="${index}" ${step.first === null ? 'disabled title="The log has no lines of this step"' : ''}><span translate="no">${escapeHtml(step.name)}${step.group ? ` <span class="muted">${escapeHtml(step.group)}</span>` : ''}</span></button>
    ${problems && step.first !== null ? `<button type="button" class="link ${step.errors ? 'error' : 'warn'}" data-step="${index}" data-go="problem">${step.errors ? plural(step.errors, 'error') : plural(step.warnings, 'warning')}</button>` : ''}
    ${kind ? badge(word, kind) : `<span class="muted">${word}</span>`}<span class="mono muted">${step.seconds ? stepDuration(step.seconds) : ''}</span></li>`;
}

// ----- log viewer -----------------------------------------------------------------
// Only the lines in sight are in the page, so a log of many thousand lines scrolls as fast as a short one.

function logViewer(host, run) {
  const lines = run.log.split('\n');
  if (lines.length > 1 && !lines.at(-1)) lines.pop();
  const { levels, steps } = run;
  const stepOf = new Int32Array(lines.length).fill(-1);
  steps.forEach((step, i) => { if (step.first !== null) stepOf.fill(i, step.first, step.last + 1); });
  // Not the lines a message goes on with: they have its level, but are no problem of their own.
  const isProblem = (at, kind) => levels[at] === kind && / \[(ERROR|WARN)\] /.test(lines[at].slice(0, 40));
  const problems = lines.map((_, at) => at).filter((at) => isProblem(at, 'e'));
  const shows = new Set(logLevels.map(([level]) => level));
  let onlyStep = -1;
  let query = '';
  let onlyHits = false;
  let shown = [];
  let hits = [];
  let marked = -1;
  let back = -1;

  host.innerHTML = `<header class="log-bar">
      ${logLevels.map(([level, label]) => `<button type="button" class="chip" data-level="${level}" aria-pressed="true">${label}</button>`).join('')}
      <select id="log-step" aria-label="Show one step only"><option value="-1">All steps</option>${steps.map((step, i) => (step.first === null ? '' : `<option value="${i}" translate="no">${escapeHtml(step.name)}</option>`)).join('')}</select>
      <input type="search" id="log-query" placeholder="Search the log" aria-label="Search the log" autocomplete="off" spellcheck="false">
      <span id="log-hits" class="mono muted" role="status"></span>
      <button type="button" class="icon-btn" data-log="previous" title="Previous match" aria-label="Previous match">${icon('up', 13)}</button>
      <button type="button" class="icon-btn" data-log="next" title="Next match" aria-label="Next match">${icon('down', 13)}</button>
      <label class="check"><input type="checkbox" id="log-only"><span>Matches only</span></label>
      <span class="grow"></span>
      <button type="button" class="btn" data-log="back" hidden></button>
      <button type="button" class="btn" data-log="problem" ${problems.length ? '' : 'disabled'}>Next error</button></header>
    <div class="log-scroll" tabindex="0" role="region" aria-label="Lines of the log"><div class="log-size"><div class="log-lines"></div></div></div>`;
  const scroll = $('.log-scroll', host);
  const size = $('.log-size', host);
  const body = $('.log-lines', host);
  const longest = lines.reduce((most, text) => Math.max(most, text.length), 0);
  // Tabs are wider than one character: a little more room does no harm.
  size.style.minWidth = `calc(${Math.min(longest, LOG_WIDTH) + 12}ch + 210px)`;

  const text = (at) => {
    const raw = lines[at].replace(/\r$/, '');
    return raw.length > LOG_WIDTH ? `${raw.slice(0, LOG_WIDTH)} ... ${raw.length - LOG_WIDTH} more characters` : raw;
  };
  function lineHtml(at) {
    const line = text(at);
    let html = '';
    let from = 0;
    if (query) {
      const lower = line.toLowerCase();
      for (let hit = lower.indexOf(query); hit >= 0; hit = lower.indexOf(query, from)) {
        html += `${escapeHtml(line.slice(from, hit))}<mark>${escapeHtml(line.slice(hit, hit + query.length))}</mark>`;
        from = hit + query.length;
      }
    }
    html += escapeHtml(line.slice(from));
    const step = stepOf[at];
    const named = step >= 0 && (at === steps[step].first || isProblem(at, 'e') || isProblem(at, 'w'));
    return `<div class="log-line ${levels[at]} ${at === marked ? 'on' : ''}" data-at="${at}"><a href="#/run/${enc(run.id)}/L${at + 1}" data-log="mark" title="Link to this line">${at + 1}</a>
      <span class="log-step">${named ? `<button type="button" data-log="step" title="Go to the begin of the step ${escapeHtml(steps[step].name)}"><span translate="no">${escapeHtml(steps[step].name)}</span></button>` : ''}</span><span class="text">${html || ' '}</span></div>`;
  }

  let from = -1, to = -1;
  function draw(force = false) {
    const first = Math.max(0, Math.floor(scroll.scrollTop / LOG_LINE) - 20);
    const last = Math.min(shown.length, Math.ceil((scroll.scrollTop + scroll.clientHeight) / LOG_LINE) + 20);
    if (!force && first === from && last === to) return;
    [from, to] = [first, last];
    body.style.transform = `translateY(${first * LOG_LINE}px)`;
    body.innerHTML = shown.slice(first, last).map(lineHtml).join('') || '<p class="pad muted">No line matches.</p>';
  }

  function filter() {
    const top = shown[Math.floor(scroll.scrollTop / LOG_LINE)] ?? 0;
    shown = [];
    hits = [];
    for (let at = 0; at < lines.length; at++) {
      if (!shows.has(levels[at]) || (onlyStep >= 0 && stepOf[at] !== onlyStep)) continue;
      const hit = query && lines[at].toLowerCase().includes(query);
      if (onlyHits && query && !hit) continue;
      if (hit) hits.push(at);
      shown.push(at);
    }
    size.style.height = `${Math.max(1, shown.length) * LOG_LINE}px`;
    // The old lines would hold the scroll area at its old size.
    body.style.transform = '';
    body.replaceChildren();
    // What was at the top stays there, or the next line that is still shown.
    const next = shown.findIndex((at) => at >= top);
    scroll.scrollTop = (next < 0 ? shown.length : next) * LOG_LINE;
    $('#log-hits', host).textContent = query ? `${hits.length} ${hits.length === 1 ? 'match' : 'matches'}` : '';
    draw(true);
  }

  function clear() {
    onlyStep = -1;
    onlyHits = false;
    $('#log-step', host).value = '-1';
    $('#log-only', host).checked = false;
    logLevels.forEach(([level]) => shows.add(level));
    $$('[data-level]', host).forEach((chip) => chip.setAttribute('aria-pressed', 'true'));
    filter();
  }

  // Show a line in the middle and mark it. A filter that hides it is taken off.
  function go(at) {
    if (at < 0 || at >= lines.length) return;
    if (!shown.includes(at)) clear();
    marked = at;
    scroll.scrollTop = Math.max(0, shown.indexOf(at) * LOG_LINE - scroll.clientHeight / 2);
    draw(true);
    // The address names the line, without a new entry for each one in the history of the browser.
    history.replaceState(null, '', `#/run/${enc(run.id)}/L${at + 1}`);
    renderedHash = location.hash;
    showStep(stepOf[at]);
  }

  function showStep(index) {
    $$('.run-steps [data-row]').forEach((row) => row.classList.toggle('on', Number(row.dataset.row) === index));
    $(`.run-steps [data-row="${index}"]`)?.scrollIntoView({ block: 'nearest' });
  }

  function remember(at) {
    back = at;
    const button = $('[data-log="back"]', host);
    button.hidden = at < 0;
    button.textContent = `Back to line ${at + 1}`;
  }

  // The next line of `list` after the marked one, or the first again.
  const after = (list, direction) => (direction > 0 ? list.find((at) => at > marked) ?? list[0] : list.findLast((at) => at < marked) ?? list.at(-1));
  const problem = (direction) => { if (problems.length) go(after(problems, direction)); };

  let timer;
  $('#log-query', host).oninput = (event) => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      query = event.target.value.trim().toLowerCase();
      filter();
    }, 150);
  };
  $('#log-query', host).onkeydown = (event) => {
    if (event.key !== 'Enter' || !hits.length) return;
    event.preventDefault();
    go(after(hits, event.shiftKey ? -1 : 1));
  };
  $('#log-only', host).onchange = (event) => { onlyHits = event.target.checked; filter(); };
  $('#log-step', host).onchange = (event) => {
    onlyStep = Number(event.target.value);
    scroll.scrollTop = 0;
    filter();
    showStep(onlyStep);
  };
  host.onclick = (event) => {
    const chip = event.target.closest('[data-level]');
    if (chip) {
      const { level } = chip.dataset;
      shows.has(level) ? shows.delete(level) : shows.add(level);
      chip.setAttribute('aria-pressed', String(shows.has(level)));
      return filter();
    }
    const control = event.target.closest('[data-log]');
    if (!control) return;
    const at = Number(control.closest('[data-at]')?.dataset.at);
    switch (control.dataset.log) {
      case 'mark': event.preventDefault(); go(at); break;
      case 'step': remember(at); go(steps[stepOf[at]].first); break;
      case 'back': { const line = back; remember(-1); go(line); break; }
      case 'problem': problem(1); break;
      case 'next': if (hits.length) go(after(hits, 1)); break;
      case 'previous': if (hits.length) go(after(hits, -1)); break;
    }
  };
  let waiting = false;
  scroll.addEventListener('scroll', () => {
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(() => { waiting = false; draw(); });
  }, { passive: true });
  new ResizeObserver(() => draw()).observe(scroll);
  filter();

  return {
    go,
    problem,
    // To the begin of a step, or to its next error or warning.
    step(index, toProblem) {
      const step = steps[index];
      if (step.first === null) return;
      if (!toProblem) return go(step.first);
      const kind = step.errors ? 'e' : 'w';
      const list = [];
      for (let at = step.first; at <= step.last; at++) if (stepOf[at] === index && isProblem(at, kind)) list.push(at);
      if (list.length) go(after(list, 1));
    },
  };
}

// ----- what the buttons of the page do ---------------------------------------------

const runFile = (kind, ending) => `rdt-${kind}-${String(openRun.summary.ComputerName || 'pc').replace(/[^A-Za-z0-9-]/g, '_')}-${new Date(openRun.received * 1000).toISOString().slice(0, 10)}.${ending}`;

const downloadRunLog = () => saveFile(new Blob([openRun.log], { type: 'text/plain' }), runFile('log', 'log'));

async function downloadBundle(button) {
  await withBusy(button, async () => {
    try {
      await downloadText(`/api/finish/${enc(openRun.id)}/bundle`, runFile('support', 'zip'));
      toast('Support bundle saved. REMOVED.txt lists what was taken out: names and addresses are still in it.');
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

// First what would leave the server, to the letter. Only this button sends it.
async function draftCause(button) {
  const run = openRun;
  await withBusy(button, async () => {
    try {
      const preview = await api(`/api/finish/${enc(run.id)}/ai`);
      const sent = JSON.parse(preview.body);
      openModal('Draft a cause with AI', `<p>This leaves the server when you send it, and nothing else. It goes to <b class="mono">${escapeHtml(preview.address)}</b>, model <b class="mono">${escapeHtml(preview.model)}</b>.</p>
        <p class="hint">${preview.removed ? `${plural(preview.removed, 'secret')} taken out.` : 'No secrets were found.'} The name and serial number of the PC are replaced. Read it: other names and addresses can be in the log.</p>
        <pre class="code ai-request" tabindex="0" aria-label="Facts and log excerpt">${escapeHtml(sent.messages[0].content)}</pre>
        <details><summary>Instructions for the model</summary><pre class="code">${escapeHtml(sent.system)}</pre></details>
        <details><summary>The whole request as it is sent</summary><pre class="code" id="ai-body">${escapeHtml(preview.body)}</pre></details>
        <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="button" id="ai-send">Send</button></div>`, true);
      const send = $('#ai-send');
      send.onclick = () => withBusy(send, async () => {
        send.textContent = 'Waiting for the answer';
        try {
          const answer = await api(`/api/finish/${enc(run.id)}/ai`, { method: 'POST', body: { request: preview.request } });
          if (!send.isConnected) return;
          openModal('Draft: possible cause', `${banner('warn', 'Draft by a language model. It can be wrong: check it against the log before you act on it.')}
            <div class="ai-answer">${escapeHtml(answer.text)}</div><p class="hint">Model ${escapeHtml(answer.model)}. The answer is not saved.</p>
            <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button><button class="btn btn-primary" type="button" id="ai-copy">Copy</button></div>`, true);
          $('#ai-copy').onclick = () => copyText(`Draft by ${answer.model}, not verified:\n${answer.text}`, 'Draft copied');
        } catch (error) {
          send.textContent = 'Send';
          toast(error.message, 'error');
        }
      });
      send.focus();
    } catch (error) {
      showError(error);
    }
  });
}

// ----- hardware of all PCs ----------------------------------------------------------

const hardwareColumns = [
  { key: 'computer', label: 'Computer', width: 130, value: (p) => p.computerName, html: (p) => `<strong>${escapeHtml(p.computerName || '—')}</strong>` },
  { key: 'site', label: 'Site', width: 100, value: (p) => p.site, html: (p) => (p.site ? escapeHtml(p.site) : '<span class="muted">Main</span>') },
  { key: 'manufacturer', label: 'Manufacturer', width: 110, value: (p) => p.hardware.Manufacturer },
  { key: 'model', label: 'Model', width: 140, value: (p) => p.hardware.Model },
  { key: 'serial', label: 'Serial number', width: 110, value: (p) => p.hardware.SerialNumber },
  { key: 'asset', label: 'Asset tag', width: 90, value: (p) => p.hardware.AssetTag },
  { key: 'firmware', label: 'Firmware', width: 130, value: (p) => joined([p.hardware.FirmwareVersion, p.hardware.FirmwareDate]) },
  { key: 'secureBoot', label: 'Secure Boot', width: 90, value: (p) => p.hardware.SecureBoot },
  { key: 'tpm', label: 'TPM', width: 80, value: (p) => p.hardware.Tpm },
  { key: 'processor', label: 'Processor', width: 190, value: (p) => p.hardware.Processor },
  { key: 'memory', label: 'Memory (GB)', width: 90, num: true, filter: false, value: (p) => Math.round((p.hardware.MemoryMB || 0) / 102.4) / 10 },
  { key: 'disks', label: 'Disks', width: 220, value: (p) => listOf(p.hardware.Disks).map(diskText).join('; ') },
  { key: 'network', label: 'MAC addresses', width: 200, value: (p) => listOf(p.hardware.Network).map((n) => n.Mac).filter(Boolean).join('; ') },
  { key: 'battery', label: 'Battery %', width: 76, num: true, filter: false, value: (p) => p.hardware.Battery?.HealthPercent ?? '' },
  { key: 'received', label: 'As of', width: 150, filter: false, time: true, value: (p) => p.received },
];

async function viewHardware() {
  const list = await api('/api/hardware');
  setPage('Hardware', 'of each PC at its newest kept deployment', tool('grid-export', 'download', 'Export as CSV'));
  setView('<div id="hardware-list" class="fill"></div>');
  const grid = createGrid($('#hardware-list'), {
    id: 'hardware',
    label: 'Hardware of deployed PCs',
    rows: list,
    key: (p) => p.id,
    cols: hardwareColumns,
    bar: $('#page-filters'),
    chips: [
      { id: 'boot', label: 'Secure Boot off', test: (p) => p.hardware.SecureBoot !== 'On' },
      { id: 'tpm', label: 'No TPM 2.0', test: (p) => p.hardware.Tpm !== '2.0' },
      { id: 'battery', label: 'Battery below 70%', test: (p) => p.hardware.Battery?.HealthPercent < 70 },
    ],
    open: (p) => { location.hash = `#/run/${p.id}`; },
    menu: (p) => [
      { label: 'Open run and log', href: `#/run/${p.id}` },
      { label: 'Open machine record', run: () => openMachineOf({ computerName: p.computerName, macAddress: listOf(p.hardware.Network)[0]?.Mac }) },
      { label: 'Copy row', run: () => copyRow(hardwareColumns, p) },
    ],
    empty: { title: 'No hardware known yet', text: 'PCs with an EventToken in the rules send it with their finish summary. It is deleted together with the summary.' },
  });
  exportGrid = () => grid.export('rdt-hardware.csv');
}
