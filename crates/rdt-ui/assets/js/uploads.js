'use strict';

// Upload installers from this computer into the folder of an application.
// Classic scripts loaded in order by index.html: they share one global scope.

// Windows and macOS leave these in folders. No installer needs them.
const skippedFiles = /(^|\/)(thumbs\.db|desktop\.ini|\.ds_store)$/i;
const UPLOAD_LANES = 3; // Files at once: many small ones wait for the server, not for the network.

let uploadRunning = null; // AbortController of the upload in the open dialog.
window.addEventListener('beforeunload', (event) => { if (uploadRunning) event.preventDefault(); });

// Files as [{ path, file }]. The one folder around everything is not part of the application.
function namedFiles(list) {
  const entries = list.filter(({ path }) => !skippedFiles.test(path));
  const roots = new Set(entries.map(({ path }) => (path.includes('/') ? path.split('/')[0] : '')));
  const root = roots.size === 1 && [...roots][0];
  return { files: root ? entries.map(({ path, file }) => ({ path: path.slice(root.length + 1), file })) : entries, name: root || '' };
}

async function droppedFiles(transfer) {
  const out = [];
  const read = async (entry) => {
    if (entry.isFile) {
      const file = await new Promise((resolve, reject) => { entry.file(resolve, reject); });
      out.push({ path: entry.fullPath.replace(/^\//, ''), file });
      return;
    }
    const reader = entry.createReader();
    // The browser hands a folder over in portions until one is empty.
    for (;;) {
      const part = await new Promise((resolve, reject) => { reader.readEntries(resolve, reject); });
      if (!part.length) return;
      for (const child of part) await read(child);
    }
  };
  // Asked for at once: after the first wait the browser forgets what was dropped.
  const entries = [...transfer.items].map((item) => item.webkitGetAsEntry?.()).filter(Boolean);
  for (const entry of entries) await read(entry);
  return out;
}

const pause = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

// Send what is missing. `session` is the answer to the start of the upload.
async function sendFiles(session, files, signal, progress) {
  const received = [...session.received];
  const waiting = session.files.map((entry, number) => number).filter((number) => received[number] < session.files[number].size);
  const lane = async () => {
    for (let number = waiting.shift(); number !== undefined; number = waiting.shift()) {
      const { size, path } = session.files[number];
      let failed = 0;
      while (received[number] < size) {
        const from = received[number];
        const piece = files.get(path).slice(from, from + session.chunk);
        try {
          const response = await request(`/api/uploads/${session.id}/files/${number}?offset=${from}`, { method: 'PUT', body: piece, signal });
          received[number] = (await response.json()).received;
          failed = 0;
        } catch (error) {
          signal.throwIfAborted();
          failed += 1;
          // A refusal stays one. A broken connection or a busy server may be over soon.
          if (failed > 6 || (error.status && error.status < 500 && error.status !== 409)) throw error;
          if (error.status !== 409) await pause(1000 * failed);
          signal.throwIfAborted();
          const now = await request(`/api/uploads/${session.id}`, { signal }).then((r) => r.json()).catch(() => null);
          if (now) received[number] = now.received[number];
        }
        progress(received);
      }
    }
  };
  progress(received);
  await Promise.all(Array.from({ length: UPLOAD_LANES }, lane));
}

// `app` is the application that gets the files; without one the dialog makes a new application.
async function uploadForm(app = null) {
  const open = app ? (await optional('/api/uploads', [])).find((entry) => catalogKey(entry.application) === catalogKey(app.guid)) : null;
  openModal(app ? `Upload files: ${app.name}` : 'Upload an installer', `<form id="upload-form">
      ${app ? '' : `<div class="field"><label for="upload-name">Name of the application</label><input type="text" id="upload-name" required maxlength="120" placeholder="7-Zip"></div>`}
      ${open ? `<div class="banner info"><span>An upload from ${formatDate(open.started)} stopped at ${Math.floor((open.received / Math.max(1, open.size)) * 100)} %. Choose the same files to go on.</span><span class="grow"></span><button type="button" class="btn" id="upload-discard">Discard it</button></div>` : ''}
      <div id="upload-drop" class="drop"><p>Drop files or a folder here</p><div class="inline-actions">
        <button type="button" class="btn" id="upload-files">Choose files</button><button type="button" class="btn" id="upload-folder">Choose a folder</button></div>
        <input type="file" id="upload-pick" multiple hidden><input type="file" id="upload-pick-folder" webkitdirectory hidden></div>
      <p id="upload-chosen" class="hint" role="status">The files go into the folder of the application on the share. PCs see them when the upload is complete.</p>
      <div id="upload-progress" hidden><progress max="1" value="0" aria-label="Upload"></progress><span id="upload-text" class="mono"></span></div>
      <div id="upload-conflict"></div>
      <div class="modal-foot"><button class="btn" type="button" id="upload-cancel">Cancel</button><button class="btn btn-primary" type="submit" disabled>Upload</button></div></form>`);
  const form = $('#upload-form');
  const submit = $('[type="submit"]', form);
  let chosen = [];
  let session = null;
  let target = app;
  let made = false; // By this dialog, and still without a file.

  const removeMade = async () => {
    if (!made) return;
    made = false;
    // The answer to the start of the upload may never have come here.
    for (const entry of await optional('/api/uploads', [])) {
      if (entry.application === target.guid) await api(`/api/uploads/${entry.id}`, { method: 'DELETE' }).catch(() => {});
    }
    await api(`/api/applications/${enc(target.guid)}`, { method: 'DELETE' });
    undoIds.length = 0; // Made and removed again: there is nothing to take back.
    renderWhenIdle('applications');
  };

  const choose = (list) => {
    const { files, name } = namedFiles(list);
    chosen = files;
    const size = files.reduce((sum, { file }) => sum + file.size, 0);
    $('#upload-chosen').textContent = files.length ? `${plural(files.length, 'file')}, ${formatBytes(size)}` : 'There is no file in it.';
    submit.disabled = !files.length;
    const field = $('#upload-name');
    if (field && !field.value) field.value = name || (files.length ? files[0].path.replace(/\.[^.]+$/, '').replace(/[-_ ]?(setup|installer?|x64|x86|win(32|64)?)\b/gi, '').trim() : '');
  };
  const picked = (event) => choose([...event.target.files].map((file) => ({ path: file.webkitRelativePath || file.name, file })));
  $('#upload-files').onclick = () => $('#upload-pick').click();
  $('#upload-folder').onclick = () => $('#upload-pick-folder').click();
  $('#upload-pick').onchange = picked;
  $('#upload-pick-folder').onchange = picked;
  const drop = $('#upload-drop');
  drop.ondragover = (event) => { event.preventDefault(); drop.classList.add('over'); };
  drop.ondragleave = () => drop.classList.remove('over');
  drop.ondrop = async (event) => {
    event.preventDefault();
    drop.classList.remove('over');
    if (uploadRunning) return;
    try {
      choose(await droppedFiles(event.dataTransfer));
    } catch (error) {
      toast(`The dropped files cannot be read: ${error.message}`, 'error');
    }
  };
  if (open) {
    $('#upload-discard').onclick = async (event) => {
      try {
        await api(`/api/uploads/${open.id}`, { method: 'DELETE' });
        event.target.closest('.banner').remove();
      } catch (error) {
        toast(error.message, 'error');
      }
    };
  }

  // Closing the dialog only stops: the same files chosen again go on from there.
  form.addEventListener('dismiss', () => {
    if (!uploadRunning) {
      if (!session) reported(removeMade()); // The server refused the files.
      return;
    }
    uploadRunning.abort();
    uploadRunning = null;
    toast('Upload stopped. Choose the same files again to go on.', 'info');
  });
  $('#upload-cancel').onclick = async () => {
    const started = uploadRunning;
    const running = session;
    uploadRunning = null;
    started?.abort();
    closeModal();
    if (!running) return;
    try {
      await api(`/api/uploads/${running.id}`, { method: 'DELETE' }).catch((error) => { if (error.status !== 404) throw error; });
      await removeMade();
      toast('Upload cancelled', 'info');
    } catch (error) {
      toast(error.message, 'error');
    }
  };

  const publish = async (replace) => {
    const { files, installers } = await api(`/api/uploads/${session.id}/publish`, { method: 'POST', body: { replace } });
    session = null;
    made = false;
    uploadRunning = null;
    toast(`${plural(files, 'file')} uploaded to ${target.name}`);
    if (!form.isConnected) return;
    if (installers.length) commandForm(target, installers);
    else await render();
  };

  form.onsubmit = async (event) => {
    event.preventDefault();
    const controller = new AbortController();
    uploadRunning = controller;
    form.dataset.busy = '';
    submit.disabled = true;
    drop.hidden = true;
    $('.banner', form)?.remove();
    $('#upload-progress').hidden = false;
    const total = chosen.reduce((sum, { file }) => sum + file.size, 0);
    const bar = $('#upload-progress progress');
    let first = null;
    const progress = (received) => {
      const done = received.reduce((sum, bytes) => sum + bytes, 0);
      first ||= { done, at: Date.now() };
      const seconds = (Date.now() - first.at) / 1000;
      const speed = seconds > 1 ? (done - first.done) / seconds : 0;
      bar.value = total ? done / total : 1;
      $('#upload-text').textContent = `${formatBytes(done)} of ${formatBytes(total)}${speed > 0 ? `, ${formatBytes(speed)}/s` : ''}`;
    };
    try {
      if (!target) {
        target = await api('/api/applications', { method: 'POST', body: { name: $('#upload-name').value.trim() } });
        made = true;
        // Cancelled while the server made it.
        if (controller.signal.aborted) return await removeMade();
        $('#upload-name').disabled = true;
      }
      session = await api('/api/uploads', { method: 'POST', signal: controller.signal, body: { application: target.guid,
        files: chosen.map(({ path, file }) => ({ path, size: file.size, modified: file.lastModified })) } });
      await sendFiles(session, new Map(session.files.map((entry, number) => [entry.path, chosen[number].file])), controller.signal, progress);
      if (controller.signal.aborted) return;
      await publish(false);
    } catch (error) {
      if (controller.signal.aborted) return;
      uploadRunning = null;
      delete form.dataset.busy;
      if (session && error.status === 409 && error.message.includes('already there')) {
        $('#upload-conflict').innerHTML = `${banner('warn', `${error.message[0].toUpperCase()}${error.message.slice(1)}.`)}<div class="inline-actions"><button type="button" class="btn btn-err" id="upload-replace">Replace these files</button></div>`;
        $('#upload-replace').onclick = (click) => withBusy(click.target, async () => {
          try {
            await publish(true);
          } catch (failure) {
            toast(failure.message, 'error');
          }
        });
        $('#upload-replace').focus();
        return;
      }
      drop.hidden = false;
      submit.disabled = false;
      submit.textContent = 'Go on';
      toast(error.message, 'error');
    }
  };
}

// The command lines that probably install without questions. Nothing is changed before the button.
function commandForm(app, installers) {
  openModal('Command line', `<form id="command-form"><p>RDT found these installers. Test the command line once: it must finish without a question.</p>
      <div class="choices">${installers.map((entry, index) => `<label class="check"><input type="radio" name="installer" value="${index}" ${index ? '' : 'checked'}>
        <span><b class="mono">${escapeHtml(entry.file)}</b> ${entry.sure ? badge(entry.kind) : badge('Unknown kind, a guess', 'warn')}<small class="mono">${escapeHtml(entry.commandLine)}</small></span></label>`).join('')}</div>
      ${app.commandLine ? `<p class="hint">Now: <span class="mono">${escapeHtml(app.commandLine)}</span></p>` : ''}
      <div class="modal-foot"><button class="btn" type="button" id="command-skip">Leave it as it is</button><button class="btn btn-primary" type="submit">Use this command line</button></div></form>`, true);
  $('#command-skip').onclick = () => { closeModal(); render(); };
  $('#command-form').onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const { commandLine } = installers[Number(form.elements.installer.value)];
    withBusy($('[type="submit"]', form), async () => {
      try {
        const [current, { folder }] = await Promise.all([api('/api/applications'), api(`/api/applications/${enc(app.guid)}/installers`)]);
        const fresh = current.find((entry) => catalogKey(entry.guid) === catalogKey(app.guid)) || app;
        await api(`/api/applications/${enc(app.guid)}`, { method: 'PUT', body: { ...fresh, commandLine, workingDirectory: folder } });
        toast('Command line saved');
        rememberOpen('applications', app.guid);
        if (currentRoute().name === 'applications') await render();
        else location.hash = '#/applications';
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

async function suggestCommand(app) {
  try {
    const { installers } = await api(`/api/applications/${enc(app.guid)}/installers`);
    if (installers.length) commandForm(app, installers);
    else toast('There is no installer in the folder of this application.', 'error');
  } catch (error) {
    showError(error);
  }
}
