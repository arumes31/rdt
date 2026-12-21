'use strict';

let monitorTimer;
let monitorGeneration = 0;
let finishSummaries = [];
let finishByUid = new Map();
const monitorOptions = { filter: 'all', order: 'computer', minutes: 10 };

function setFinishSummaries(list) {
  finishSummaries = list;
  finishByUid = new Map();
  for (const s of list) {
    if (s.uniqueId) finishByUid.set('verified:' + s.uniqueId, s.id);
  }
}

function deploymentStatus(d, now) {
  if (d.status === 'Success') return ['Success', 'ok'];
  if (d.status === 'Failed') return ['Failed', 'error'];
  const limit = monitorOptions.minutes * 60;
  if (now - d.lastSeen >= (d.rebootPending ? 2 * limit : limit)) return ['Contact overdue', 'warn'];
  return d.rebootPending ? ['Restarting', 'info'] : ['Running', 'info'];
}

function monitorRows(data, now) {
  const match = d => {
    switch (monitorOptions.filter) {
      case 'errors': return d.status === 'Failed' || d.errors > 0;
      case 'warnings': return d.warnings > 0;
      case 'running': return d.status === 'Running';
      case 'overdue': return deploymentStatus(d, now)[0] === 'Contact overdue';
      default: return true;
    }
  };
  return data.filter(match).sort((a, b) => {
    const order = monitorOptions.order;
    const delta = order === 'computer' ? a.computerName.localeCompare(b.computerName, undefined, { numeric: true }) : b[order] - a[order];
    return delta || a.id.localeCompare(b.id);
  });
}

function stepDuration(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  return [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map(x => String(x).padStart(2, '0')).join(':');
}

// The finish page needs the editor token, so it opens from a fetch and not from a link.
async function openFinishSummary(id) {
  const page = window.open('', '_blank');
  if (!page) {
    toast('Allow pop-ups for this site to open the summary.', 'error');
    return;
  }
  page.opener = null;
  try {
    const response = await fetch('/api/finish/' + encodeURIComponent(id), { headers: state.token ? { Authorization: `Bearer ${state.token}` } : {} });
    if (response.status === 401) {
      page.close();
      clearToken();
      promptToken();
      return;
    }
    if (!response.ok) throw new Error(response.status === 404 ? 'The summary is no longer kept.' : `${response.status} ${response.statusText}`);
    const html = await response.text();
    page.document.open();
    page.document.write(html);
    page.document.close();
  } catch (error) {
    page.close();
    toast(error.message, 'error');
  }
}

function finishButton(id) {
  return `<button type="button" class="btn btn-sm" data-action="finish-view" data-id="${escapeHtml(id)}">Summary</button>`;
}

function finishTable() {
  if (!finishSummaries.length) return '';
  return `<div class="panel finish-list"><div class="panel-head"><h2>Deployment summaries</h2><span class="muted">Kept on the share for the retention window</span></div><div class="table-wrap"><table>
    <thead><tr><th>Computer</th><th>Task sequence</th><th>Result</th><th>Received</th><th></th></tr></thead>
    <tbody>${finishSummaries.map(s => `<tr><td><strong>${escapeHtml(s.computerName || '—')}</strong></td><td>${escapeHtml(s.taskSequence || '—')}</td>
      <td>${s.result === 'Success' ? badge('Success', 'ok') : badge('Failed', 'error')}</td>
      <td>${escapeHtml(new Date(s.received * 1000).toLocaleString())}</td><td>${finishButton(s.id)}</td></tr>`).join('')}</tbody></table></div></div>`;
}

function renderEventLog(events) {
  return events.slice().reverse()
    .map(e => `<li><span class="mono muted">${escapeHtml(new Date(e.time * 1000).toLocaleTimeString())}</span> ${escapeHtml(e.message)}</li>`).join('');
}

function monitorRowHtml(d, now, openSet) {
  const [status, kind] = deploymentStatus(d, now);
  const duration = stepDuration((d.status === 'Running' && !d.rebootPending ? now : d.lastSeen) - (d.stepStarted || d.started));
  const latest = d.events.at(-1);
  const isOpen = openSet.has(d.id);
  const summaryId = d.authenticated ? finishByUid.get(d.id) : null;
  const log = `<details data-id="${escapeHtml(d.id)}" ${isOpen ? 'open' : ''}><summary>${d.events.length} event(s)</summary><ol class="event-log">${isOpen ? renderEventLog(d.events) : ''}</ol></details>`;
  return `<tr data-row-id="${escapeHtml(d.id)}">
    <td><strong>${escapeHtml(d.computerName || '—')}</strong><div class="mono muted">${escapeHtml(d.id)}</div>
      ${d.authenticated ? badge('Authenticated', 'ok') : badge('Legacy · unverified', 'warn')}</td>
    <td>${badge(status, kind)}${summaryId ? ' ' + finishButton(summaryId) : ''}</td>
    <td><div class="truncate" title="${escapeHtml(d.stepName)}">${escapeHtml(d.stepName || '—')}</div>
      ${d.stepName ? `<span class="mono muted" ${d.status === 'Running' && !d.rebootPending ? `data-since="${Number(d.stepStarted || d.started)}"` : ''}>${duration}</span>` : ''}
      ${latest?.messageId === 41017 ? `<div>${escapeHtml(latest.message)}</div>` : ''}${log}</td>
    <td><div class="meter" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${d.percent}"><span style="width:${d.percent}%"></span></div>
      ${d.totalSteps ? `${d.currentStep} / ${d.totalSteps} (${d.percent}%)` : `${d.percent}%`}</td>
    <td>${d.errors ? badge(`${d.errors} error(s)`, 'error') : ''} ${d.warnings ? badge(`${d.warnings} warning(s)`, 'warn') : ''}</td>
    <td>${escapeHtml(new Date(d.lastSeen * 1000).toLocaleString())}</td>
  </tr>`;
}

function monitorTable(deployments, rows, now) {
  const open = new Set($$('details[data-id][open]', view).map(element => element.dataset.id));
  if (!deployments.length) return emptyState('No deployments reporting',
    'Set EventService=' + location.origin + ' in CustomSettings.ini. For authenticated reporting, configure EventToken and RDT_EVENT_TOKEN.', '#/settings', 'Edit settings');
  if (!rows.length) return emptyState('No matching deployments', 'Choose another filter to see other devices.');
  return `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Computer</th><th>Status</th><th>Step · duration</th><th>Progress</th><th>Issues</th><th>Last heard</th></tr></thead>
    <tbody>${rows.map(d => monitorRowHtml(d, now, open)).join('')}</tbody></table></div></div>`;
}

async function viewMonitoring() {
  const generation = ++monitorGeneration;
  clearTimeout(monitorTimer);
  const active = () => generation === monitorGeneration && currentRoute().name === 'monitoring';
  setPage('Monitoring', 'Waiting for reports…', '');
  view.innerHTML = `<div class="inline-actions monitor-controls">
    <label>Show <select id="monitor-filter"><option value="all">All devices</option><option value="running">In progress</option>
      <option value="errors">Errors</option><option value="warnings">Warnings</option><option value="overdue">Contact overdue</option></select></label>
    <label>Order by <select id="monitor-order"><option value="computer">Computer</option><option value="started">Start time</option><option value="lastSeen">Last contact</option></select></label>
    <label>Contact timeout <select id="monitor-minutes">${[1, 5, 10, 30, 60].map(n => `<option value="${n}">${n} min</option>`).join('')}</select></label>
    <span class="hint">Restarts get twice the selected time.</span></div>
    <div id="monitor-error" role="status"></div><div id="monitor-list"></div><div id="finish-list"></div>`;
  let data = [];
  let byId = new Map();
  let rowSigs = new Map();
  let previousOrder = '';
  let failures = 0;
  let rendered = false;
  const list = $('#monitor-list');
  // Populate event logs lazily when a row's <details> opens.
  list.addEventListener('toggle', (event) => {
    const details = event.target;
    if (!details.matches('details[data-id]') || !details.open) return;
    const d = byId.get(details.dataset.id);
    const ol = details.querySelector('ol.event-log');
    if (d && ol && !ol.childElementCount) ol.innerHTML = renderEventLog(d.events);
  }, true);
  const draw = () => {
    const now = Math.floor(Date.now() / 1000);
    const rows = monitorRows(data, now);
    byId = new Map(data.map(d => [d.id, d]));
    const order = JSON.stringify([data.length > 0, rows.map(d => d.id)]);
    const tbody = list.querySelector('tbody');
    if (!rendered || order !== previousOrder || !tbody || !rows.length) {
      const focused = document.activeElement?.closest('#monitor-list details[data-id]')?.dataset.id;
      list.innerHTML = monitorTable(data, rows, now);
      previousOrder = order;
      rendered = true;
      rowSigs = new Map(rows.map(d => [d.id, JSON.stringify([d, deploymentStatus(d, now)[0], finishByUid.get(d.id)])]));
      if (focused) list.querySelector(`details[data-id="${CSS.escape(focused)}"] summary`)?.focus({preventScroll: true});
      return;
    }
    const open = new Set($$('details[data-id][open]', list).map(el => el.dataset.id));
    for (const d of rows) {
      const sig = JSON.stringify([d, deploymentStatus(d, now)[0], finishByUid.get(d.id)]);
      if (rowSigs.get(d.id) === sig) continue;
      rowSigs.set(d.id, sig);
      const old = tbody.querySelector(`tr[data-row-id="${CSS.escape(d.id)}"]`);
      if (old) {
        const focused = old.contains(document.activeElement);
        const tpl = document.createElement('template');
        tpl.innerHTML = monitorRowHtml(d, now, open);
        const next = tpl.content.firstElementChild;
        old.replaceWith(next);
        if (focused) next.querySelector('summary')?.focus({preventScroll: true});
      }
    }
    for (const clock of $$('[data-since]', list)) clock.textContent = stepDuration(now - Number(clock.dataset.since));
  };
  for (const key of Object.keys(monitorOptions)) {
    const input = $('#monitor-' + key);
    input.value = monitorOptions[key];
    input.onchange = () => { monitorOptions[key] = input.value; draw(); };
  }
  let finished;
  let polls = 0;
  async function poll() {
    if (!active()) return;
    try {
      data = await api('/api/monitoring', {signal: AbortSignal.timeout(15000)});
      if (!active()) return;
      // A summary arrives just after its deployment ends: list them again then, every fifth poll
      // while a deployment that ended in the last two minutes has none yet, and every twentieth
      // poll anyway (a summary can arrive while its last progress report was lost).
      const ended = data.filter(d => d.status !== 'Running').length;
      const waiting = data.some(d => d.authenticated && d.status !== 'Running' && Date.now() / 1000 - d.lastSeen < 120 &&
        !finishByUid.has(d.id));
      if (ended !== finished || ++polls % (waiting ? 5 : 20) === 0) {
        const summaries = await api('/api/finish', {signal: AbortSignal.timeout(15000)});
        if (!active()) return;
        setFinishSummaries(summaries);
        finished = ended;
        $('#finish-list').innerHTML = finishTable();
      }
      failures = 0;
      $('#monitor-error').replaceChildren();
      $('#page-sub').textContent = data.length + ' deployment(s) reporting · refreshed every 3 seconds';
      draw();
    } catch (error) {
      if (!active()) return;
      if (error.status === 401) return;
      if (rendered) draw();
      failures = Math.min(failures + 1, 4);
      $('#monitor-error').innerHTML = banner('warn', `${error.message} · Last results may be stale. Retrying in ${3 * 2 ** failures} s.`);
    }
    monitorTimer = setTimeout(poll, 3000 * 2 ** failures);
  }
  await poll();
}
