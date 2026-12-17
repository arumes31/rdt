'use strict';

// Live deployment monitoring.
// Classic scripts loaded in order by index.html: they share one global scope.

let monitorTimer = null;

async function viewMonitoring() {
  const deployments = await api('/api/monitoring');
  setPage(
    'Monitoring',
    `${deployments.length} deployment(s) reporting (set EventService=${escapeHtml(location.origin)})`,
    '',
  );
  clearTimeout(monitorTimer);
  // Refresh while the page is open; navigating away stops it.
  monitorTimer = setTimeout(() => {
    if (currentRoute().name === 'monitoring') render();
  }, 10000);

  if (!deployments.length) {
    view.innerHTML = emptyState(
      'No deployments reporting',
      'Add EventService=' + location.origin + ' to CustomSettings.ini; targets then report progress here.',
      '#/settings',
      'Edit settings',
    );
    return;
  }
  const status = (d) =>
    d.status === 'Success' ? badge('Success', 'ok') : d.status === 'Failed' ? badge('Failed', 'error') : badge('Running', 'info');
  view.innerHTML = `<div class="panel"><div class="table-wrap"><table>
    <thead><tr><th>Computer</th><th>Status</th><th>Step</th><th>Progress</th><th>Issues</th><th>Last heard</th></tr></thead>
    <tbody>${deployments
      .map(
        (d) => `<tr>
          <td><strong>${escapeHtml(d.computerName || '—')}</strong><div class="mono muted">${escapeHtml(d.id)}</div></td>
          <td>${status(d)}</td>
          <td class="truncate" title="${escapeHtml(d.stepName)}">${escapeHtml(d.stepName || '—')}</td>
          <td>${d.totalSteps ? `${d.currentStep} / ${d.totalSteps} (${d.percent}%)` : `${d.percent}%`}</td>
          <td>${d.errors ? badge(`${d.errors} error(s)`, 'error') : ''} ${d.warnings ? badge(`${d.warnings} warning(s)`, 'warn') : ''}</td>
          <td>${escapeHtml(new Date(d.lastSeen * 1000).toLocaleString())}</td>
        </tr>`,
      )
      .join('')}</tbody>
  </table></div></div>`;
}
