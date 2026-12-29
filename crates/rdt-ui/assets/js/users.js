'use strict';

// Users, profiles and how people sign in.
// Classic scripts loaded in order by index.html: they share one global scope.

let userData = null;

const profileName = (id) => userData.profiles.find((profile) => profile.id === id)?.name || id;
const kindNames = { local: 'Local', entra: 'Microsoft Entra' };

const userState = (user) => (!user.active ? ['Disabled', 'error']
  : user.kind === 'entra' && !user.bound ? ['Waits for the first sign-in', 'info']
    : user.mustChange ? ['First password', 'warn'] : ['Active', 'ok']);

const userColumns = [
  { key: 'name', label: 'User name', width: 220, value: (u) => u.name, html: (u) => `<strong>${escapeHtml(u.name)}</strong>` },
  { key: 'display', label: 'Name', width: 190, value: (u) => u.display },
  { key: 'profile', label: 'Profile', width: 170, value: (u) => profileName(u.profile), html: (u) => `<span class="badge">${escapeHtml(profileName(u.profile))}</span>` },
  { key: 'kind', label: 'Signs in with', width: 130, value: (u) => kindNames[u.kind], html: (u) => `<span class="badge">${kindNames[u.kind]}</span>` },
  { key: 'state', label: 'State', width: 190, value: (u) => userState(u)[0], html: (u) => badge(...userState(u)) },
  { key: 'app', label: 'Authenticator', width: 110, value: (u) => (u.authenticator ? 'On' : u.kind === 'entra' ? 'Microsoft' : 'Off'), html: (u) => (u.authenticator ? badge('On', 'ok') : `<span class="muted">${u.kind === 'entra' ? 'Microsoft' : 'Off'}</span>`) },
  { key: 'sessions', label: 'Sessions', width: 80, num: true, value: (u) => u.sessions },
  { key: 'tokens', label: 'API tokens', width: 90, num: true, value: (u) => u.tokens },
  { key: 'last', label: 'Last sign-in', width: 160, filter: false, time: true, value: (u) => u.lastSignIn || 0 },
];

async function viewUsers([part] = []) {
  userData = await api('/api/users');
  if (part === 'profiles') return viewProfiles();
  if (part === 'sign-in') return viewSignIn();
  const { users } = userData;
  setPage('Users', plural(users.length, 'user'), `${tool('user-new', 'plus', 'New user', { main: true, need: 'users:write' })}${tool('grid-export', 'download', 'Export grid')}`);
  setView(`${users.length ? '' : `<div class="pad">${banner('info', 'Nobody signs in with a name yet. Add an admin first, then sign in as that admin.')}</div>`}<div id="user-list" class="fill"></div>`);
  const grid = createGrid($('#user-list'), {
    id: 'users',
    label: 'Users',
    rows: users,
    key: (u) => String(u.id),
    cols: userColumns,
    bar: $('#page-filters'),
    chips: [{ id: 'off', label: 'Disabled', test: (u) => !u.active }, { id: 'in', label: 'Signed in', test: (u) => u.sessions > 0 }],
    open: (u) => (can('users:write') ? userForm(u) : showSessions(u)),
    menu: (u) => [
      { label: 'Edit', need: 'users:write', run: () => userForm(u) },
      { label: 'Show sessions', run: () => showSessions(u) },
      ...(u.tokens ? [{ label: 'Remove API tokens', need: 'users:write', run: () => removeTokens(u) }] : []),
      ...(u.id === userData.me ? [] : [
        ...(u.kind === 'local' ? [{ label: 'New first password', need: 'users:write', run: () => resetPassword(u) }] : []),
        ...(u.authenticator ? [{ label: 'Remove authenticator app', need: 'users:write', run: () => resetAuthenticator(u) }] : []),
        '-',
        { label: 'Delete', danger: true, need: 'users:write', run: () => deleteUser(u) },
      ]),
    ],
    empty: { title: 'No users', text: 'Everybody uses the access tokens of the server.', action: tool('user-new', 'plus', 'New user', { main: true, need: 'users:write' }) },
  });
  exportGrid = () => grid.export('rdt-users.csv');
}

const profileOptions = (chosen) => userData.profiles.map((p) => `<option value="${escapeHtml(p.id)}" ${p.id === chosen ? 'selected' : ''}>${escapeHtml(p.name)}</option>`).join('');

function userForm(user = null) {
  const first = !user && !userData.users.length;
  const entra = userData.signIn.entra.on;
  const kind = user?.kind || 'local';
  const pinned = user ? user.pinned : false;
  askForm(user ? user.name : 'New user', `<div class="form-grid">
      ${user ? '' : `<div class="field"><label for="user-kind">Signs in with</label><select id="user-kind"><option value="local">A password, checked here</option>${entra ? '<option value="entra">Microsoft Entra</option>' : ''}</select></div>
      <div class="field"><label for="user-name">User name</label><input type="text" id="user-name" autocapitalize="none" spellcheck="false" autocomplete="off" maxlength="120" required><span class="hint" id="user-name-hint"></span></div>`}
      <div class="field"><label for="user-display">Name</label><input type="text" id="user-display" autocomplete="off" maxlength="80" value="${escapeHtml(user?.display || '')}"></div>
      <div class="field"><label for="user-profile">Profile</label><select id="user-profile">${profileOptions(user?.profile || (first ? 'admin' : 'viewer'))}</select></div></div>
      <label class="check" id="user-pin" ${kind === 'entra' ? '' : 'hidden'}><input type="checkbox" id="user-pinned" ${pinned ? 'checked' : ''}><span>Keep this profile<small>Otherwise the role in Entra decides at each sign-in.</small></span></label>
      ${user && user.id !== userData.me ? `<label class="check"><input type="checkbox" id="user-active" ${user.active ? 'checked' : ''}><span>May sign in</span></label>` : ''}
      <p class="hint" id="user-profile-hint"></p>`, user ? 'Save' : 'Create', async () => {
    const body = { display: $('#user-display').value, profile: $('#user-profile').value, pinned: $('#user-pinned').checked, active: $('#user-active')?.checked ?? true };
    if (user) {
      await api(`/api/users/${user.id}`, { method: 'PUT', body });
      closeModal();
      toast('User saved');
      return render();
    }
    const name = $('#user-name').value.trim();
    const { password } = await api('/api/users', { method: 'POST', body: { ...body, name, kind: $('#user-kind').value } });
    await render();
    if (password) showFirstPassword(name, password);
    else closeModal();
  });
  const hint = () => {
    const profile = userData.profiles.find((p) => p.id === $('#user-profile').value);
    $('#user-profile-hint').innerHTML = profile.rights.map((key) => `<span>${escapeHtml(rightOf(key).title)}</span>`).join(' · ');
    const microsoft = $('#user-kind')?.value === 'entra';
    if (!user) {
      $('#user-pin').hidden = !microsoft;
      $('#user-name-hint').textContent = microsoft ? t('The address this person signs in with at Microsoft.') : '';
    }
  };
  $('#ask-form').addEventListener('change', hint);
  hint();
}

const rightOf = (key) => userData.rights.find((right) => right.key === key) || { title: key, group: '' };

const showFirstPassword = (name, password) => showOnce(`First password of ${name}`, 'Hand it over yourself. It is good for 7 days and shown only this once. The first sign-in asks for a new one.', password);

function resetPassword(user) {
  confirmRemove({
    title: 'New first password',
    body: `<p><b>${escapeHtml(user.name)}</b> gets a new password for the next sign-in. The old one stops working at once. All sessions end, and the API tokens are removed.</p>`,
    run: async () => {
      const { password } = await api(`/api/users/${user.id}/password`, { method: 'POST' });
      await render();
      showFirstPassword(user.name, password);
    },
  });
}

function removeTokens(user) {
  confirmRemove({
    title: 'Remove API tokens',
    body: `<p>Scripts with an API token of <b>${escapeHtml(user.name)}</b> stop working at once.</p>`,
    run: async () => {
      await api(`/api/users/${user.id}/tokens`, { method: 'DELETE' });
      toast('API tokens removed');
      render();
    },
  });
}

function resetAuthenticator(user) {
  confirmRemove({
    title: 'Remove authenticator app',
    body: `<p><b>${escapeHtml(user.name)}</b> signs in with the password alone until the app is set up again. All sessions end.</p>`,
    run: async () => {
      await api(`/api/users/${user.id}/authenticator`, { method: 'DELETE' });
      toast('Authenticator app removed');
      render();
    },
  });
}

function deleteUser(user) {
  confirmRemove({
    title: 'Delete user',
    body: `<p><b>${escapeHtml(user.name)}</b> can no longer sign in, and the API tokens of this user stop working. The audit trail keeps the name.</p>`,
    run: async () => {
      await api(`/api/users/${user.id}`, { method: 'DELETE' });
      toast('User deleted');
      render();
    },
  });
}

async function showSessions(user) {
  try {
    const sessions = await api(`/api/users/${user.id}/sessions`);
    openModal(`Sessions of ${user.name}`, `<table class="g"><thead><tr><th>Browser</th><th>Address</th><th>Signed in</th><th>Last seen</th><th></th></tr></thead>
        <tbody>${sessionRows(sessions, '', () => '') || '<tr class="none"><td colspan="5">Not signed in.</td></tr>'}</tbody></table>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button>${sessions.length ? '<button class="btn btn-err" type="button" id="end-sessions" data-need="users:write">End all sessions</button>' : ''}</div>`, true);
    const button = $('#end-sessions');
    if (button) {
      button.onclick = () => withBusy(button, () => reported(api(`/api/users/${user.id}/sessions`, { method: 'DELETE' }).then(() => {
        closeModal();
        toast('Sessions ended');
        return render();
      })));
    }
  } catch (error) {
    showError(error);
  }
}

// ----- profiles --------------------------------------------------------------------

function viewProfiles() {
  const { profiles, rights } = userData;
  setPage('Profiles', 'what each profile may do', tool('user-profile-new', 'plus', 'New profile', { main: true, need: 'users:write' }));
  let group = '';
  const cell = (profile, right) => {
    const on = profile.rights.includes(right.key);
    return `<td class="center ${on ? 'ok' : 'muted'}">${icon(on ? 'check' : 'x', 13, on ? 2.6 : 1.6)}<span class="sr">${on ? 'Allowed' : 'Refused'}</span></td>`;
  };
  const rows = rights.map((right) => {
    const head = right.group === group ? '' : `<tr class="group"><th colspan="${profiles.length + 1}">${right.group}</th></tr>`;
    group = right.group;
    return `${head}<tr><td title="${right.key}">${right.sensitive ? `<span class="warn">${icon('warn', 12, 2.2)}</span> ` : ''}<span>${escapeHtml(right.title)}</span></td>${profiles.map((p) => cell(p, right)).join('')}</tr>`;
  }).join('');
  const names = profiles.map((p) => `<th class="center"><span ${p.builtIn ? '' : 'translate="no"'}>${escapeHtml(p.name)}</span>${p.builtIn ? '' : `<br><button type="button" class="btn" data-need="users:write" data-action="user-profile" data-id="${escapeHtml(p.id)}">Edit</button>`}</th>`).join('');
  setView(`<div class="fill scroll"><table class="g matrix"><thead><tr><th>Permission</th>${names}</tr></thead><tbody>${rows}</tbody></table>
    <p class="pad hint">Whoever edits task sequences, applications or rules decides what runs with full rights on every deployed PC. Whoever manages users can take every right.</p></div>`);
}

function profileRightsForm(profile = null) {
  const groups = Map.groupBy ? Map.groupBy(userData.rights, (r) => r.group) : new Map([['', userData.rights]]);
  const box = (right) => `<label class="check"><input type="checkbox" name="right" value="${right.key}" ${profile?.rights.includes(right.key) || right.key === 'view' ? 'checked' : ''} ${right.key === 'view' ? 'disabled' : ''}><span>${escapeHtml(right.title)}</span></label>`;
  askForm(profile ? 'Edit profile' : 'New profile', `<div class="field"><label for="profile-title">Name</label><input type="text" id="profile-title" maxlength="80" required value="${escapeHtml(profile?.name || '')}"></div>
      ${[...groups].map(([group, list]) => `<fieldset><legend>${group}</legend>${list.map(box).join('')}</fieldset>`).join('')}
      ${profile ? '<p><button type="button" class="btn err" id="profile-drop">Delete profile</button></p>' : ''}`, 'Save', async (form) => {
    const body = { name: $('#profile-title').value, rights: $$('[name="right"]:checked', form).map((input) => input.value) };
    await api(`/api/users/profiles${profile ? `/${enc(profile.id)}` : ''}`, { method: profile ? 'PUT' : 'POST', body });
    closeModal();
    toast('Profile saved');
    render();
  });
  const form = $('#ask-form');
  // What a right is of no use without comes along with it, and stays as long as it is needed.
  const complete = () => {
    const inputs = $$('[name="right"]', form);
    const needed = new Set(['view', ...inputs.filter((input) => input.checked).flatMap((input) => rightOf(input.value).with)]);
    for (const input of inputs) {
      input.disabled = needed.has(input.value);
      if (input.disabled) input.checked = true;
    }
  };
  form.addEventListener('change', complete);
  complete();
  rememberModal();
  if (profile) {
    $('#profile-drop').onclick = () => confirmRemove({
      title: 'Delete profile',
      body: `<p><b>${escapeHtml(profile.name)}</b> is deleted. No user may have it any more.</p>`,
      run: async () => {
        await api(`/api/users/profiles/${enc(profile.id)}`, { method: 'DELETE' });
        toast('Profile deleted');
        render();
      },
    });
  }
}

// ----- how people sign in ------------------------------------------------------------

function viewSignIn() {
  const { signIn, profiles } = userData;
  const { entra } = signIn;
  setPage('Sign-in', 'for every share of this server', '<button type="submit" class="btn btn-primary" form="signin-settings" data-need="users:write">Save</button>');
  const field = (id, label, value, attributes = '', hint = '') => `<div class="field"><label for="${id}">${label}</label><input type="text" id="${id}" value="${escapeHtml(value)}" ${attributes}>${hint ? `<span class="hint">${hint}</span>` : ''}</div>`;
  const check = (id, on, label, hint) => `<label class="check"><input type="checkbox" id="${id}" ${on ? 'checked' : ''}><span>${label}<small>${hint}</small></span></label>`;
  setView(`<form id="signin-settings" class="stack" data-edit="users:write">
    ${pane('Access', '', `<div class="pad">
      ${field('si-address', 'Public address of the console', signIn.address || (location.protocol === 'https:' ? location.origin : ''), 'class="mono" placeholder="https://rdt.example.org"', 'Passwords are only taken over https, or on the server itself.')}
      ${check('si-tokens', signIn.tokens, 'The access tokens of the server also work in the browser', 'Turn it off once everybody has an account. Scripts, the PowerShell module and PCs keep working.')}</div>`)}
    ${pane('Microsoft Entra', '', `<div class="pad">
      ${check('si-entra', entra.on, 'Sign in with Microsoft', 'One tenant. Each role of the app registration gives a profile here. Nobody gets in without one.')}
      <div class="form-grid">
        ${field('si-tenant', 'Tenant ID', entra.tenant, 'class="mono" spellcheck="false"')}
        ${field('si-client', 'Client ID', entra.client, 'class="mono" spellcheck="false"')}
        <div class="field"><label for="si-secret">Client secret</label><input type="password" id="si-secret" autocomplete="new-password" placeholder="${entra.hasSecret ? 'Saved. Enter a new one to replace it.' : ''}"><span class="hint">Never shown again.</span></div>
        <div class="field"><span class="label">Redirect address</span><span class="mono wrap" id="si-redirect" translate="no"></span><span class="hint">Enter it in the app registration, platform Web.</span></div>
      </div>
      ${check('si-add', entra.autoAdd, 'Add users at their first sign-in', 'Otherwise add them on the page Users before.')}
      ${check('si-admins', entra.admins, 'Entra may also make somebody an admin', 'Otherwise profiles that manage users are only given here.')}
      <table class="g"><thead><tr><th>Profile</th><th>Value of the app role</th></tr></thead><tbody>${profiles.map((p) => `<tr><td><span ${p.builtIn ? '' : 'translate="no"'}>${escapeHtml(p.name)}</span></td>
        <td><input type="text" class="mono" data-role="${escapeHtml(p.id)}" value="${escapeHtml(entra.roles[p.id] || '')}" aria-label="App role for ${escapeHtml(p.name)}" spellcheck="false"></td></tr>`).join('')}</tbody></table></div>`)}
  </form>`);
  const form = $('#signin-settings');
  const redirect = () => { $('#si-redirect').textContent = `${$('#si-address').value.trim().replace(/\/+$/, '') || 'https://…'}${signIn.redirect}`; };
  $('#si-address').oninput = redirect;
  redirect();
  guardInput(form);
  form.onsubmit = (event) => {
    event.preventDefault();
    const sent = inputState(form);
    const body = {
      tokens: $('#si-tokens').checked,
      address: $('#si-address').value,
      entra: {
        on: $('#si-entra').checked, tenant: $('#si-tenant').value, client: $('#si-client').value, secret: $('#si-secret').value,
        autoAdd: $('#si-add').checked, admins: $('#si-admins').checked,
        roles: Object.fromEntries($$('[data-role]', form).map((input) => [input.dataset.role, input.value])),
      },
    };
    withBusy($('[form="signin-settings"]'), async () => {
      try {
        await api('/api/users/sign-in', { method: 'PUT', body });
        guardInput(form, sent);
        toast('Sign-in saved');
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
  lockForms();
}

const userActions = {
  'user-new': () => userForm(),
  'user-profile-new': () => profileRightsForm(),
  'user-profile': (element) => profileRightsForm(userData.profiles.find((profile) => profile.id === element.dataset.id)),
};
