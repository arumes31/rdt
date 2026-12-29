'use strict';

// Shared helpers, API client, dialogs, toasts and router.
// Classic scripts loaded in order by index.html: they share one global scope.

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

const view = $('#view');
const modalRoot = $('#modal');
const toastRoot = $('#toast');

// `/` for the share the server was started with, `/s/<id>/` for each further one.
const base = location.pathname.replace(/[^/]*$/, '');

const state = {
  token: sessionStorage.getItem('rdt-token') || '',
  // `technician` while an admin looks at the console the way a technician sees it.
  view: sessionStorage.getItem('rdt-view') || '',
  role: 'admin',
  ui: null,
  ops: null,
  live: [],
  apps: [],
  os: [],
  sequences: [],
  machines: [],
};

const isAdmin = () => state.role === 'admin';

const icons = {
  grid: 'M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z',
  play: 'M7 4.5v15l12-7.5z',
  list: 'M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01',
  laptop: 'M5 5h14v10H5zM2.5 19h19',
  pulse: 'M3 12h4l3-8 4 16 3-8h4',
  clock: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7v5l3.5 2',
  chart: 'M4 20h16M7 16v-5M12 16V5M17 16V9',
  box: 'M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9',
  disc: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 10a2 2 0 1 0 0 4 2 2 0 0 0 0-4z',
  chip: 'M7 7h10v10H7zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4',
  layers: 'M12 4l9 5-9 5-9-5zM3 14l9 5 9-5',
  server: 'M4 4h16v7H4zM4 13h16v7H4zM8 7.5h.01M8 16.5h.01',
  sliders: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5',
  key: 'M8 11a4 4 0 1 0 0 8 4 4 0 0 0 0-8zM11 12l9-9M16 7l3 3',
  eye: 'M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12zM12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z',
  plus: 'M12 5v14M5 12h14',
  lock: 'M6 11h12v9H6zM8.5 11V7.5a3.5 3.5 0 0 1 7 0V11',
  search: 'M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM16 16l4.5 4.5',
  x: 'M6 6l12 12M18 6L6 18',
  down: 'M6 9.5l6 6 6-6',
  right: 'M9.5 6l6 6-6 6',
  up: 'M6 14.5l6-6 6 6',
  more: 'M5 12h.01M12 12h.01M19 12h.01',
  check: 'M5 12.5l4.5 4.5L19 7.5',
  warn: 'M12 4l9 16H3zM12 10v4.5M12 17.2h.01',
  copy: 'M9 9h11v11H9zM5 15H4V4h11v1',
  undo: 'M4 9h10.5a5.5 5.5 0 0 1 0 11H8M4 9l4.5-4.5M4 9l4.5 4.5',
  redo: 'M20 9H9.5a5.5 5.5 0 0 0 0 11H16M20 9l-4.5-4.5M20 9l-4.5 4.5',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13',
  refresh: 'M20 11a8 8 0 0 0-14-4.5L4 8M4 4v4h4M4 13a8 8 0 0 0 14 4.5L20 16M20 20v-4h-4',
  download: 'M12 4v11M7 10.5l5 5 5-5M4 20h16',
  upload: 'M12 15V4M7 8.5l5-5 5 5M4 20h16',
};

const icon = (name, size = 14, weight = 1.75) =>
  `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="${weight}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${icons[name]}"/></svg>`;

function clearToken() {
  state.token = '';
  sessionStorage.removeItem('rdt-token');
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
const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;

const signs = { ok: 'check', warn: 'warn', error: 'x', info: 'play' };

// A state is an icon and a word, never a colour alone. Any other kind is a plain tag.
const badge = (text, kind = '') => signs[kind]
  ? `<span class="st ${kind}">${icon(signs[kind], 12, 2.4)}${escapeHtml(text)}</span>`
  : `<span class="badge">${escapeHtml(text)}</span>`;

function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(1)} GB`;
  if (n >= 1024 ** 2) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

function formatDate(unixSeconds) {
  return unixSeconds ? new Date(unixSeconds * 1000).toLocaleString(dateLocale) : '—';
}

const formatTime = (unixSeconds) => new Date(unixSeconds * 1000).toLocaleTimeString(dateLocale);
const formatDay = (unixSeconds) => new Date(unixSeconds * 1000).toLocaleDateString(dateLocale);
const formatCount = (n) => n.toLocaleString(dateLocale);
// 2026-12-24 13:45, as people in Sweden write it: a spreadsheet reads that as a time in every language.
const sheetTime = (unixSeconds) => (unixSeconds ? new Date(unixSeconds * 1000).toLocaleString('sv-SE', { dateStyle: 'short', timeStyle: 'short' }) : '');
// The column of drivers and driver packs that says how many days ago a PC last needed them.
const UNUSED_DAYS = 180;
const lastUsedColumn = { key: 'used', label: 'Last used', width: 90, num: true, filter: false,
  value: (d) => (d.lastUsed ? ageInDays(d.lastUsed) : ''),
  html: (d) => (d.lastUsed ? `<span class="${ageInDays(d.lastUsed) > UNUSED_DAYS ? 'warn' : ''}" title="${escapeHtml(formatDate(d.lastUsed))}">${ageInDays(d.lastUsed)} d</span>` : '') };
const lastUsedChips = [
  { id: 'unused', label: `Not used for ${UNUSED_DAYS} days`, test: (d) => d.lastUsed && ageInDays(d.lastUsed) > UNUSED_DAYS },
  { id: 'unknown', label: 'No use recorded', test: (d) => !d.lastUsed },
];
const ageInDays = (unixSeconds) => Math.max(0, Math.floor((Date.now() / 1000 - unixSeconds) / 86400));

const authHeaders = () => ({
  ...(state.token ? { Authorization: `Bearer ${state.token}` } : {}),
  ...(state.view ? { 'X-RDT-View': state.view } : {}),
});

let pageLoad = new AbortController();
// What the server can take back since the last toast; the next toast offers it.
let undoIds = [];

// What this page changed itself, by the mark the server gives a change. The status can name it before the answer is here.
const ownMarks = new Set();
let sending = 0;

async function request(path, options = {}) {
  const changes = !['GET', 'HEAD'].includes(options.method || 'GET');
  if (changes) sending += 1;
  let response;
  try {
    response = await fetch(base + path.slice(1), { ...options, headers: { ...authHeaders(), ...options.headers } });
  } finally {
    if (changes) sending -= 1;
  }
  const mark = response.headers.get('x-rdt-change');
  if (mark) ownMarks.add(mark);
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
  return response;
}

// Several people work at the same time. While somebody else saves, the server answers "share busy" before it changes
// anything: the change waits for its turn and is sent again.
const BUSY_WAIT = 180000;
async function inTurn(send, signal) {
  const until = Date.now() + BUSY_WAIT;
  let told = false;
  for (;;) {
    try {
      return await send();
    } catch (error) {
      if (error.status !== 503 || !error.message.startsWith('share busy') || Date.now() > until || signal?.aborted) throw error;
      if (!told) toast('Somebody else is saving right now. Your change follows by itself.', 'info');
      told = true;
    }
    await new Promise((resolve) => { setTimeout(resolve, 1000); });
  }
}

async function api(path, options = {}) {
  const page = pageLoad.signal;
  const changes = options.method && options.method !== 'GET';
  const headers = { Accept: 'application/json' };
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  const body = options.body === undefined ? undefined : JSON.stringify(options.body);
  const signal = changes ? options.signal : options.signal ? AbortSignal.any([page, options.signal]) : page;
  const send = () => request(path, { signal, method: options.method || 'GET', headers, body });
  const response = await (changes ? inTurn(send, signal) : send());
  // `quiet`: a POST that only asks, such as a preview.
  if (changes && !options.quiet) {
    const undo = response.headers.get('x-rdt-undo');
    if (undo) undoIds.push(undo);
    refreshShellSoon();
  }
  if (response.status === 204) return null;
  return response.json();
}

// A part of a page that may be missing. An abort is not that: the page itself is gone.
const optional = (path, fallback) => api(path).catch((error) => {
  if (error.name === 'AbortError') throw error;
  return typeof fallback === 'function' ? fallback(error) : fallback;
});

async function downloadText(apiPath, filename) {
  const response = await request(apiPath);
  saveFile(await response.blob(), filename);
}

function saveFile(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

// A deploying PC chooses some of these values: a leading = + - @ must not become a formula.
const csvCell = (value) => {
  const text = String(value ?? '').replace(/^([=+\-@\t\r])/, "'$1");
  return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
};

function saveCsv(filename, rows) {
  saveFile(new Blob(['\ufeff' + rows.map((row) => row.map(csvCell).join(',')).join('\r\n') + '\r\n'], { type: 'text/csv' }), filename);
}

async function copyText(text, what = 'Copied') {
  try {
    await navigator.clipboard.writeText(text);
    toast(what);
  } catch {
    // Without https the browser has no clipboard: show the text to copy it by hand.
    openModal('Copy', `<textarea class="code" readonly rows="5" aria-label="Text to copy">${escapeHtml(text)}</textarea>`);
    $('#modal textarea').select();
  }
}

let brand = 'RDT'; // The name that the share gives itself, see branding.js.

function setPage(title, subtitle = '', actionsHtml = '') {
  $('#page-title').textContent = title;
  $('#page-sub').textContent = subtitle;
  $('#page-actions').innerHTML = actionsHtml;
  document.title = title === 'Dashboard' && brand === 'RDT' ? 'RDT · Deployment Toolkit' : `${t(title)} · ${brand}`;
}

// A tool bar button. `need` is who may use it: `admin`, `read` for what only an admin may see, or `any` for
// changes a technician may make.
const tool = (action, iconName, label, { main = false, need = '', href = '' } = {}) => {
  const attributes = `class="btn ${main ? 'btn-primary' : 'btn-tool'}" ${need ? `data-need="${need}"` : ''}`;
  return href
    ? `<a ${attributes} href="${escapeHtml(href)}">${icon(iconName, 13)}${escapeHtml(label)}</a>`
    : `<button type="button" ${attributes} data-action="${action}">${icon(iconName, 13)}${escapeHtml(label)}</button>`;
};

const pane = (title, right, body, attributes = '') => `<section class="pane" ${attributes}>
  <header><h2>${escapeHtml(title)}</h2><span class="grow"></span>${right}</header><div class="pane-body">${body}</div></section>`;

function toast(message, kind = 'ok', undo = null) {
  // An error after a part went through still offers to take that part back.
  const ids = kind === 'info' ? [] : undoIds.splice(0);
  if (!undo && ids.length) undo = () => undoChanges(ids);
  const element = document.createElement('div');
  element.className = `toast ${kind}`;
  element.innerHTML = `${kind === 'info' ? '' : icon(kind === 'error' ? 'x' : 'check', 14, 2.2)}<span>${escapeHtml(message)}</span><time class="mono">${new Date().toLocaleTimeString(dateLocale)}</time>`;
  if (undo) {
    // Only the newest change can be taken back safely.
    $$('.toast .undo', toastRoot).forEach((button) => button.remove());
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'btn undo';
    button.textContent = 'Undo';
    button.onclick = () => {
      const keepText = leaveRecord();
      if (keepText) withBusy(button, async () => {
        try {
          await undo();
          element.remove();
          toast('Change undone', 'info');
          await render();
        } catch (error) {
          keepText();
          toast(error.message, 'error');
        }
      });
    };
    element.append(button);
  }
  toastRoot.append(element);
  const dismiss = () => {
    if (element.matches(':hover, :focus-within')) setTimeout(dismiss, 2000);
    else element.remove();
  };
  setTimeout(dismiss, kind === 'error' ? 15000 : undo ? 12000 : 4500);
}

// An abort only means that another page was opened meanwhile.
const showError = (error) => { if (error.name !== 'AbortError') toast(error.message, 'error'); };

async function undoChanges(ids) {
  try {
    // Each ID works once: another try goes on with the ones that are left.
    while (ids.length) {
      await api(`/api/undo/${enc(ids.at(-1))}`, { method: 'POST' });
      ids.pop();
    }
  } finally {
    undoIds = [];
  }
  // The page of a sequence whose creation was undone has nothing to show any more.
  const { name, rest } = currentRoute();
  if (name !== 'task-sequences' || !rest[0]) return;
  await api(`/api/task-sequences/${enc(rest[0])}`).catch((error) => {
    if (error.status === 404) location.hash = '#/task-sequences';
  });
}

function banner(kind, message) {
  return `<div class="banner ${escapeHtml(kind)}" ${kind === 'error' ? 'role="alert"' : ''}>${icon(signs[kind] || 'check', 14, 2.2)}<span>${escapeHtml(message)}</span></div>`;
}

function emptyState(title, text, action = '') {
  return `<div class="empty"><h2>${escapeHtml(title)}</h2><p>${escapeHtml(text)}</p>${action}</div>`;
}

const skeleton = () => `<div class="pane skeleton" role="status" aria-label="Loading">${[60, 82, 44, 70, 52, 76, 58, 66]
  .map((width) => `<i style="width:${width}%"></i>`).join('')}</div>`;

let modalInvoker;
let modalInput = ''; // What the fields of the open dialog hold as long as nobody typed.
const rememberModal = () => { modalInput = inputState(modalRoot); };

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

function openModal(title, html, wide = false, danger = false) {
  if (modalRoot.hidden) modalInvoker = document.activeElement;
  modalRoot.innerHTML = `<div class="modal-card ${wide ? 'wide' : ''} ${danger ? 'danger' : ''}" role="${danger ? 'alertdialog' : 'dialog'}" aria-modal="true" aria-label="${escapeHtml(title)}">
    <div class="modal-head"><h2>${escapeHtml(title)}</h2>
      <button type="button" class="modal-close" data-action="close-modal" aria-label="Close dialog" title="Close dialog">${icon('x', 14)}</button>
    </div>
    <div class="modal-body">${html}</div>
  </div>`;
  modalRoot.hidden = false;
  const first = modalRoot.querySelector('.modal-body input, .modal-body select, .modal-body textarea, .modal-body button');
  (first || modalRoot.querySelector('.modal-close')).focus();
  queueMicrotask(rememberModal); // The caller fills the fields first.
}

// Escape or a click beside a dialog can be a slip: it must not throw away text or stop long work unasked.
function leaveModal() {
  const card = $('.modal-card:not(.danger)', modalRoot);
  const question = card && ($('[data-busy]', card) ? 'Close this dialog? That stops its work.'
    : inputState(modalRoot) !== modalInput && 'Close this dialog and discard what you entered?');
  if (!question || confirm(t(question))) closeModal();
}

function closeModal() {
  $('#os-import-form, #upload-form')?.dispatchEvent(new Event('dismiss'));
  modalRoot.hidden = true;
  modalRoot.innerHTML = '';
  // A list that was drawn again meanwhile has another button there: at least stay on the page.
  if (modalInvoker) (modalInvoker.isConnected ? modalInvoker : view).focus({ preventScroll: true });
  modalInvoker = null;
}

// The one dialog for everything that is removed. With `also` the button waits for that tick.
// `also` has to be ticked before it goes on. `choice` is up to the user: `run` gets whether it is ticked.
function confirmRemove({ title, body, also = '', choice = '', run }) {
  openModal(title, `<form id="confirm-form">
      <div class="confirm">${icon('warn', 26)}<div>${body}
        ${also ? `<label class="check"><input type="checkbox" id="confirm-also"><span>${escapeHtml(also)}</span></label>` : ''}
        ${choice ? `<label class="check"><input type="checkbox" id="confirm-choice"><span>${escapeHtml(choice)}</span></label>` : ''}</div></div>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-err" type="submit" ${also ? 'disabled' : ''}>${escapeHtml(title)}</button></div>
    </form>`, false, true);
  const form = $('#confirm-form');
  const submit = $('[type="submit"]', form);
  const tick = $('#confirm-also');
  if (tick) tick.onchange = () => { submit.disabled = !tick.checked; };
  form.onsubmit = (event) => {
    event.preventDefault();
    withBusy(submit, async () => {
      try {
        await run(Boolean($('#confirm-choice')?.checked));
        if (form.isConnected) closeModal();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

// Jobs that only the command line does: say so and hand over the exact command.
function showCommand(title, command, note) {
  openModal(title, `<p>${escapeHtml(note)}</p>
    <p class="hint">Run it in a terminal on the server. This page does not start it.</p>
    <pre class="code">${escapeHtml(command)}</pre>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button>
      <button class="btn btn-primary" type="button" id="copy-command">Copy command</button></div>`);
  $('#copy-command').onclick = () => copyText(command, 'Command copied');
  $('#copy-command').focus();
}

function promptToken() {
  if (modalRoot.querySelector('#token-form')) return;
  closeModal();
  openModal(
    'Authentication required',
    `<form id="token-form">
      <p>This server was started with <span class="mono">RDT_TOKEN</span>. Enter the same token to continue.</p>
      <div class="field"><label for="token-input">Access token</label>
        <input id="token-input" type="password" name="token" autocomplete="off" value="${escapeHtml(state.token)}" required>
      </div>
      <div class="modal-foot"><button class="btn btn-primary" type="submit">Unlock</button></div>
    </form>`,
  );
  $('#token-form').addEventListener('submit', (event) => {
    event.preventDefault();
    state.token = $('#token-input').value.trim();
    if (state.token) sessionStorage.setItem('rdt-token', state.token);
    closeModal();
    render();
    refreshShell();
  });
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

// ----- input that is not saved -----------------------------------------------------
// A form or box that is guarded asks before a change of page, and is not drawn again over what was typed.

const inputState = (root) => $$('input, select, textarea', root).filter((field) => !('free' in field.dataset))
  .map((field) => (['checkbox', 'radio'].includes(field.type) ? `${field.value}=${field.checked}` : field.value)).join('\u0000');

// As it is now it counts as saved. `sent` is what a request took along: typing goes on meanwhile.
function guardInput(root, sent = inputState(root)) {
  root.dataset.guard = '';
  root.dataset.saved = sent;
}

const changedInputs = () => $$('[data-guard]', view).filter((root) => allowed({ need: root.dataset.edit }) && inputState(root) !== root.dataset.saved);

// Before a save that draws the page again: what stands in another form of it would be lost.
function leaveOtherInputs(own) {
  const others = changedInputs().filter((root) => root !== own);
  if (others.length && !confirm(t('Discard the other changes on this page?'))) return false;
  others.forEach((root) => guardInput(root));
  return true;
}

// The end of long work must not take away what somebody opened or typed in the meantime.
function renderWhenIdle(page) {
  if (currentRoute().name === page && modalRoot.hidden && !recordChanged()) render();
}

let renderedHash = null;
// False while a page only draws itself again, for example after a save.
let routeMoved = true;
let skeletonTimer;

function setView(html) {
  clearTimeout(skeletonTimer);
  view.innerHTML = html;
}

async function render() {
  closeModal();
  const route = currentRoute();
  routeMoved = renderedHash !== location.hash;
  renderedHash = location.hash;
  // The page stays, and with it what it still loads.
  if (!routeMoved && recordChanged()) return refreshRows();
  pageLoad.abort();
  const current = pageLoad = new AbortController();
  resetSelection();
  $('#page-filters').replaceChildren();
  document.body.dataset.page = route.name;
  document.body.classList.remove('nav-open');
  $('#nav-toggle').setAttribute('aria-expanded', 'false');
  updateTree();
  clearTimeout(skeletonTimer);
  if (routeMoved) {
    // The old page must not stay under the new heading; a placeholder only when it takes a while.
    setPage(pageTitles[route.name] || 'Not found');
    setView('');
    skeletonTimer = setTimeout(() => setView(skeleton()), 200);
  }
  try {
    const show = routes[route.name];
    if (show) await show(route.rest);
    else {
      setPage('Not found', location.hash);
      setView(emptyState('Unknown page', 'Choose a page in the share tree.', '<a class="btn" href="#/dashboard">Dashboard</a>'));
    }
  } catch (error) {
    if (current.signal.aborted) return;
    setView(`<div class="pad">${banner('error', error.message)}<button class="btn" type="button" data-action="retry">Retry</button></div>`);
  }
}
