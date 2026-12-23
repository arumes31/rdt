'use strict';

// Settings files editor with Guided / Raw INI mode and Rule Simulator.
// Classic scripts loaded in order by index.html: they share one global scope.

function parseIniSections(text) {
  const sections = [];
  let current = null;
  for (const raw of String(text || '').replace(/\r\n/g, '\n').split('\n')) {
    const trimmed = raw.trim();
    const header = trimmed.match(/^\[([^\]]+)\]$/);
    if (header) {
      current = { name: header[1].trim(), entries: [] };
      sections.push(current);
      continue;
    }
    if (!current) {
      if (!trimmed) continue;
      current = { name: 'Default', entries: [] };
      sections.push(current);
    }
    if (!trimmed || trimmed.startsWith(';') || trimmed.startsWith('#')) {
      current.entries.push({ kind: 'comment', text: raw });
      continue;
    }
    const eq = raw.indexOf('=');
    if (eq > 0) {
      current.entries.push({ kind: 'kv', key: raw.slice(0, eq).trim(), value: raw.slice(eq + 1) });
    } else {
      current.entries.push({ kind: 'comment', text: raw });
    }
  }
  return sections;
}

function serializeIniSections(sections) {
  const out = [];
  for (const section of sections) {
    out.push(`[${section.name}]`);
    for (const entry of section.entries) {
      if (entry.kind === 'kv') {
        if (entry.key.trim()) out.push(`${entry.key.trim()}=${entry.value}`);
      } else {
        out.push(entry.text);
      }
    }
    out.push('');
  }
  return out.join('\n').trimEnd() + (out.length ? '\n' : '');
}

function renderGuidedIni(container, textarea) {
  const sections = parseIniSections(textarea.value);
  const sync = () => { textarea.value = serializeIniSections(sections); };
  const redraw = () => {
    container.innerHTML = sections.map((sec, si) => `
      <fieldset class="ini-section" data-si="${si}">
        <legend>
          <input type="text" class="ini-sec-name mono" value="${escapeHtml(sec.name)}" aria-label="Section name">
          <button type="button" class="btn btn-sm" data-ini-op="del-sec" data-si="${si}" title="Remove section" aria-label="Remove section ${escapeHtml(sec.name)}">&times;</button>
        </legend>
        ${sec.entries.map((entry, ei) => entry.kind === 'kv'
          ? `<div class="var-row">
              <input type="text" class="ini-key mono" data-si="${si}" data-ei="${ei}" value="${escapeHtml(entry.key)}" placeholder="Key" aria-label="Key">
              <input type="text" class="ini-val mono" data-si="${si}" data-ei="${ei}" value="${escapeHtml(entry.value)}" placeholder="Value" aria-label="Value">
              <button type="button" class="btn btn-sm" data-ini-op="del-kv" data-si="${si}" data-ei="${ei}" title="Remove key" aria-label="Remove key ${escapeHtml(entry.key)}">&times;</button>
            </div>`
          : `<div class="muted small mono ini-comment">${escapeHtml(entry.text)}</div>`).join('')}
        <button type="button" class="btn btn-sm mt" data-ini-op="add-kv" data-si="${si}">Add key</button>
      </fieldset>`).join('')
      + `<button type="button" class="btn btn-sm" data-ini-op="add-sec">Add section</button>`;
  };
  redraw();
  container.oninput = (event) => {
    const el = event.target;
    if (el.classList.contains('ini-sec-name')) {
      const si = Number(el.closest('fieldset').dataset.si);
      sections[si].name = el.value;
      sync();
    } else if (el.classList.contains('ini-key')) {
      sections[Number(el.dataset.si)].entries[Number(el.dataset.ei)].key = el.value;
      sync();
    } else if (el.classList.contains('ini-val')) {
      sections[Number(el.dataset.si)].entries[Number(el.dataset.ei)].value = el.value;
      sync();
    }
  };
  container.onclick = (event) => {
    const btn = event.target.closest('[data-ini-op]');
    if (!btn) return;
    const si = Number(btn.dataset.si);
    const ei = Number(btn.dataset.ei);
    switch (btn.dataset.iniOp) {
      case 'add-sec': sections.push({ name: 'NewSection', entries: [{ kind: 'kv', key: '', value: '' }] }); break;
      case 'del-sec': sections.splice(si, 1); break;
      case 'add-kv': sections[si].entries.push({ kind: 'kv', key: '', value: '' }); break;
      case 'del-kv': sections[si].entries.splice(ei, 1); break;
    }
    sync();
    redraw();
  };
}

function iniPanelHtml(idPrefix, title, badgeText, content, hint, fileKey) {
  return `<div class="panel">
    <div class="panel-head">
      <h2>${escapeHtml(title)}</h2>
      <div class="inline-actions">
        <button type="button" class="btn btn-sm" data-ini-toggle="${idPrefix}" data-mode="raw">Raw</button>
        <button type="button" class="btn btn-sm" data-ini-toggle="${idPrefix}" data-mode="guided">Guided</button>
        ${badge(badgeText, 'raw')}
      </div>
    </div>
    <div class="panel-body">
      <p class="hint">${escapeHtml(hint)}</p>
      <textarea id="${idPrefix}-settings" class="code" spellcheck="false" aria-label="${escapeHtml(title)}">${escapeHtml(content)}</textarea>
      <div id="${idPrefix}-guided" class="ini-guided" hidden></div>
      <div class="inline-actions mt">
        <button class="btn btn-primary" type="button" data-action="save-settings" data-file="${fileKey}">Save ${escapeHtml(title)}</button>
      </div>
    </div>
  </div>`;
}

async function viewSettings() {
  const [custom, bootstrap] = await Promise.all([
    api('/api/settings/customsettings'),
    api('/api/settings/bootstrap'),
  ]);
  setPage('Settings', 'Deployment rules and bootstrap configuration', '');

  view.innerHTML = `
    ${iniPanelHtml('custom', 'CustomSettings.ini', 'Control\\CustomSettings.ini', custom.content,
      'Rules used by the deployment engine to resolve computer names, domains, applications and task sequences.', 'customsettings')}
    <div class="panel mt">
      <div class="panel-head"><h2>Rule simulator</h2><span class="muted">Preview resolved CustomSettings.ini variables without saving</span></div>
      <div class="panel-body">
        <form id="sim-form">
          <div class="form-grid">
            <div class="field"><label for="sim-make">Make</label><input type="text" id="sim-make" placeholder="LENOVO"></div>
            <div class="field"><label for="sim-model">Model</label><input type="text" id="sim-model" placeholder="21CB0001"></div>
            <div class="field"><label for="sim-serial">SerialNumber</label><input type="text" id="sim-serial" placeholder="PF3XYZ12"></div>
            <div class="field"><label for="sim-gw">DefaultGateway001</label><input type="text" id="sim-gw" placeholder="10.20.0.1"></div>
            <div class="field"><label for="sim-mac">MacAddress001</label><input type="text" id="sim-mac" placeholder="00:15:5D:00:01:02"></div>
            <div class="field"><label for="sim-arch">Architecture</label><input type="text" id="sim-arch" placeholder="X64"></div>
            <div class="field"><label for="sim-vm">IsVM</label><select id="sim-vm"><option value="">(unset)</option><option value="True">True</option><option value="False">False</option></select></div>
            <div class="field span-2"><label for="sim-extra">Extra facts (Key=Value per line)</label><textarea id="sim-extra" class="code" rows="2" placeholder="AssetTag=LT-0042"></textarea></div>
          </div>
          <div class="inline-actions mt"><button type="submit" class="btn btn-primary">Simulate rules</button></div>
        </form>
        <div id="sim-result" class="mt"></div>
      </div>
    </div>
    <div class="mt">
      ${iniPanelHtml('bootstrap', 'Bootstrap.ini', 'Control\\Bootstrap.ini', bootstrap.content,
        'Connection settings used by WinPE before the deployment share rules are available.', 'bootstrap')}
    </div>`;

  $$('[data-ini-toggle]', view).forEach((btn) => {
    btn.addEventListener('click', () => {
      const prefix = btn.dataset.iniToggle;
      const mode = btn.dataset.mode;
      const textarea = $(`#${prefix}-settings`);
      const guided = $(`#${prefix}-guided`);
      if (mode === 'guided') {
        renderGuidedIni(guided, textarea);
        textarea.hidden = true;
        guided.hidden = false;
      } else {
        textarea.hidden = false;
        guided.hidden = true;
      }
    });
  });

  $('#sim-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const facts = {};
    const add = (k, id) => { const v = $(id).value.trim(); if (v) facts[k] = v; };
    add('Make', '#sim-make');
    add('Model', '#sim-model');
    add('SerialNumber', '#sim-serial');
    add('DefaultGateway001', '#sim-gw');
    add('MacAddress001', '#sim-mac');
    add('Architecture', '#sim-arch');
    add('IsVM', '#sim-vm');
    for (const line of $('#sim-extra').value.split(/\r?\n/)) {
      const eq = line.indexOf('=');
      if (eq > 0) {
        const k = line.slice(0, eq).trim();
        if (k) facts[k] = line.slice(eq + 1).trim();
      }
    }
    await withBusy(event.currentTarget.querySelector('button[type="submit"]'), async () => {
      try {
        const res = await api('/api/settings/simulate', {
          method: 'POST',
          body: { content: $('#custom-settings').value, facts },
        });
        const vars = res.variables || [];
        const trace = res.trace || [];
        $('#sim-result').innerHTML = `
          <div class="table-wrap"><table>
            <thead><tr><th>Variable</th><th>Resolved value</th></tr></thead>
            <tbody>${vars.map((v) => `<tr><td class="mono">${escapeHtml(v.key)}</td><td class="mono">${escapeHtml(v.value)}</td></tr>`).join('')}</tbody>
          </table></div>
          <details class="mt"><summary>Resolution trace (${trace.length} line(s))</summary>
            <pre class="code">${escapeHtml(trace.join('\n'))}</pre>
          </details>`;
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}
