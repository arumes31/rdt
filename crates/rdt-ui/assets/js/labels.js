'use strict';

// Labels for finished PCs: printers, templates with a preview, what was printed, and reprints.
// Classic scripts loaded in order by index.html: they share one global scope.

let labelData = { templates: [], printers: [], runs: [], open: [], fields: [], media: [] };

const labelLanguages = { zpl: 'ZPL (Zebra and compatible)', brother: 'Brother QL', driver: 'Any printer, with its Windows driver' };
const templateOf = (id) => labelData.templates.find((template) => template.id === id);
const labelId = () => `l-${crypto.getRandomValues(new Uint32Array(2)).join('-')}`;
const mediaText = (media) => (media.length ? `${media.width} × ${media.length} mm labels` : `${media.width} mm endless`);

async function viewLabels() {
  labelData = await api('/api/labels');
  setPage('Labels', 'printed when a deployment succeeds', [
    tool('label-printer-new', 'plus', 'New printer', { main: true, need: 'settings:write' }),
    tool('label-template-new', 'plus', 'New template', { need: 'settings:write' }),
    ...(can('settings:read') ? [tool('', 'clock', 'Job', { href: '#/jobs/labels' })] : []),
  ].join(''));
  setView('<div class="labels"></div>');
  const draw = () => {
    const running = labelData.runs.filter((run) => run.outcome === 'running');
    $('.labels', view).innerHTML = `${running.map((run) => (can('settings:read') ? runBar('labels', run) : banner('info', run.progress?.text || 'Printing'))).join('')}
      ${pane('Printers', '', `<table class="g"><thead><tr><th>Name</th><th>Address</th><th>Sites</th><th>Template</th><th>By itself</th><th></th></tr></thead><tbody>${labelData.printers.map(printerRow).join('')
        || '<tr class="none"><td colspan="6">No printer yet. Add the label printer of each site: PCs then get their label as soon as they are finished.</td></tr>'}</tbody></table>`)}
      ${pane('Templates', '', `<table class="g"><thead><tr><th>Name</th><th>Size</th><th>Elements</th><th></th></tr></thead><tbody>${labelData.templates.map(templateRow).join('')}</tbody></table>`)}
      ${labelData.open.length ? pane('Not printed yet', '', `<table class="g"><thead><tr><th>Since</th><th>PC</th><th>Printer</th><th>Reason</th></tr></thead><tbody>${labelData.open.map(openLabelRow).join('')}</tbody></table>
        <p class="hint">Run the job Labels to print them.</p>`) : ''}
      ${pane('Last labels', '', `<table class="g"><thead><tr><th>Time</th><th>PC</th><th>Result</th></tr></thead><tbody>${labelData.runs.filter((run) => run.outcome !== 'running').flatMap(labelRows).join('')
        || '<tr class="none"><td colspan="3">Nothing printed yet. Print a label again on the page History.</td></tr>'}</tbody></table>`)}`;
  };
  draw();
  const busy = () => labelData.runs.some((run) => run.outcome === 'running');
  keepLoading(async () => {
    const next = await api('/api/labels');
    // Not while somebody uses a button here. A dialog saves with the revision it was opened with, so that the
    // server can refuse it when somebody else saved meanwhile.
    if (modalRoot.hidden && JSON.stringify(next) !== JSON.stringify(labelData) && !$('.labels', view)?.contains(document.activeElement)) {
      labelData = next;
      draw();
    }
    return busy();
  }, busy());
}

const labelRows = (run) => (run.results.length ? run.results : [{ name: '', ok: run.outcome === 'done', text: run.text || run.outcome }]).map((item) => `<tr>
  <td class="mono">${escapeHtml(formatDate(run.finished || run.started))}</td><td>${escapeHtml(item.name)}</td>
  <td><span class="${item.ok ? '' : 'error'}">${escapeHtml(item.text)}</span></td></tr>`);

const openLabelRow = (label) => `<tr><td class="mono">${escapeHtml(formatDate(label.since))}</td><td>${escapeHtml(label.computer)}</td>
  <td>${escapeHtml(label.printer)}</td><td><span class="error">${escapeHtml(label.error)}</span></td></tr>`;

function printerRow(printer) {
  const id = escapeHtml(printer.id);
  return `<tr><td><strong>${escapeHtml(printer.name)}</strong></td><td class="mono">${escapeHtml(printer.address)}</td>
    <td>${escapeHtml(printer.sites.join(', ') || 'All')}</td><td>${escapeHtml(templateOf(printer.template)?.name || '')}</td>
    <td>${printer.automatic ? badge('On', 'ok') : '<span class="muted">Off</span>'}</td>
    <td class="num"><button type="button" class="btn" data-need="settings:write" data-action="label-test" data-id="${id}">Print test</button>
      <button type="button" class="btn" data-need="settings:write" data-action="label-printer" data-id="${id}">Edit</button>
      <button type="button" class="btn" data-need="settings:write" data-action="label-printer-remove" data-id="${id}">Remove</button></td></tr>`;
}

function templateRow(template) {
  const id = escapeHtml(template.id);
  return `<tr><td><strong>${escapeHtml(template.name)}</strong></td><td class="mono">${Number(template.width)} × ${Number(template.height)} mm</td>
    <td>${escapeHtml(template.items.map((item) => item.text).filter(Boolean).join('  '))}</td>
    <td class="num"><button type="button" class="btn" data-need="settings:write" data-action="label-template" data-id="${id}">Edit</button>
      <button type="button" class="btn" data-need="settings:write" data-action="label-template-remove" data-id="${id}">Remove</button></td></tr>`;
}

// Sends everything: the server refuses it when somebody else saved meanwhile.
async function saveLabels(change, message) {
  const { templates, printers, revision } = labelData;
  try {
    await api('/api/labels', { method: 'PUT', body: { revision, templates, printers, ...change } });
    toast(message);
    render();
    return true;
  } catch (error) {
    toast(error.message, 'error');
    return false;
  }
}

const replaced = (list, entry) => (list.some((old) => old.id === entry.id) ? list.map((old) => (old.id === entry.id ? entry : old)) : [...list, entry]);

function removePrinter(id) {
  const printer = labelData.printers.find((entry) => entry.id === id);
  confirmRemove({
    title: 'Remove printer',
    body: `<p><b>${escapeHtml(printer.name)}</b> prints no more labels.</p>`,
    run: () => saveLabels({ printers: labelData.printers.filter((entry) => entry.id !== id) }, `${printer.name} removed`),
  });
}

function removeTemplate(id) {
  const template = templateOf(id);
  const users = labelData.printers.filter((printer) => printer.template === id);
  if (users.length) return toast(`This template is still used by ${users.map((printer) => printer.name).join(', ')}.`, 'error');
  if (labelData.templates.length === 1) return toast('The last template stays. Edit it instead.', 'error');
  confirmRemove({
    title: 'Remove template',
    body: `<p>The template <b>${escapeHtml(template.name)}</b> is deleted.</p>`,
    run: () => saveLabels({ templates: labelData.templates.filter((entry) => entry.id !== id) }, `${template.name} removed`),
  });
}

async function testLabel(id, button) {
  await withBusy(button, async () => {
    try {
      followRun(await api('/api/labels/test', { method: 'POST', body: { printer: id } }));
      toast('Printing a sample', 'info');
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

// `entry`: a kept deployment with id, computerName and site.
async function printLabel(entry) {
  try {
    const { printers } = await api('/api/labels');
    if (!printers.length) return toast('No label printer yet: add one on the page Labels.', 'error');
    const site = (entry.site || 'Main').toLowerCase();
    const own = printers.find((printer) => !printer.sites.length || printer.sites.some((name) => name.toLowerCase() === site)) || printers[0];
    openModal(`Label for ${entry.computerName || 'this PC'}`, `<form id="print-form"><div class="field"><label for="print-on">Printer</label>
      <select id="print-on">${printers.map((printer) => `<option value="${escapeHtml(printer.id)}" ${printer === own ? 'selected' : ''}>${escapeHtml(printer.name)}</option>`).join('')}</select></div>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Print</button></div></form>`);
    $('#print-form').onsubmit = (event) => {
      event.preventDefault();
      withBusy($('#print-form [type="submit"]'), async () => {
        try {
          const answer = await api('/api/labels/print', { method: 'POST', body: { summary: entry.id, printer: $('#print-on').value } });
          closeModal();
          toast('Printing the label', 'info');
          // The log of a job is for admins. A technician sees the result on the page Labels.
          if (can('settings:read')) followRun(answer);
        } catch (error) {
          toast(error.message, 'error');
        }
      });
    };
  } catch (error) {
    showError(error);
  }
}

// ----- printer -------------------------------------------------------------------

function printerForm(id) {
  const printer = labelData.printers.find((entry) => entry.id === id) || { id: labelId(), name: '', sites: [], language: 'zpl', queue: false, address: '', dpi: 203, media: '62', template: labelData.templates[0].id, automatic: true, copies: 1, turn: false };
  const option = (value, label, chosen) => `<option value="${escapeHtml(value)}" ${chosen ? 'selected' : ''}>${escapeHtml(label)}</option>`;
  openModal(id ? `Printer: ${printer.name}` : 'New label printer', `<form id="printer-form"><div class="form-grid">
      <div class="field"><label for="lp-name">Name</label><input type="text" id="lp-name" name="name" required maxlength="80" value="${escapeHtml(printer.name)}" placeholder="Workshop"></div>
      <div class="field"><label for="lp-sites">Sites</label><input type="text" id="lp-sites" name="sites" value="${escapeHtml(printer.sites.join(', '))}" placeholder="All"><span class="hint">Names with commas between them. Main is the share of this server.</span></div>
      <div class="field"><label for="lp-language">Language</label><select id="lp-language" name="language">${Object.entries(labelLanguages).filter(([value]) => labelData.queues || value !== 'driver').map(([value, label]) => option(value, label, value === printer.language)).join('')}</select></div>
      <div class="field"><label for="lp-way">Connected by</label><select id="lp-way" name="queue">${option('', 'Network address', !printer.queue)}${labelData.queues ? option('yes', 'Printer queue of this server', printer.queue) : ''}</select></div>
      <div class="field"><label for="lp-address">Address or queue</label><input type="text" id="lp-address" name="address" class="mono" required value="${escapeHtml(printer.address)}" placeholder="10.20.0.50"><span class="hint">Without a port 9100 is used.</span></div>
      <div class="field"><label for="lp-dpi">Resolution</label><select id="lp-dpi" name="dpi">${[203, 300, 600].map((dpi) => option(dpi, `${dpi} dpi`, dpi === printer.dpi)).join('')}</select></div>
      <div class="field"><label for="lp-media">Label in the printer</label><select id="lp-media" name="media">${labelData.media.map((media) => option(media.id, mediaText(media), media.id === printer.media)).join('')}</select></div>
      <div class="field"><label for="lp-template">Template</label><select id="lp-template" name="template">${labelData.templates.map((template) => option(template.id, template.name, template.id === printer.template)).join('')}</select></div>
      <div class="field"><label for="lp-copies">Copies</label><input type="number" id="lp-copies" name="copies" min="1" max="10" required value="${Number(printer.copies)}"></div>
    </div>
    <label class="check"><input type="checkbox" name="automatic" ${printer.automatic ? 'checked' : ''}><span>Print when a deployment succeeds<small>Off: only by hand, on the page History</small></span></label>
    <label class="check"><input type="checkbox" name="turn" ${printer.turn ? 'checked' : ''}><span>Turn the label by a quarter</span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Save</button></div></form>`, true);
  const form = $('#printer-form');
  const fields = form.elements;
  const show = () => {
    const brother = fields.language.value === 'brother';
    fields.media.closest('.field').hidden = !brother;
    fields.dpi.closest('.field').hidden = brother;
    if (brother) fields.dpi.value = '300';
    if (fields.language.value === 'driver') fields.queue.value = 'yes';
  };
  fields.language.onchange = show;
  show();
  form.onsubmit = (event) => {
    event.preventDefault();
    const next = {
      id: printer.id,
      name: fields.name.value.trim(),
      sites: fields.sites.value.split(',').map((name) => name.trim()).filter(Boolean),
      language: fields.language.value,
      queue: fields.queue.value === 'yes',
      address: fields.address.value.trim(),
      dpi: Number(fields.dpi.value),
      media: fields.media.value,
      template: fields.template.value,
      automatic: fields.automatic.checked,
      copies: Number(fields.copies.value),
      turn: fields.turn.checked,
    };
    withBusy($('[type="submit"]', form), () => saveLabels({ printers: replaced(labelData.printers, next) }, `${next.name} saved`));
  };
}

// ----- template ---------------------------------------------------------------------

const labelKinds = { text: 'Text', qr: 'QR code', barcode: 'Barcode', box: 'Line or frame' };
// Which sizes an element has, with their names.
const labelSizes = {
  text: [['size', 'Letters'], ['width', 'Width']],
  qr: [['size', 'Size']],
  barcode: [['width', 'Width'], ['height', 'Height']],
  box: [['width', 'Width'], ['height', 'Height'], ['size', 'Thickness']],
};
const newLabelItem = {
  text: { text: '{ComputerName}', width: 30, height: 0, size: 5 },
  qr: { text: '{SerialNumber}', width: 0, height: 0, size: 15 },
  barcode: { text: '{SerialNumber}', width: 40, height: 8, size: 0 },
  box: { text: '', width: 30, height: 0.3, size: 0.3 },
};

function labelItemRow(item, index) {
  const number = (name, label) => `<label>${label}<input type="number" data-f="${name}" step="0.1" min="0" max="320" value="${Number(item[name])}"></label>`;
  return `<fieldset data-item="${index}"><legend>${labelKinds[item.kind]}</legend>
    ${item.kind === 'box' ? '' : `<input type="text" data-f="text" class="mono" maxlength="500" list="label-fields" aria-label="Content" value="${escapeHtml(item.text)}">`}
    <span class="label-row">${number('x', 'Left')}${number('y', 'Top')}${labelSizes[item.kind].map(([name, label]) => number(name, label)).join('')}
      ${item.kind === 'text' ? `<label>Align<select data-f="align">${['left', 'center', 'right'].map((align) => `<option value="${align}" ${align === item.align ? 'selected' : ''}>${align[0].toUpperCase()}${align.slice(1)}</option>`).join('')}</select></label>
        <label class="check"><input type="checkbox" data-f="bold" ${item.bold ? 'checked' : ''}><span>Bold</span></label>` : ''}
      <button type="button" class="icon-btn" data-l="up" title="Move up" aria-label="Move up" ${index ? '' : 'disabled'}>${icon('up', 12)}</button>
      <button type="button" class="icon-btn" data-l="remove" title="Remove" aria-label="Remove">${icon('x', 12)}</button></span></fieldset>`;
}

async function editTemplate(id) {
  const old = templateOf(id) || labelData.templates[0];
  const draft = structuredClone(old);
  if (!id) Object.assign(draft, { id: labelId(), name: '' });
  const runs = await optional('/api/finish', []);
  openModal(id ? `Template: ${old.name}` : 'New template', `<form id="template-form">
    <div class="form-grid"><div class="field"><label for="lt-name">Name</label><input type="text" id="lt-name" required maxlength="80" value="${escapeHtml(draft.name)}" placeholder="Workshop"></div>
      <div class="field"><label for="lt-sample">Preview with</label><select id="lt-sample" data-free><option value="">Sample</option>${runs.filter((run) => run.result === 'Success').slice(0, 20).map((run) => `<option value="${escapeHtml(run.id)}">${escapeHtml(run.computerName)}</option>`).join('')}</select></div>
      <div class="field"><label for="lt-width">Width in mm</label><input type="number" id="lt-width" step="0.1" min="5" max="220" required value="${Number(draft.width)}"></div>
      <div class="field"><label for="lt-height">Height in mm</label><input type="number" id="lt-height" step="0.1" min="5" max="320" required value="${Number(draft.height)}"></div></div>
    <div class="label-preview"><img id="lt-image" alt="Preview of the label"><p id="lt-problems" class="warn" role="status"></p></div>
    <datalist id="label-fields">${labelData.fields.map((name) => `<option value="{${escapeHtml(name)}}"></option>`).join('')}</datalist>
    <p class="hint">Sizes are in millimetres. Names in braces are filled in: ${labelData.fields.map((name) => `<span class="mono">{${escapeHtml(name)}}</span>`).join(' ')}</p>
    <div id="lt-items"></div>
    <div class="options">${Object.entries(labelKinds).map(([kind, label]) => `<button type="button" class="btn" data-add="${kind}">Add ${label.toLowerCase().replace('qr', 'QR')}</button>`).join('')}</div>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Save</button></div></form>`, true);
  const form = $('#template-form');
  const items = $('#lt-items');
  let timer, asked = 0;
  const preview = async () => {
    const mine = ++asked;
    try {
      const { image, problems } = await api('/api/labels/preview', { method: 'POST', quiet: true, body: { template: { ...draft, name: draft.name || 'New' }, summary: $('#lt-sample').value } });
      // An answer that was overtaken by a newer one.
      if (mine !== asked || !form.isConnected) return;
      $('#lt-image').src = image;
      $('#lt-problems').textContent = problems.join(' ');
    } catch (error) {
      if (mine === asked && form.isConnected) $('#lt-problems').textContent = error.message;
    }
  };
  const later = () => { clearTimeout(timer); timer = setTimeout(preview, 250); };
  const draw = () => { items.innerHTML = draft.items.map(labelItemRow).join(''); later(); };
  draw();
  form.oninput = (event) => {
    const input = event.target;
    const row = input.closest('[data-item]');
    if (row) draft.items[row.dataset.item][input.dataset.f] = input.type === 'checkbox' ? input.checked : input.type === 'number' ? Number(input.value) || 0 : input.value;
    draft.name = $('#lt-name').value.trim();
    draft.width = Number($('#lt-width').value) || 0;
    draft.height = Number($('#lt-height').value) || 0;
    later();
  };
  form.onclick = (event) => {
    const button = event.target.closest('[data-l], [data-add]');
    if (!button) return;
    const at = Number(button.closest('[data-item]')?.dataset.item);
    if (button.dataset.add) draft.items.push({ kind: button.dataset.add, x: 2, y: 2, bold: false, align: 'left', ...newLabelItem[button.dataset.add] });
    else if (button.dataset.l === 'remove') draft.items.splice(at, 1);
    else draft.items.splice(at - 1, 0, ...draft.items.splice(at, 1));
    draw();
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', form), () => saveLabels({ templates: replaced(labelData.templates, draft) }, `${draft.name} saved`));
  };
}
