'use strict';

// Name, colour and logo of the organisation: shown in the frame, changed on the Settings page.
// Classic scripts loaded in order by index.html: they share one global scope.

async function loadBrand() {
  try {
    const { name } = await (await fetch(`${base}branding.json`)).json();
    brand = name || 'RDT';
  } catch {
    return; // The frame keeps what it shows.
  }
  $('#brand').textContent = brand;
  document.title = document.title.replace(/[^·]*$/, currentRoute().name === 'dashboard' && brand === 'RDT' ? ' Deployment Toolkit' : ` ${brand}`);
}

// After a change: the address stays the same, so the browser has to be told.
async function reloadBrand() {
  const now = Date.now();
  $('.mark').src = `logo.png?${now}`;
  $('#brand-css').href = `branding.css?${now}`;
  await loadBrand();
}

// WCAG contrast of white text on a colour. The server decides; this only shows it while choosing.
function whiteContrast(color) {
  const parts = [1, 3, 5].map((at) => parseInt(color.slice(at, at + 2), 16) / 255).map((part) => (part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4));
  return 1.05 / (0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2] + 0.05);
}

const brandingPane = (branding) => pane('Branding', '<button type="submit" class="btn" form="brand-form" data-need="settings:write">Save</button>', `<form id="brand-form" class="pad" data-edit="settings:write">
  <div class="field"><label for="brand-name">Name</label><input type="text" id="brand-name" maxlength="40" value="${escapeHtml(branding.name)}" placeholder="RDT"></div>
  <div class="field"><label for="brand-accent">Accent colour</label><span class="brand-color"><input type="color" id="brand-color" aria-label="Choose the accent colour" value="${escapeHtml(branding.accent || branding.defaultAccent)}">
    <input type="text" id="brand-accent" class="mono" maxlength="7" pattern="#[0-9a-fA-F]{6}" value="${escapeHtml(branding.accent)}" placeholder="${escapeHtml(branding.defaultAccent)}"><span id="brand-contrast" role="status"></span></span></div>
  <div class="field"><label for="brand-logo">Logo</label><span class="brand-color"><img src="logo.png?${Date.now()}" alt="Current logo" height="28"><input type="file" id="brand-logo" accept="image/png,image/jpeg">
    ${branding.logo ? '<button type="button" class="btn" id="brand-default">Default logo</button>' : ''}</span><span class="hint">PNG or JPEG, up to 512 KB, 32 to 1024 pixels on each side.</span></div>
  <p class="hint">For this share: in this console, in the deployment wizard and on the progress screen. Leave a field empty for the default.</p></form>`);

function wireBranding(branding) {
  const form = $('#brand-form');
  if (!form) return;
  const text = $('#brand-accent'), color = $('#brand-color');
  const show = () => {
    const value = text.value.trim() || branding.defaultAccent;
    if (!/^#[0-9a-f]{6}$/i.test(value)) return $('#brand-contrast').replaceChildren();
    color.value = value.toLowerCase();
    const ratio = whiteContrast(value);
    $('#brand-contrast').innerHTML = ratio >= 4.5 ? badge(`Contrast ${ratio.toFixed(1)}`, 'ok') : badge(`Contrast ${ratio.toFixed(1)}, 4.5 needed`, 'warn');
  };
  text.oninput = show;
  color.oninput = () => { text.value = color.value; show(); };
  show();
  guardInput(form);
  const save = (work, message, button) => withBusy(button, async () => {
    const sent = inputState(form);
    try {
      await work();
      guardInput(form, sent);
      toast(message);
      await reloadBrand();
      renderWhenIdle('settings');
    } catch (error) {
      toast(error.message, 'error');
    }
  });
  form.onsubmit = (event) => {
    event.preventDefault();
    const [file] = $('#brand-logo').files;
    save(async () => {
      // The logo first: when it is refused, nothing was saved yet.
      if (file) {
        const response = await request('/api/branding/logo', { method: 'PUT', body: file });
        const undo = response.headers.get('x-rdt-undo');
        if (undo) undoIds.push(undo);
      }
      await api('/api/branding', { method: 'PUT', body: { name: $('#brand-name').value.trim(), accent: text.value.trim() } });
    }, 'Branding saved', $('[form="brand-form"]'));
  };
  const standard = $('#brand-default');
  if (standard) standard.onclick = () => leaveRecord() && save(() => api('/api/branding/logo', { method: 'DELETE' }), 'Default logo restored', standard);
}
