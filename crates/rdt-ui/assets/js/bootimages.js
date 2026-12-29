'use strict';

// Boot images: build WinPE on the server, publish it for network boot, go back, and what PCs get from it.
// Classic scripts loaded in order by index.html: they share one global scope.

let bootData = null;

const bootFile = (file) => file && `<span class="mono">${escapeHtml(file.path)}</span>, ${formatBytes(file.bytes)}, ${escapeHtml(formatDate(file.time))}`;
const versionText = (version) => version && [version.built ? formatDate(version.built) : 'unknown date', version.report && formatBytes(version.report.bytes), version.note || 'not built here'].filter(Boolean).join(', ');

function bootParts(report) {
  if (!report) return '';
  return `<table class="g mt"><thead><tr><th class="wide">Part of the boot image</th><th class="num">Over the network</th><th class="num">Unpacked</th><th class="num">Files</th></tr></thead>
    <tbody>${report.parts.map((part) => `<tr><td class="wide">${escapeHtml(part.name)}</td><td class="num">${formatBytes(part.stored)}</td><td class="num">${formatBytes(part.size)}</td><td class="num">${formatCount(part.files)}</td></tr>`).join('')}</tbody></table>`;
}

function bootPublished({ published, publishVariable }) {
  if (!published && publishVariable !== 'RDT_PXE_ROOT') {
    return `<div class="pad">${banner('info', `This share has no folder for network boot of its own. Set ${publishVariable} to one and restart the server.`)}</div>`;
  }
  if (!published) {
    return `<div class="pad">${banner('info', 'There is no folder for network boot. Set RDT_PXE_ROOT to the folder of rdt pxe serve, or RDT_SITES_BOOT for other sites, and restart the server.')}</div>`;
  }
  const { current, previous, image } = published;
  return `<div class="pad">${published.problems.map((text) => banner('error', text)).join('')}${facts([
    ['Folder', `<span class="mono">${escapeHtml(published.folder)}</span>`],
    ['Published', escapeHtml(versionText(current) || (image && `${formatDate(image.time)}, ${formatBytes(image.bytes)}, not built here`) || '')],
    ['Version before', escapeHtml(versionText(previous) || '')],
    ['Boot manager CA 2023', published.has2023 ? badge('Available', 'ok') : badge('Not in these boot files', 'warn')],
  ])}</div>${bootParts(current?.report)}`;
}

function bootSettings({ settings, scratchChoices, driverFolders, base, image, iso, folder }) {
  // A folder that is gone stays on the list, so that it can be taken off.
  const folders = [...new Set([...driverFolders, ...settings.drivers])];
  const check = (name, label, hint) => `<label class="check"><input type="checkbox" name="${name}" ${settings[name] ? 'checked' : ''}><span>${label}<small>${hint}</small></span></label>`;
  return `<form id="boot-form" class="pad" data-edit="images:write">
    <fieldset><legend>Drivers for WinPE</legend>
      ${folders.map((name) => `<label class="check"><input type="checkbox" name="driver" value="${escapeHtml(name)}" ${settings.drivers.includes(name) ? 'checked' : ''}><span class="mono">${escapeHtml(name.replaceAll('/', '\\'))}${driverFolders.includes(name) ? '' : ' (missing)'}</span></label>`).join('') || '<p class="muted">No driver folders. Put drivers into Boot\\Drivers\\&lt;name&gt; of the share.</p>'}
      <p class="hint">Only what PCs need to reach the network and their disk. Everything here is loaded by every PC at every start.</p>
    </fieldset>
    ${check('slim', 'Slim image', 'Leaves out PowerShell languages and WPF, tools for other processors, and drivers other than network, storage, USB and keyboard. Try it on one PC first.')}
    ${check('publish', 'Publish for network boot', 'The version before stays, to go back to')}
    ${check('iso', 'Also build an ISO', 'It starts WinPE, which then connects to the share')}
    ${check('prompt', 'The ISO waits for a key before it starts', 'Without it, a PC with the ISO in its drive always starts from it')}
    <div class="form-grid">
      <div class="field"><label for="boot-ca">The ISO starts with the boot manager of</label><select id="boot-ca" name="mediaCa">${[['2011', 'Windows Production PCA 2011'], ['2023', 'Windows UEFI CA 2023']].map(([value, label]) => `<option value="${value}" ${value === settings.mediaCa ? 'selected' : ''}>${label}</option>`).join('')}</select></div>
      <div class="field"><label for="boot-scratch">Scratch space (MB)</label><select id="boot-scratch" name="scratch">${scratchChoices.map((size) => `<option ${size === settings.scratch ? 'selected' : ''}>${size}</option>`).join('')}</select></div>
    </div>
    <button type="submit" class="btn btn-primary" data-need="images:write">Save</button>
    ${facts([
    ['Folder on the server', `<span class="mono">${escapeHtml(folder)}</span>`],
    ['WinPE with packages', bootFile(base)],
    ['Boot image', bootFile(image)],
    ['ISO', bootFile(iso)],
  ])}</form>`;
}

const bootLoader = ({ published }) => `<form id="boot-loader" class="pad" data-edit="images:write">
    <p>The firmware of a PC starts only a boot manager whose signer it trusts. New PCs may trust only CA 2023, old ones only PCA 2011. A PC does not tell before it starts.</p>
    <div class="field"><label for="loader-default">Boot manager for all PCs</label><select id="loader-default"><option value="2011" ${published.defaultCa === '2011' ? 'selected' : ''}>Windows Production PCA 2011</option><option value="2023" ${published.defaultCa === '2023' ? 'selected' : ''} ${published.has2023 || published.defaultCa === '2023' ? '' : 'disabled'}>Windows UEFI CA 2023</option></select></div>
    <div class="field"><label for="loader-macs">Exceptions, one PC per line</label><textarea id="loader-macs" class="code" rows="4" placeholder="52:54:00:12:34:56=2023">${escapeHtml(published.macs.map(([mac, ca]) => `${mac}=${ca}`).join('\n'))}</textarea>
      <span class="hint">MAC address of the network card, then 2011 or 2023. A site can have its own choice for all its PCs, see Sites.</span></div>
    <button type="submit" class="btn" data-need="images:write">Save</button></form>`;

const bootTuning = ({ published }) => `<form id="boot-tuning" class="pad" data-edit="images:write">
    <p>Without a rule, PCs load the image in blocks of 4096 bytes, 16 at a time. Change that for PCs that load slowly, and compare below.</p>
    <div class="field"><label for="tuning-text">Rules: who = block size, window size</label><textarea id="tuning-text" class="code" rows="6">${escapeHtml(published.tuning)}</textarea>
      <span class="hint">For example 52:54:00=1456,8 for all network cards that begin like this. adapt=yes halves the window of a PC that lost many blocks.</span></div>
    <button type="submit" class="btn" data-need="images:write">Save</button></form>`;

function bootTransfers({ published }) {
  const rows = published.transfers.map((t) => {
    const speed = t.seconds > 0 && t.bytes ? `${(t.bytes / 1048576 / t.seconds).toFixed(1)} MB/s` : '';
    return `<tr><td class="mono">${escapeHtml(formatDate(t.time))}</td><td class="mono">${escapeHtml(t.address)}</td><td class="mono">${escapeHtml(t.mac)}</td><td class="mono">${escapeHtml(t.file)}</td>
      <td class="num">${t.bytes ? formatBytes(t.bytes) : ''}</td><td class="num">${t.block ? `${t.block} x ${t.window}` : ''}</td><td class="num">${t.seconds ? `${t.seconds.toFixed(1)} s` : ''}</td><td class="num">${speed}</td><td class="num">${t.bytes ? t.resent : ''}</td>
      <td class="wide"><span class="truncate ${t.note ? 'warn' : ''}" title="${escapeHtml(t.note)}">${escapeHtml(t.note)}</span></td></tr>`;
  }).join('');
  return `<table class="g"><thead><tr><th>Time</th><th>PC</th><th>MAC address</th><th>File</th><th class="num">Size</th><th class="num">Block x window</th><th class="num">Took</th><th class="num">Speed</th><th class="num" title="Blocks that were sent more than once">Resent</th><th class="wide">Note</th></tr></thead>
    <tbody>${rows || '<tr class="none"><td colspan="10">No transfers yet. They show up here when rdt pxe serve reads from this folder. Agents of other sites write theirs to their own log.</td></tr>'}</tbody></table>`;
}

const bootBar = () => bootData.active.map((run) => runBar('boot-image', run)).join('');

async function viewBootImages() {
  bootData = await api('/api/boot');
  const { published, last, missing, steps } = bootData;
  setPage('Boot images', last ? `last build: ${last.text || last.outcome}` : 'WinPE with the engine, for network boot and ISO', [
    tool('boot-build', 'play', 'Build', { main: true, need: 'images:write' }),
    ...(published?.previous ? [tool('boot-restore', 'clock', 'Go back to the version before', { need: 'images:write' })] : []),
    tool('', 'clock', 'Schedule and logs', { href: '#/jobs/boot-image' }),
  ].join(''));
  setView(`<div id="boot-run">${bootBar()}</div>
    ${missing.map((text) => banner('warn', text)).join('')}
    <div class="boot">
      ${pane('Published', '', bootPublished(bootData))}
      ${pane('What to build', `<span class="muted truncate" title="${escapeHtml(steps.join(', '))}">${escapeHtml(steps.join(', '))}</span>`, bootSettings(bootData))}
      ${published ? pane('Boot manager', '', bootLoader(bootData)) + pane('Block and window size', '', bootTuning(bootData)) + pane('Last network starts', '', `<div id="boot-transfers">${bootTransfers(bootData)}</div>`) : ''}
    </div>`);
  lockForms();
  $$('.boot form').forEach((form) => guardInput(form));
  const send = (id, path, body, done) => {
    const form = $(id);
    if (form) form.onsubmit = (event) => {
      event.preventDefault();
      const sent = inputState(form);
      withBusy($('[type="submit"]', form), async () => {
        try {
          await api(path, { method: 'PUT', body: body(form) });
          guardInput(form, sent);
          toast(done);
          renderWhenIdle('boot-images');
        } catch (error) {
          toast(error.message, 'error');
        }
      });
    };
  };
  send('#boot-form', '/api/boot', (form) => ({
    drivers: $$('[name="driver"]:checked', form).map((field) => field.value),
    slim: form.elements.slim.checked,
    publish: form.elements.publish.checked,
    iso: form.elements.iso.checked,
    prompt: form.elements.prompt.checked,
    mediaCa: form.elements.mediaCa.value,
    scratch: Number(form.elements.scratch.value),
  }), 'Saved. The next build uses it.');
  send('#boot-loader', '/api/boot/loader', () => ({ defaultCa: $('#loader-default').value, exceptions: $('#loader-macs').value }), 'Saved. It applies to the next PC that starts.');
  send('#boot-tuning', '/api/boot/tuning', () => ({ text: $('#tuning-text').value }), 'Saved. It applies to the next PC that starts.');
  keepLoading(async () => {
    const before = bootData.active.length;
    bootData = await api('/api/boot');
    const bar = $('#boot-run');
    const html = bootBar();
    if (bar.dataset.html !== html) {
      // Only what changed is drawn again, or the Cancel button would lose the focus.
      const focused = bar.contains(document.activeElement);
      bar.dataset.html = html;
      bar.innerHTML = html;
      if (focused) $('[data-run]', bar)?.focus();
    }
    const starts = $('#boot-transfers');
    if (starts && bootData.published && !marksText(starts)) starts.innerHTML = bootTransfers(bootData);
    if (bootData.active.length < before) {
      const ended = bootData.last;
      if (ended) toast(`Boot image: ${ended.text || ended.outcome}`, ended.outcome === 'failed' ? 'error' : 'ok');
      renderWhenIdle('boot-images');
    }
    return bootData.active.length > 0;
  }, bootData.active.length > 0);
}

function buildBootImage() {
  if (changedInputs().length) return toast('Save the settings first: the build uses the saved ones.', 'error');
  const { base, steps, missing } = bootData;
  openModal('Build the boot image', `<form id="build-form">
    ${missing.map((text) => banner('warn', text)).join('')}
    <p>${escapeHtml(steps.length ? `The server does this, one after the other: ${steps.join(', ')}.` : 'This server cannot build with the saved settings.')}</p>
    ${base ? '<label class="check"><input type="checkbox" id="build-base"><span>Build WinPE itself anew<small>After an update of the Windows ADK, or to change the scratch space of an image built without DISM. Takes about 10 minutes more.</small></span></label>' : ''}
    <p class="hint">It goes on when you close this page. PCs get the published image until the new one is complete.</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" ${missing.length ? 'disabled' : ''}>Build</button></div></form>`);
  $('#build-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('#build-form [type="submit"]'), async () => {
      try {
        await api('/api/boot/build', { method: 'POST', body: { newBase: Boolean($('#build-base')?.checked) } });
        closeModal();
        toast('The build has started');
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

function restoreBootImage() {
  const { current, previous } = bootData.published;
  openModal('Go back to the version before', `<form id="restore-form">
    ${facts([['Published now', escapeHtml(versionText(current) || '')], ['Will be published', escapeHtml(versionText(previous))]])}
    <p>PCs that start from now on get that version, also at the sites. The one published now becomes the version before, so you can return to it.</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Go back</button></div></form>`);
  $('#restore-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('#restore-form [type="submit"]'), async () => {
      try {
        await api('/api/boot/restore', { method: 'POST' });
        closeModal();
        toast('The version before is published again');
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}
