'use strict';

// Settings files editor.
// Classic scripts loaded in order by index.html: they share one global scope.

async function viewSettings() {
  const [custom, bootstrap] = await Promise.all([
    api('/api/settings/customsettings'),
    api('/api/settings/bootstrap'),
  ]);
  setPage('Settings', 'Deployment rules and bootstrap configuration', '');

  view.innerHTML = `
    <div class="panel">
      <div class="panel-head"><h2>CustomSettings.ini</h2>${badge('Control\\CustomSettings.ini', 'raw')}</div>
      <div class="panel-body">
        <p class="hint">Rules used by the deployment engine to resolve computer names, domains, applications and task sequences.</p>
        <textarea id="custom-settings" class="code" spellcheck="false" aria-label="CustomSettings.ini">${escapeHtml(custom.content)}</textarea>
        <div class="inline-actions mt"><button class="btn btn-primary" type="button" data-action="save-settings" data-file="customsettings">Save CustomSettings.ini</button></div>
      </div>
    </div>
    <div class="panel">
      <div class="panel-head"><h2>Bootstrap.ini</h2>${badge('Control\\Bootstrap.ini', 'raw')}</div>
      <div class="panel-body">
        <p class="hint">Connection settings used by WinPE before the deployment share rules are available.</p>
        <textarea id="bootstrap-settings" class="code" spellcheck="false" aria-label="Bootstrap.ini">${escapeHtml(bootstrap.content)}</textarea>
        <div class="inline-actions mt"><button class="btn btn-primary" type="button" data-action="save-settings" data-file="bootstrap">Save Bootstrap.ini</button></div>
      </div>
    </div>`;
}
