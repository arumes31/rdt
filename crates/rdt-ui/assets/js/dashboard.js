'use strict';

// Dashboard page with share health, operations status, Models.txt queue and admin audit trail.
// Classic scripts loaded in order by index.html: they share one global scope.

function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(1)} GB`;
  if (n >= 1024 ** 2) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

function formatDate(unixSeconds) {
  return unixSeconds ? new Date(unixSeconds * 1000).toLocaleString() : '—';
}

async function viewDashboard() {
  const [data, ops] = await Promise.all([
    api('/api/state'),
    api('/api/ops/status').catch(() => null),
  ]);
  state.ui = data;
  updateRail(data);
  const auditEntries = data.role === 'admin' ? await api('/api/audit').catch(() => []) : [];
  setPage(
    'Dashboard',
    'Deployment share overview',
    data.role === 'admin'
      ? `<a class="btn btn-primary" href="#/new-task-sequence">New task sequence</a>
         <a class="btn" href="#/settings">Edit rules</a>`
      : `<a class="btn" href="#/machines">Manage machines</a>`,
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

  const packs = ops?.driverPacks || [];
  const queue = ops?.modelQueue || [];
  const osList = ops?.osServicing || [];
  const media = ops?.bootMedia || [];

  const opsHtml = ops ? `
    <div class="grid-2 ops-grid">
      <div class="panel">
        <div class="panel-head"><h2>Driver packs &amp; Models.txt queue</h2>${badge(`${packs.filter(p => p.complete).length} complete`, packs.length ? 'ok' : '')}</div>
        <div class="panel-body">
          ${packs.length ? `<div class="table-wrap"><table><thead><tr><th>Make</th><th>Model key</th><th>Status</th></tr></thead><tbody>
            ${packs.map((p) => `<tr><td>${escapeHtml(p.make)}</td><td class="mono">${escapeHtml(p.key)}</td>
              <td>${p.complete ? badge('Complete', 'ok') : badge('Incomplete', 'warn')}${p.detail ? ` <span class="muted small">${escapeHtml(p.detail)}</span>` : ''}</td></tr>`).join('')}
          </tbody></table></div>` : '<p class="muted">No vendor driver packs in DriverPacks\\ yet.</p>'}
          <h3 class="subhead">Models.txt sync queue</h3>
          ${queue.length ? `<ul class="model-queue">
            ${queue.map((m) => `<li><span class="mono">${escapeHtml(m.make)} ${escapeHtml(m.key)}</span>
              ${m.hasPack ? badge('Pack ready', 'ok') : badge('Pending sync', 'warn')}
              <button type="button" class="btn btn-sm" data-action="model-remove" data-make="${escapeHtml(m.make)}" data-key="${escapeHtml(m.key)}" title="Remove queued model" aria-label="Remove ${escapeHtml(m.make)} ${escapeHtml(m.key)}">&times;</button></li>`).join('')}
          </ul>` : '<p class="muted">No models queued for rdt drivers sync.</p>'}
          <form id="model-add-form" class="inline-actions mt">
            <select id="model-make" aria-label="Manufacturer">
              <option value="Lenovo">Lenovo</option>
              <option value="Dell">Dell</option>
              <option value="HP">HP</option>
            </select>
            <input type="text" id="model-key" placeholder="Machine type / SKU / Board" aria-label="Model key" required>
            <button type="submit" class="btn btn-sm btn-primary">Queue model</button>
          </form>
        </div>
      </div>
      <div class="panel">
        <div class="panel-head"><h2>OS servicing &amp; boot media</h2>${badge(`${ops.previousBackups || 0} backup(s)`)}</div>
        <div class="panel-body">
          <h3 class="subhead">Operating system images</h3>
          ${osList.length ? `<div class="table-wrap"><table><thead><tr><th>Name</th><th>Size</th><th>Modified</th></tr></thead><tbody>
            ${osList.map((o) => `<tr><td>${escapeHtml(o.name)}<div class="mono muted small">${escapeHtml(o.imageFile)}</div></td>
              <td class="mono">${o.exists ? formatBytes(o.sizeBytes) : badge('Missing', 'error')}</td>
              <td>${escapeHtml(formatDate(o.modified))}</td></tr>`).join('')}
          </tbody></table></div>` : '<p class="muted">No operating system images registered.</p>'}
          <h3 class="subhead mt">Boot media</h3>
          ${media.length ? `<div class="table-wrap"><table><thead><tr><th>File</th><th>Size</th><th>Modified</th></tr></thead><tbody>
            ${media.map((f) => `<tr><td class="mono">${escapeHtml(f.name)}</td><td class="mono">${formatBytes(f.sizeBytes)}</td><td>${escapeHtml(formatDate(f.modified))}</td></tr>`).join('')}
          </tbody></table></div>` : '<p class="muted">No .wim or .iso files found under Boot\\.</p>'}
        </div>
      </div>
    </div>` : '';

  const auditHtml = data.role === 'admin' ? `
    <div class="panel mt">
      <div class="panel-head"><h2>Recent audit trail</h2><span class="muted">Latest 25 changes in Logs\\audit.jsonl</span></div>
      <div class="table-wrap"><table>
        <thead><tr><th>Time</th><th>Role</th><th>Method</th><th>Path</th><th>Status</th></tr></thead>
        <tbody>${auditEntries.length ? auditEntries.slice(0, 25).map((e) => `<tr>
          <td>${escapeHtml(formatDate(e.time))}</td>
          <td>${badge(e.role, e.role === 'admin' ? 'info' : '')}</td>
          <td class="mono">${escapeHtml(e.method)}</td>
          <td class="mono">${escapeHtml(e.path)}</td>
          <td>${badge(String(e.status), e.status >= 400 ? 'error' : 'ok')}</td>
        </tr>`).join('') : '<tr><td colspan="5" class="muted">No changes recorded yet.</td></tr>'}</tbody>
      </table></div>
    </div>` : '';

  view.innerHTML = `
    ${data.readOnly ? banner('warn', 'The share is mounted read-only. Editing is disabled.') : ''}
    <div class="cards">
      ${cards
        .map(
          ([label, value, meta, href]) => `<a class="card card-link" href="${href}">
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
          <div class="field"><span class="label">Autopilot hashes</span><div>${ops?.autopilotCount || 0} CSV file(s) · <a href="#/machines">Download</a></div></div>
          <div class="field"><span class="label">Version</span><div>${escapeHtml(data.version)}</div></div>
        </div>
      </div>
    </div>
    ${opsHtml}
    ${auditHtml}
    <div class="panel mt">
      <div class="panel-head"><h2>Next steps</h2></div>
      <div class="panel-body inline-actions">
        <a class="btn" href="#/operating-systems">Register an operating system</a>
        <a class="btn" href="#/applications">Add an application</a>
        <a class="btn" href="#/drivers">Register drivers</a>
        <a class="btn" href="#/packages">Register update packages</a>
      </div>
    </div>`;

  const addForm = $('#model-add-form');
  if (addForm) {
    addForm.addEventListener('submit', async (event) => {
      event.preventDefault();
      const make = $('#model-make').value.trim();
      const key = $('#model-key').value.trim();
      if (!key) return;
      await withBusy(addForm.querySelector('button[type="submit"]'), async () => {
        try {
          await api('/api/ops/models', { method: 'POST', body: { make, key } });
          toast(`Queued ${make} ${key}`);
          render();
        } catch (error) {
          toast(error.message, 'error');
        }
      });
    });
  }
}
