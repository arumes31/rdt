'use strict';

// Signing in and out, and what everybody does with their own account.
// Classic scripts loaded in order by index.html: they share one global scope.

const roleNames = {
  viewer: 'Viewer', 'read-only-admin': 'Read-only admin', technician: 'Technician', manager: 'Deployment manager', admin: 'Admin', job: 'Job', agent: 'Agent',
};
const shareId = (base.match(/s\/([^/]+)\/$/) || [])[1] || '';

const accountItems = () => {
  if (state.ui?.user) {
    return ['-', { heading: state.ui.user },
      { label: 'My account', icon: 'user', href: '#/account' },
      { label: 'Sign out', icon: 'lock', run: signOut }];
  }
  return state.token ? ['-', { label: 'Lock this browser', icon: 'lock', run: signOut }] : [];
};

const viewItems = () => ['admin', 'manager', 'technician', 'read-only-admin', 'viewer'].map((role) => {
  const view = role === 'admin' ? '' : role;
  return { label: roleNames[role], checked: state.view === view, run: () => viewAs(view) };
});

// The reload also drops what the page still shows and holds of the share.
async function signOut() {
  if (!leaveRecord()) return;
  await fetch(`${base}auth/out`, { method: 'POST' }).catch(() => {});
  clearToken();
  sessionStorage.removeItem('rdt-view');
  location.reload();
}

// Calls of the sign-in itself: a wrong password is an answer here, no reason to ask again.
async function signInCall(path, body) {
  const response = await fetch(base + path, body === undefined ? {} : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || `${response.status} ${response.statusText}`);
  return data;
}

function signedIn() {
  closeModal();
  refreshShell();
  // Whoever had to sign in again in the middle of something keeps what they typed.
  if (!changedInputs().length) render();
}

let asksSignIn = false;

async function askSignIn() {
  if (asksSignIn || $('#token-form, #signin-form, #signin-ways', modalRoot)) return;
  asksSignIn = true;
  const ways = await signInCall('auth').catch(() => ({ tokens: true, private: true }));
  asksSignIn = false;
  // A proxy does not always tell the server that the way to it is encrypted. The browser knows.
  if (location.protocol === 'https:') ways.private = true;
  closeModal();
  const person = !ways.users ? '' : !ways.private
    ? `<div class="banner warn">${icon('warn', 14, 2.2)}<span>Sign in over https: here others on the network could read your password.${ways.address ? ` <a href="${escapeHtml(ways.address)}/">${escapeHtml(ways.address)}</a>` : ''}</span></div>`
    : `${ways.entra ? `<div class="signin-way"><a class="btn btn-primary" id="signin-entra" href="${base}auth/entra?share=${enc(shareId)}">Sign in with Microsoft</a></div>` : ''}
      <form id="signin-form">
        <div class="field"><label for="signin-name">User name</label><input type="text" id="signin-name" autocomplete="username" autocapitalize="none" spellcheck="false" required></div>
        <div class="field"><label for="signin-password">Password</label><input type="password" id="signin-password" autocomplete="current-password" required></div>
        <div class="field" id="signin-app" hidden><label for="signin-code">Code of your authenticator app</label><input type="text" id="signin-code" class="mono" inputmode="numeric" autocomplete="one-time-code" maxlength="7"></div>
        <p class="error" id="signin-problem" role="alert"></p>
        <div class="modal-foot"><button class="btn ${ways.entra ? '' : 'btn-primary'}" type="submit">Sign in</button></div>
      </form>`;
  const token = ways.tokens ? `<form id="token-form">
      ${ways.users ? '' : '<p>This server was started with <span class="mono">RDT_TOKEN</span>. Enter the same token to continue.</p>'}
      <div class="field"><label for="token-input">Access token</label><input id="token-input" type="password" autocomplete="off" required></div>
      <div class="modal-foot"><button class="btn ${ways.users ? '' : 'btn-primary'}" type="submit">Unlock</button></div>
    </form>` : '';
  openModal('Sign in', `<div id="signin-ways">${person}${ways.users && token ? `<details><summary>Use the access token of the server</summary>${token}</details>` : token}</div>`);
  wireSignIn();
}

function wireSignIn() {
  const form = $('#signin-form');
  if (form) {
    $('#signin-name').focus();
    form.onsubmit = (event) => {
      event.preventDefault();
      withBusy($('[type="submit"]', form), async () => {
        const password = $('#signin-password').value;
        try {
          const answer = await signInCall('auth/password', { name: $('#signin-name').value, password, code: $('#signin-code').value });
          if (answer.code) {
            $('#signin-app').hidden = false;
            $('#signin-code').required = true;
            $('#signin-code').focus();
            return;
          }
          clearToken();
          if (answer.mustChange) askNewPassword(password);
          else signedIn();
        } catch (error) {
          $('#signin-problem').textContent = error.message;
        }
      });
    };
  }
  const token = $('#token-form');
  if (token) {
    token.onsubmit = (event) => {
      event.preventDefault();
      state.token = $('#token-input').value.trim();
      if (state.token) sessionStorage.setItem('rdt-token', state.token);
      signedIn();
    };
  }
}

// `current`: the password that was just typed, so that nobody types it twice.
function askNewPassword(current = '') {
  if ($('#new-password-form', modalRoot)) return;
  closeModal();
  openModal('Choose your password', `<form id="new-password-form">
      ${current ? '<p>An admin gave you the password you just used. Choose one that only you know.</p>' : '<div class="field"><label for="np-current">Current password</label><input type="password" id="np-current" autocomplete="current-password" required></div>'}
      <div class="field"><label for="np-new">New password</label><input type="password" id="np-new" autocomplete="new-password" minlength="12" maxlength="200" required><span class="hint">At least 12 characters. Several words are easier to remember than signs.</span></div>
      <div class="field"><label for="np-again">New password again</label><input type="password" id="np-again" autocomplete="new-password" required></div>
      <p class="error" id="np-problem" role="alert"></p>
      <div class="modal-foot"><button class="btn btn-primary" type="submit">Save password</button></div></form>`);
  const form = $('#new-password-form');
  form.onsubmit = (event) => {
    event.preventDefault();
    const given = $('#np-new').value;
    if (given !== $('#np-again').value) {
      $('#np-problem').textContent = t('The two new passwords are different.');
      return;
    }
    withBusy($('[type="submit"]', form), async () => {
      try {
        await api('/api/account/password', { method: 'POST', body: { current: current || $('#np-current').value, new: given } });
        signedIn();
        toast('Password saved. Other sessions of yours were ended.');
      } catch (error) {
        $('#np-problem').textContent = error.message;
      }
    });
  };
}

const entraProblems = {
  role: 'Microsoft knows you, but you have no role for RDT there. Ask an admin to assign one.',
  unknown: 'Microsoft knows you, but you have no account here. Ask an admin to add you.',
  late: 'The sign-in took too long. Try again.',
  failed: 'The sign-in with Microsoft did not work. The log of the server says why.',
};

// Back from Microsoft without a sign-in: the address says why.
function afterEntra() {
  const why = new URLSearchParams(location.search).get('sign-in');
  if (!why) return;
  history.replaceState(null, '', location.pathname + location.hash);
  toast(entraProblems[why] || entraProblems.failed, 'error');
}

// ----- my account -----------------------------------------------------------------

let accountData = null;

const browserName = (text) => {
  const name = [['Edg/', 'Edge'], ['Firefox/', 'Firefox'], ['Chrome/', 'Chrome'], ['Safari/', 'Safari']].find(([sign]) => text.includes(sign))?.[1] || 'Browser';
  const system = ['Windows', 'Android', 'iPhone', 'iPad', 'Mac', 'Linux'].find((word) => text.includes(word));
  return system ? `${name}, ${system}` : name;
};

const sessionRows = (sessions, own, action) => sessions.map((s) => `<tr><td title="${escapeHtml(s.browser)}">${escapeHtml(browserName(s.browser))}</td><td class="mono">${escapeHtml(s.address)}</td>
  <td>${escapeHtml(formatDate(s.created))}</td><td>${s.id === own ? badge('This session', 'ok') : escapeHtml(formatDate(s.seen))}</td><td class="right">${s.id === own ? '' : action(s)}</td></tr>`).join('');

async function viewAccount() {
  const data = accountData = await api('/api/account');
  const { user } = data;
  const local = user.kind === 'local';
  setPage('My account', user.name);
  const button = (action, label, id = '') => `<button type="button" class="btn" data-action="${action}" ${id ? `data-id="${escapeHtml(id)}"` : ''}>${label}</button>`;
  const tokens = data.tokens.map((token) => {
    const over = token.expires * 1000 < Date.now();
    return `<tr><td><strong translate="no">${escapeHtml(token.name)}</strong></td><td class="mono truncate" title="${escapeHtml(token.rights.join('\n'))}">${escapeHtml(token.rights.join(' '))}</td>
      <td>${over ? badge('Expired', 'error') : escapeHtml(formatDay(token.expires))}</td><td>${token.used ? escapeHtml(formatDate(token.used)) : '<span class="muted">Never</span>'}</td><td class="right">${button('token-remove', 'Remove', token.id)}</td></tr>`;
  }).join('');
  setView(`<div class="stack">
    ${pane('Password', local ? button('password-change', 'Change password') : '', `<p class="pad">${local ? 'You sign in with a password that this server checks.' : 'You sign in with Microsoft Entra. Microsoft looks after your password and the second factor.'}</p>`)}
    ${local ? pane('Authenticator app', user.authenticator ? button('app-code-remove', 'Remove') : button('app-code-add', 'Set up'), `<p class="pad">${user.authenticator ? badge('On', 'ok') : badge('Off', 'warn')} ${user.authenticator ? 'The sign-in asks for a code of your phone.' : 'With a code of your phone nobody gets in with your password alone.'}</p>`) : ''}
    ${pane('API tokens', button('token-add', 'New token'), `<table class="g"><thead><tr><th>Name</th><th>May do</th><th>Good until</th><th>Last used</th><th></th></tr></thead><tbody>${tokens || '<tr class="none"><td colspan="5">For scripts and AI assistants that work in your name.</td></tr>'}</tbody></table>`)}
    ${pane('Sessions', data.sessions.length > 1 ? button('sessions-end', 'End all others') : '', `<table class="g"><thead><tr><th>Browser</th><th>Address</th><th>Signed in</th><th>Last seen</th><th></th></tr></thead><tbody>${sessionRows(data.sessions, data.session, (s) => button('session-end', 'End', s.id))}</tbody></table>`)}
  </div>`);
}

// A dialog with one form. `save` gets it, and its error is shown in the dialog.
function askForm(title, html, label, save) {
  openModal(title, `<form id="ask-form">${html}<p class="error" id="ask-problem" role="alert"></p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">${escapeHtml(label)}</button></div></form>`);
  const form = $('#ask-form');
  form.onsubmit = (event) => {
    event.preventDefault();
    $('#ask-problem').textContent = '';
    withBusy($('[type="submit"]', form), async () => {
      try {
        await save(form);
      } catch (error) {
        const place = $('#ask-problem');
        if (place) place.textContent = error.message;
        else toast(error.message, 'error');
      }
    });
  };
}

const passwordField = '<div class="field"><label for="ask-password">Current password</label><input type="password" id="ask-password" autocomplete="current-password" required></div>';

async function addAuthenticator() {
  const { secret, picture } = await api('/api/account/authenticator', { method: 'POST', quiet: true });
  askForm('Set up the authenticator app', `<p>Scan this code with the app on your phone, for example Microsoft Authenticator. Then enter the six digits it shows.</p>
      <div class="qr">${picture ? `<img src="${picture}" alt="QR code" width="190" height="190">` : ''}<p class="hint">Without a camera, enter this key:<br><span class="mono" translate="no">${escapeHtml(secret.replace(/(.{4})/g, '$1 ').trim())}</span></p></div>
      <div class="field"><label for="ask-code">Code of the app</label><input type="text" id="ask-code" class="mono" inputmode="numeric" autocomplete="one-time-code" maxlength="7" required></div>${passwordField}`, 'Turn on', async () => {
    await api('/api/account/authenticator', { method: 'PUT', body: { secret, code: $('#ask-code').value, password: $('#ask-password').value } });
    closeModal();
    toast('The sign-in asks for a code from now on');
    render();
  });
}

function removeAuthenticator() {
  askForm('Remove the authenticator app', `<p>From then on your password alone is enough to sign in.</p>${passwordField}`, 'Remove', async () => {
    await api('/api/account/authenticator', { method: 'DELETE', body: { password: $('#ask-password').value } });
    closeModal();
    toast('Authenticator app removed');
    render();
  });
}

function addToken() {
  const own = accountData.rights.filter((right) => right !== 'users:write');
  askForm('New API token', `<div class="form-grid">
      <div class="field"><label for="token-name">What it is for</label><input type="text" id="token-name" maxlength="80" required placeholder="Inventory script"></div>
      <div class="field"><label for="token-days">Good for</label><select id="token-days"><option value="30">30 days</option><option value="90" selected>90 days</option><option value="365">365 days</option></select></div></div>
      <fieldset><legend>May do</legend><div class="choices">${own.map((right) => `<label class="check"><input type="checkbox" name="right" value="${right}" ${right === 'view' ? 'checked disabled' : ''}><span class="mono">${right}</span></label>`).join('')}</div></fieldset>${accountData.user.kind === 'local' ? passwordField : ''}`, 'Create', async (form) => {
    const rights = $$('[name="right"]:checked', form).map((box) => box.value);
    const { token } = await api('/api/account/tokens', { method: 'POST', body: { name: $('#token-name').value, days: Number($('#token-days').value), rights, password: $('#ask-password')?.value } });
    render();
    showOnce('API token created', 'Copy it now: it is shown only this once.', token);
  });
}

// Something that nobody can look up again.
function showOnce(title, text, value) {
  openModal(title, `<p>${escapeHtml(text)}</p><pre class="code" id="once-value">${escapeHtml(value)}</pre>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button><button class="btn btn-primary" type="button" id="once-copy">Copy</button></div>`);
  $('#once-copy').onclick = () => copyText(value);
  $('#once-copy').focus();
}

const accountCall = (path, message) => reported(api(path, { method: 'DELETE' }).then(() => { toast(message); return render(); }));

const accountActions = {
  'password-change': () => askNewPassword(),
  'app-code-add': () => reported(addAuthenticator()),
  'app-code-remove': () => removeAuthenticator(),
  'token-add': () => addToken(),
  'token-remove': (element) => accountCall(`/api/account/tokens/${enc(element.dataset.id)}`, 'API token removed'),
  'session-end': (element) => accountCall(`/api/account/sessions/${enc(element.dataset.id)}`, 'Session ended'),
  'sessions-end': () => accountCall('/api/account/sessions/others', 'All other sessions ended'),
};
