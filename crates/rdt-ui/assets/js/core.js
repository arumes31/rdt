'use strict';

// Shared helpers, API client, page shell and router.
// Classic scripts loaded in order by index.html: they share one global scope.

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

const view = $('#view');
const modalRoot = $('#modal');
const toastRoot = $('#toast');

const state = {
  token: sessionStorage.getItem('rdt-token') || '',
  role: 'admin',
  ui: null,
  apps: [],
  os: [],
  sequences: [],
  machines: [],
};

function updateLockButton() {
  const btn = $('#token-lock');
  if (btn) btn.hidden = !state.token;
}

function clearToken() {
  state.token = '';
  sessionStorage.removeItem('rdt-token');
  updateLockButton();
}

async function withBusy(button, fn) {
  if (button?.disabled) return;
  if (button) button.disabled = true;
  try {
    return await fn();
  } finally {
    if (button) button.disabled = false;
  }
}

const escapeHtml = (value) =>
  String(value ?? '').replace(/[&<>"']/g, (character) => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;',
  })[character]);

const enc = encodeURIComponent;

const badge = (text, kind = '') =>
  `<span class="badge ${kind ? escapeHtml(kind) : ''}">${escapeHtml(text)}</span>`;

const badges = {
  ok: 'OK',
  warn: 'Warning',
  error: 'Error',
};

let pageLoad = new AbortController();
async function api(path, options = {}) {
  const page = pageLoad.signal;
  const headers = { Accept: 'application/json', ...(options.headers || {}) };
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (state.token) headers.Authorization = `Bearer ${state.token}`;

  const response = await fetch(path, {
    signal: options.method && options.method !== 'GET' ? options.signal :
      options.signal ? AbortSignal.any([page, options.signal]) : page,
    method: options.method || 'GET',
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });

  if (response.status === 401) {
    clearToken();
    promptToken();
    throw Object.assign(new Error('Authentication required. Enter the server token.'), { status: 401 });
  }
  if (!response.ok) {
    let message = `${response.status} ${response.statusText}`;
    try {
      const data = await response.json();
      if (data && data.error) message = data.error;
    } catch {
      /* body was not JSON */
    }
    throw Object.assign(new Error(message), { status: response.status });
  }
  if (response.status === 204) return null;
  return response.json();
}

function setPage(title, subtitle = '', actions = '') {
  $('#page-title').textContent = title;
  $('#page-sub').textContent = subtitle;
  $('#page-actions').innerHTML = actions;
  document.title = title === 'Dashboard' ? 'RDT · Deployment Toolkit' : `${title} · RDT`;
}

function setNavigation(section) {
  $$('.rail nav a').forEach((link) => {
    link.classList.toggle('active', link.dataset.nav === section);
  });
}

function toast(message, kind = 'ok') {
  const element = document.createElement('div');
  element.className = `toast ${kind === 'error' ? 'error' : ''}`;
  element.textContent = message;
  toastRoot.appendChild(element);
  setTimeout(() => element.remove(), 4200);
}

function banner(kind, message) {
  return `<div class="banner ${escapeHtml(kind)}">${escapeHtml(message)}</div>`;
}

function emptyState(title, text, href, label) {
  const action = href && label ? `<a class="btn btn-primary" href="${escapeHtml(href)}">${escapeHtml(label)}</a>` : '';
  return `<div class="panel"><div class="empty">
    <h3>${escapeHtml(title)}</h3>
    <p>${escapeHtml(text)}</p>
    ${action}
  </div></div>`;
}

let modalInvoker;
modalRoot.addEventListener('keydown', (event) => {
  if (event.key !== 'Tab') return;
  const controls = $$('button, input, select, textarea, a[href], [tabindex]', modalRoot)
    .filter(el => el.tabIndex >= 0 && !el.disabled && el.getClientRects().length);
  const first = controls[0], last = controls.at(-1);
  if (document.activeElement === (event.shiftKey ? first : last)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
  }
});

function openModal(title, html, wide = false) {
  if (modalRoot.hidden) modalInvoker = document.activeElement;
  modalRoot.innerHTML = `<div class="modal-card ${wide ? 'wide' : ''}" role="dialog" aria-modal="true" aria-label="${escapeHtml(title)}">
    <div class="modal-head"><h2>${escapeHtml(title)}</h2>
      <button type="button" class="modal-close" data-action="close-modal" aria-label="Close dialog" title="Close dialog">&times;</button>
    </div>
    <div class="modal-body">${html}</div>
  </div>`;
  modalRoot.hidden = false;
  const first = modalRoot.querySelector('.modal-body input, .modal-body select, .modal-body textarea, .modal-body button');
  (first || modalRoot.querySelector('.modal-close')).focus();
}

function closeModal() {
  $('#os-import-form')?.dispatchEvent(new Event('dismiss'));
  modalRoot.hidden = true;
  modalRoot.innerHTML = '';
  modalInvoker?.focus();
  modalInvoker = null;
}

function promptToken() {
  if (modalRoot.querySelector('#token-form')) return;
  closeModal();
  openModal(
    'Authentication required',
    `<form id="token-form">
      <p class="muted">This server was started with <span class="mono">RDT_TOKEN</span>. Enter the same token to continue.</p>
      <div class="field"><label for="token-input">Access token</label>
        <input id="token-input" type="password" name="token" autocomplete="off" value="${escapeHtml(state.token)}" required>
      </div>
      <div class="modal-foot plain">
        <button class="btn btn-primary" type="submit">Unlock</button>
      </div>
    </form>`,
  );
  $('#token-form').addEventListener('submit', (event) => {
    event.preventDefault();
    state.token = $('#token-input').value.trim();
    if (state.token) sessionStorage.setItem('rdt-token', state.token);
    updateLockButton();
    closeModal();
    render();
    if (!['dashboard', 'task-sequences', 'new-task-sequence'].includes(currentRoute().name)) {
      api('/api/state').then((data) => { state.ui = data; updateRail(data); }).catch(() => {});
    }
  });
}

function updateRail(data) {
  const parts = String(data.share || '').split(/[\\/]/).filter(Boolean);
  const name = $('#share-name');
  name.textContent = parts.length ? parts[parts.length - 1] : data.share;
  name.title = data.share;
  state.role = data.role || 'admin';
  const roleTag = state.role === 'technician' ? ' · technician' : '';
  $('#version').textContent = `RDT ${data.version}${data.readOnly ? ' · read-only' : ''}${roleTag}`;
  const settingsLink = $('a[data-nav="settings"]');
  if (settingsLink) settingsLink.hidden = state.role === 'technician';
}

async function downloadText(apiPath, filename) {
  const headers = state.token ? { Authorization: `Bearer ${state.token}` } : {};
  const response = await fetch(apiPath, { headers });
  if (response.status === 401) {
    clearToken();
    promptToken();
    return;
  }
  if (!response.ok) {
    let message = `${response.status} ${response.statusText}`;
    try {
      const data = await response.json();
      if (data?.error) message = data.error;
    } catch {
      /* non-JSON body */
    }
    throw new Error(message);
  }
  const blob = await response.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function decodeSegment(value) {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function currentRoute() {
  const raw = location.hash.replace(/^#\/?/, '');
  const parts = raw.split('/').filter(Boolean).map(decodeSegment);
  return { name: parts[0] || 'dashboard', rest: parts.slice(1) };
}

async function render() {
  pageLoad.abort();
  const current = pageLoad = new AbortController();
  closeModal();
  window.scrollTo(0, 0);
  const route = currentRoute();
  const section = route.name === 'new-task-sequence' ? 'task-sequences' : route.name;
  setNavigation(section);
  try {
    switch (route.name) {
      case 'dashboard':
        await viewDashboard();
        break;
      case 'new-task-sequence':
        await viewSequenceForm(null);
        break;
      case 'task-sequences':
        if (route.rest[0]) await viewSequenceForm(route.rest[0]);
        else await viewSequences();
        break;
      case 'applications':
        await viewApplications();
        break;
      case 'machines':
        await viewMachines();
        break;
      case 'operating-systems':
        await viewOperatingSystems();
        break;
      case 'drivers':
        await viewDrivers();
        break;
      case 'packages':
        await viewPackages();
        break;
      case 'settings':
        await viewSettings();
        break;
      case 'monitoring':
        await viewMonitoring();
        break;
      default:
        setPage('Not found', location.hash, '');
        view.innerHTML = `<div class="panel"><div class="empty"><h3>Unknown page</h3><p>Use the navigation on the left.</p><a class="btn" href="#/dashboard">Dashboard</a></div></div>`;
    }
  } catch (error) {
    if (current.signal.aborted) return;
    view.innerHTML = `${banner('error', error.message)}<button class="btn" data-action="retry">Retry</button>`;
  }
}
