'use strict';

// Dashboard page.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewDashboard() {
  const data = await api('/api/state');
  state.ui = data;
  updateRail(data);
  setPage(
    'Dashboard',
    'Deployment share overview',
    `<a class="btn btn-primary" href="#/task-sequences/new">New task sequence</a>
     <a class="btn" href="#/settings">Edit rules</a>`,
  );

  const counts = data.counts;
  const cards = [
    ['Task sequences', counts.taskSequences, 'Deployments ready to run', '#/task-sequences'],
    ['Applications', counts.applications, 'Installable payloads', '#/applications'],
    ['Operating systems', counts.operatingSystems, 'Registered images', '#/operating-systems'],
    ['Drivers', counts.drivers, 'Out-of-box drivers', '#/drivers'],
    ['Packages', counts.packages, 'Offline updates', '#/packages'],
  ];

  const checks = data.checks
    .map(
      (check) => `<li>${badge(badges[check.level] || check.level, check.level)}<span>${escapeHtml(check.message)}</span></li>`,
    )
    .join('');

  view.innerHTML = `
    ${data.readOnly ? banner('warn', 'The share is mounted read-only. Editing is disabled.') : ''}
    <div class="cards">
      ${cards
        .map(
          ([label, value, meta, href]) => `<a class="card" href="${href}" style="color:inherit;text-decoration:none">
            <div class="value">${value}</div><div class="label">${escapeHtml(label)}</div><div class="meta">${escapeHtml(meta)}</div>
          </a>`,
        )
        .join('')}
    </div>
    <div class="grid-2">
      <div class="panel">
        <div class="panel-head"><h2>Share health</h2>${badge(data.ok ? 'Healthy' : 'Attention', data.ok ? 'ok' : 'error')}</div>
        <div class="panel-body"><ul class="checks">${checks}</ul></div>
      </div>
      <div class="panel">
        <div class="panel-head"><h2>Share</h2></div>
        <div class="panel-body">
          <div class="field"><span class="label">Path</span><div class="mono">${escapeHtml(data.share)}</div></div>
          <div class="field"><span class="label">Selection profiles</span><div>${data.selectionProfiles.length ? data.selectionProfiles.map((p) => badge(p)).join(' ') : '<span class="muted">None</span>'}</div></div>
          <div class="field"><span class="label">Version</span><div>${escapeHtml(data.version)}</div></div>
        </div>
      </div>
    </div>
    <div class="panel">
      <div class="panel-head"><h2>Next steps</h2></div>
      <div class="panel-body inline-actions">
        <a class="btn" href="#/operating-systems">Register an operating system</a>
        <a class="btn" href="#/applications">Add an application</a>
        <a class="btn" href="#/drivers">Register drivers</a>
        <a class="btn" href="#/packages">Register update packages</a>
      </div>
    </div>`;
}
