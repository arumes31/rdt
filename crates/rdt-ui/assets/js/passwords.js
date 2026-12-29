'use strict';

// Passwords on request: they leave the files of the share, and PCs ask this server for them.
// Classic scripts loaded in order by index.html: they share one global scope.

let passwordData = null;

const passwordColumns = [
  { key: 'label', label: 'Password', width: 380, value: (p) => p.label, html: (p) => `<strong class="mono truncate" title="${escapeHtml(p.label)}">${escapeHtml(p.label)}</strong>` },
  { key: 'file', label: 'File', width: 240, value: (p) => p.file, html: (p) => `<span class="mono">${escapeHtml(p.file)}</span>` },
  { key: 'where', label: 'Kept', width: 190, value: (p) => (p.stored ? 'On the server' : 'Readable in the file'), html: (p) => (p.stored ? badge('On the server', 'ok') : badge('Readable in the file', 'warn')) },
];

async function viewPasswords() {
  const data = passwordData = await api('/api/passwords');
  const readable = data.places.filter((place) => place.readable).length;
  const usable = data.enabled && !data.problem;
  setPage('Passwords', data.enabled ? `kept in ${data.folder}` : 'readable in the files of the share', [
    usable ? '' : data.enabled ? '' : tool('passwords-on', 'lock', 'Keep them on the server', { main: true, need: 'server:write' }),
    usable && readable ? tool('passwords-move', 'lock', `Move ${plural(readable, 'readable password')}`, { main: true, need: 'server:write' }) : '',
    usable ? tool('passwords-off', 'refresh', 'Put them back into the files', { need: 'server:write' }) : '',
    data.problem ? tool('passwords-abandon', 'trash', 'Turn it off without the passwords', { need: 'server:write' }) : '',
  ].join(''));
  const notes = [
    data.problem && banner('error', `${data.problem}. PCs cannot deploy before the folder is back: restore it from your backup.`),
    !data.enabled && banner('info', 'Everyone who can read the share can read these passwords. Kept on the server, a PC gets them for its deployment only, and the audit trail shows each request.'),
    usable && readable && banner('warn', `${plural(readable, 'password')} ${readable === 1 ? 'is' : 'are'} readable again, for example after an edit outside this console.`),
    ...data.needs.map((need) => banner('warn', need)),
  ].filter(Boolean).join('');
  setView(`<div class="pad">${notes}</div><div id="password-list" class="fill"></div>`);
  createGrid($('#password-list'), {
    id: 'passwords',
    label: 'Passwords',
    rows: data.places,
    key: (p) => `${p.file}\n${p.key}`,
    cols: passwordColumns,
    bar: $('#page-filters'),
    open: (p) => passwordForm(p),
    menu: (p) => [
      { label: 'Replace', need: 'server:write', run: () => passwordForm(p) },
      { label: 'Copy row', run: () => copyRow(passwordColumns, p) },
    ],
    empty: { title: 'No passwords', text: 'The rules, machine records and answer files of this share have none.' },
  });
}

function passwordForm(place) {
  if (!allowed({ need: 'server:write' })) return;
  if (!place.stored) return toast(passwordData.enabled ? 'Move the readable passwords first.' : 'This password is in its file. Edit it there, or keep the passwords on the server.', 'info');
  openModal('Replace password', `<form id="password-form">
      <p class="mono">${escapeHtml(place.label)}</p><p class="hint">${escapeHtml(place.file)}. The current value is never shown.</p>
      <div class="field"><label for="password-new">New password</label><input type="password" id="password-new" autocomplete="new-password" required></div>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Replace</button></div></form>`);
  $('#password-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        await api('/api/passwords', { method: 'PUT', body: { file: place.file, key: place.key, value: $('#password-new').value } });
        toast('Password replaced');
        closeModal();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

async function switchPasswords(body, message) {
  await api('/api/passwords', { method: 'POST', body });
  toast(message);
  render();
}

function passwordsOn() {
  if (passwordData.needs.length) return toast(passwordData.needs[0], 'error');
  const count = passwordData.places.length;
  confirmRemove({
    title: 'Keep on the server',
    body: `<p>${plural(count, 'password')} ${count === 1 ? 'moves' : 'move'} from the rules, machine records and answer files into <span class="mono">${escapeHtml(passwordData.folder)}</span>. Add that folder to your backup: without it no PC can deploy.</p>
      <p>EventToken and the account that opens the share stay readable, because a PC needs them first. Change the other passwords afterwards: old backups of the share still have them.</p>`,
    also: 'All boot images in use were built with this version of RDT. Older ones deploy with empty passwords.',
    run: () => switchPasswords({ on: true, bootImages: true }, 'Passwords moved to the server'),
  });
}

function passwordsOff() {
  confirmRemove({
    title: 'Put back into the files',
    body: '<p>Everyone who can read the share can read the passwords then. The copy on the server is deleted.</p>',
    run: () => switchPasswords({ on: false }, 'Passwords are in the files again'),
  });
}

// Only for a folder that is lost for good. When it comes back, everything works again without this.
function passwordsAbandon() {
  confirmRemove({
    title: 'Turn it off',
    body: '<p>The passwords are lost. Their places in the rules, machine records and answer files stay empty until you enter new ones, and PCs deploy without them.</p>',
    also: 'The folder with the passwords is gone, and there is no backup of it.',
    run: () => switchPasswords({ on: false, abandon: true }, 'Passwords on request is off'),
  });
}
