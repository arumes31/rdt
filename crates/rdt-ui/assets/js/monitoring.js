'use strict';

// Live deployment monitoring.
// Classic scripts loaded in order by index.html: they share one global scope.

let monitorTimer = null;
let monitorShown = '';
let monitorNode = null;

async function viewMonitoring(refresh) {
  const deployments = await api('/api/monitoring');
  // The refresh timer calls this directly: the technician may have left the page meanwhile.
  if (currentRoute().name !== 'monitoring') return;
  clearTimeout(monitorTimer);
  // Refresh while the page is open; navigating away stops it. Not render(): that closes dialogs and scrolls to the top.
  monitorTimer = setTimeout(() => {
    if (currentRoute().name === 'monitoring') viewMonitoring(true).catch(() => {
      if (currentRoute().name === 'monitoring') render();
    });
  }, 3000);
  // Nothing new: the page stays as it is, with its scroll position and keyboard focus.
  const shown = JSON.stringify(deployments);
  // Skipped only while this page's table is still what the view shows (an error page may have replaced it).
  if (refresh && shown === monitorShown && monitorNode && view.contains(monitorNode)) return;
  monitorShown = shown;
  setPage(
    'Monitoring',
    `${deployments.length} deployment(s) reporting (set EventService=${escapeHtml(location.origin)})`,
    '',
  );

  if (!deployments.length) {
    view.innerHTML = emptyState(
      'No deployments reporting',
      'Add EventService=' + location.origin + ' to CustomSettings.ini; targets then report progress here.',
      '#/settings',
      'Edit settings',
    );
    monitorNode = view.firstElementChild;
    return;
  }
  const status = (d) =>
    d.status === 'Success' ? badge('Success', 'ok') : d.status === 'Failed' ? badge('Failed', 'error') : badge('Running', 'info');
  // Open event logs stay open across the refresh.
  const open = new Set($$('details[data-id][open]', view).map((element) => element.dataset.id));
  const bar = (d) => `<div class="meter" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${d.percent}"><span style="width:${d.percent}%"></span></div>`;
  const log = (d) => `<details data-id="${escapeHtml(d.id)}" ${open.has(d.id) ? 'open' : ''}><summary>${d.events.length} event(s)</summary><ol class="event-log">${d.events
    .slice()
    .reverse()
    .map((e) => `<li><span class="mono muted">${escapeHtml(new Date(e.time * 1000).toLocaleTimeString())}</span> ${escapeHtml(e.message)}</li>`)
    .join('')}</ol></details>`;
  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Computer</th><th>Status</th><th>Step</th><th>Progress</th><th>Issues</th><th>Last heard</th></tr></thead>
    <tbody>${deployments
      .map(
        (d) => `<tr>
          <td><strong>${escapeHtml(d.computerName || '—')}</strong><div class="mono muted">${escapeHtml(d.id)}</div></td>
          <td>${status(d)}</td>
          <td><div class="truncate" title="${escapeHtml(d.stepName)}">${escapeHtml(d.stepName || '—')}</div>${log(d)}</td>
          <td>${bar(d)}${d.totalSteps ? `${d.currentStep} / ${d.totalSteps} (${d.percent}%)` : `${d.percent}%`}</td>
          <td>${d.errors ? badge(`${d.errors} error(s)`, 'error') : ''} ${d.warnings ? badge(`${d.warnings} warning(s)`, 'warn') : ''}</td>
          <td>${escapeHtml(new Date(d.lastSeen * 1000).toLocaleString())}</td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>`;
  monitorNode = view.firstElementChild;
}
