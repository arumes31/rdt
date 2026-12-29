'use strict';

// Menus, share tree, status bar and the command palette.
// Classic scripts loaded in order by index.html: they share one global scope.

// ----- popup menus: the menu bar, the share menu and the row menus --------
// An item: { label, hint, icon, href | run, sub: [items], need, danger } or '-' for a line.

const allowed = (item) => !item.need || item.need.split(' ').every(can);

// A form somebody cannot save is for reading only.
function lockForms() {
  for (const form of $$('[data-edit]')) {
    const locked = !allowed({ need: form.dataset.edit });
    form.classList.toggle('locked', locked);
    if (locked) $$('input, select, textarea', form).forEach((field) => { field.disabled = true; });
  }
}

let menuAnchor = null;
let openPops = [];

function closeMenus(refocus = false) {
  openPops.forEach((pop) => pop.remove());
  openPops = [];
  menuAnchor?.setAttribute('aria-expanded', 'false');
  if (refocus) menuAnchor?.focus();
  menuAnchor = null;
}

function openMenu(anchor, items, at = null) {
  closeMenus();
  menuAnchor = anchor;
  anchor.setAttribute('aria-expanded', 'true');
  const box = anchor.getBoundingClientRect();
  showPop(items, at || { left: box.left, right: box.right, top: box.bottom, bottom: box.top });
}

function showPop(items, box, parent = null) {
  const pop = document.createElement('div');
  pop.className = 'pop';
  pop.setAttribute('role', 'menu');
  const shown = items.filter((item, i, all) => item === '-' ? i && all.slice(i + 1).some((x) => x !== '-' && allowed(x)) : allowed(item));
  for (const item of shown) {
    if (item === '-') {
      pop.append(document.createElement('hr'));
      continue;
    }
    if (item.heading) {
      const heading = document.createElement('p');
      heading.textContent = item.heading;
      pop.append(heading);
      continue;
    }
    const row = document.createElement(item.href ? 'a' : 'button');
    if (item.href) row.href = item.href;
    else row.type = 'button';
    row.className = `item ${item.danger ? 'err' : ''}`;
    row.setAttribute('role', item.checked === undefined ? 'menuitem' : 'menuitemradio');
    if (item.checked !== undefined) row.setAttribute('aria-checked', String(item.checked));
    row.tabIndex = -1;
    const mark = item.checked === undefined ? item.icon : item.checked ? 'check' : '';
    row.innerHTML = `${mark ? icon(mark, 14) : item.checked === false ? '<i class="gap"></i>' : ''}<span>${escapeHtml(item.label)}${item.detail ? `<small class="mono">${escapeHtml(item.detail)}</small>` : ''}</span>
      <span class="hint">${item.sub ? icon('right', 12) : escapeHtml(item.hint ?? '')}</span>`;
    if (item.sub) {
      row.setAttribute('aria-haspopup', 'menu');
      const open = () => {
        closeBelow(pop);
        const edge = row.getBoundingClientRect();
        row.setAttribute('aria-expanded', 'true');
        return showPop(item.sub, { left: edge.right, right: edge.left, top: edge.top - 5, bottom: edge.bottom + 5 }, pop);
      };
      row.onmouseenter = open;
      row.onclick = () => $('.item', open())?.focus();
    } else {
      row.onmouseenter = () => closeBelow(pop);
      row.onclick = () => {
        const opener = menuAnchor;
        closeMenus();
        // A dialog opened from here gives the focus back to the button behind the menu.
        opener?.focus();
        item.run?.();
      };
    }
    pop.append(row);
  }
  document.body.append(pop);
  openPops.push(pop);
  const size = pop.getBoundingClientRect();
  const left = box.left + size.width <= innerWidth - 4 ? box.left : box.right - size.width;
  const top = box.top + size.height <= innerHeight - 4 ? box.top : Math.max(4, box.bottom - size.height);
  pop.style.left = `${Math.max(4, left)}px`;
  pop.style.top = `${top}px`;
  pop.addEventListener('keydown', (event) => menuKey(event, pop, parent));
  if (!parent) $('.item', pop)?.focus({ preventScroll: true });
  return pop;
}

function closeBelow(pop) {
  while (openPops.length && openPops.at(-1) !== pop) openPops.pop().remove();
  $$('[aria-expanded]', pop).forEach((row) => row.setAttribute('aria-expanded', 'false'));
}

function menuKey(event, pop, parent) {
  const rows = $$('.item', pop);
  const at = rows.indexOf(document.activeElement);
  const bar = menuAnchor?.closest('#menus') && $$('#menus > button');
  const next = (step) => {
    const target = bar[(bar.indexOf(menuAnchor) + step + bar.length) % bar.length];
    openMenu(target, menus[target.dataset.menu]());
  };
  const moves = {
    ArrowDown: () => rows[(at + 1) % rows.length]?.focus(),
    ArrowUp: () => rows[(at - 1 + rows.length) % rows.length]?.focus(),
    Home: () => rows[0]?.focus(),
    End: () => rows.at(-1)?.focus(),
    ArrowRight: () => (rows[at]?.getAttribute('aria-haspopup') ? rows[at].click() : bar && next(1)),
    ArrowLeft: () => {
      if (!parent) return bar && next(-1);
      const opener = $('[aria-expanded="true"]', parent);
      closeBelow(parent);
      opener?.focus();
    },
    Escape: () => closeMenus(true),
    Tab: () => closeMenus(true),
  };
  if (!moves[event.key]) return;
  event.preventDefault();
  event.stopPropagation();
  moves[event.key]();
}

document.addEventListener('pointerdown', (event) => {
  if (openPops.length && !openPops.some((pop) => pop.contains(event.target)) && !menuAnchor?.contains(event.target)) closeMenus();
});

const share = () => state.ui?.share || '<share>';
const quoted = (path) => (/\s/.test(path) ? `"${path}"` : path);
const commands = {
  update: () => showCommand('Update scripts', `rdt share update ${quoted(share())} --templates <template directory>`, 'Copies the engine and the scripts of this RDT version into the share.'),
  compare: () => showCommand('Compare with another share', `rdt share sync ${quoted(share())} <dest-share> --dry-run`, 'Lists what differs. Without --dry-run the other share is brought up to date.'),
  media: () => showCommand('Update offline media', `rdt media update ${quoted(share())} <media-dir>`, 'Copies the share, or one selection profile of it, to a USB or offline medium.'),
  drivers: () => allowed({ need: 'jobs:write' }) ? updateAllPacks() : showCommand('Sync driver packs', `rdt drivers sync ${quoted(share())}`, 'Refreshes every driver pack and downloads the models queued in DriverPacks\\Models.txt.'),
  images: () => allowed({ need: 'jobs:write' }) ? imageUpdateForm() : showCommand('Update Windows images', `rdt os update ${quoted(share())}`, 'Installs the newest cumulative update into every Windows image. Needs an elevated terminal.'),
};

const menus = {
  Share: () => [
    { label: 'Settings', hint: 'Ctrl ,', href: '#/settings', need: 'settings:read' },
    { label: 'Simulate rules', run: () => openSimulator({}), need: 'settings:read' },
    { label: 'Audit trail', href: '#/audit', need: 'audit:read' },
    '-',
    { label: 'Update scripts', hint: 'rdt share update', run: commands.update },
    { label: 'Compare with another share', hint: 'dry run', run: commands.compare },
    { label: 'Update offline media', hint: 'rdt media update', run: commands.media },
    { label: 'Boot images', hint: 'WinPE for network boot', href: '#/boot-images', need: 'settings:read' },
    { label: 'Install new rdt-anywhere agent', hint: 'another site', run: () => actions['site-new'](), need: 'sites:write' },
    { label: 'Import from MDT', hint: 'an existing share', href: '#/mdt-import', need: 'jobs:write settings:write sequences:write apps:write drivers:write images:write' },
    ...accountItems(),
  ],
  Deploy: () => [
    { label: 'New task sequence', hint: 'Alt N', href: '#/new-task-sequence', need: 'sequences:write' },
    { label: 'New machine', run: () => withMachines(() => machineForm(null)), need: 'machines:write' },
    { label: 'Import machines from CSV', run: () => machineImportModal(), need: 'machines:write' },
    { label: 'Export machines as CSV', run: () => actions['machine-export']() },
    '-',
    { label: 'Autopilot CSV for Intune', hint: plural(state.ops?.autopilotCount ?? 0, 'file'), href: '#/autopilot' },
  ],
  Catalog: () => [
    { label: 'Applications', hint: state.ui?.counts.applications, href: '#/applications' },
    { label: 'Operating systems', hint: state.ui?.counts.operatingSystems, href: '#/operating-systems' },
    { label: 'Drivers', hint: state.ui?.counts.drivers, href: '#/drivers' },
    { label: 'Updates & packages', hint: state.ui?.counts.packages, href: '#/packages' },
    '-',
    { label: 'Add application', need: 'apps:write', sub: [
      { label: 'Installer from the share', run: () => appForm() },
      { label: 'Upload an installer', run: () => uploadForm() },
      { label: 'From the winget catalog', href: '#/winget' },
      { label: 'Customer profile', hint: 'bundle', run: () => withApps(() => profileForm()) },
    ] },
    { label: 'Import from ISO', run: () => osImportForm(), need: 'images:write' },
    { label: 'Queue model for driver sync', run: () => queueForm(), need: 'machines:write' },
    '-',
    { label: 'Refresh winget catalog', run: () => actions['winget-refresh'](), need: 'apps:write' },
    { label: 'Update driver packs', hint: 'rdt drivers sync', run: commands.drivers },
    { label: 'Update Windows images', hint: 'rdt os update', run: commands.images },
  ],
  Monitoring: () => [
    { label: 'Live deployments', hint: state.live.length, href: '#/monitoring' },
    { label: 'Deployment history', href: '#/history' },
    { label: 'Statistics', href: '#/statistics' },
    { label: 'Hardware of deployed PCs', href: '#/hardware' },
    { label: 'Audit trail', href: '#/audit', need: 'audit:read' },
    '-',
    { label: 'Contact timeout', sub: contactMinutes.map((n) => ({
      label: `${n} min`,
      checked: monitorOptions.minutes === n,
      run: () => { monitorOptions.minutes = n; if (['dashboard', 'monitoring'].includes(currentRoute().name)) render(); else updateTree(); },
    })) },
  ],
};

const shareLabel = (entry) => entry?.name || String(state.ui?.share || '').split(/[\\/]/).filter(Boolean).at(-1) || 'Share';

function shareMenu() {
  const shares = state.ui?.shares || [];
  const root = base.replace(/s\/[^/]+\/$/, '');
  return [
    { heading: 'Deployment share' },
    ...(shares.length ? shares : [{ id: '', path: share() }]).map((entry) => ({
      label: shareLabel(entry),
      detail: entry.path,
      checked: entry.id === (state.ui?.currentShare || ''),
      href: shares.length > 1 ? `${root}${entry.id ? `s/${enc(entry.id)}/` : ''}` : undefined,
    })),
    ...(state.ui?.canView ? ['-', { heading: 'View as' }, ...viewItems()] : []),
    ...languageItems(),
    ...accountItems(),
  ];
}

async function viewAs(role) {
  if (!leaveRecord()) return;
  state.view = role;
  if (role) sessionStorage.setItem('rdt-view', role);
  else sessionStorage.removeItem('rdt-view');
  await refreshShell();
  // A page that profile has no access to would only show an error.
  const { name } = currentRoute();
  const item = treeItems.find((entry) => entry.page === name);
  if (item ? !allowed(item) : name === 'new-task-sequence' && !can('sequences:write')) location.hash = '#/dashboard';
  else render();
}

// ----- share tree ----------------------------------------------------------

const attention = (page) => {
  const levels = (state.ui?.checks || []).filter((check) => check.page === page).map((check) => check.level);
  return levels.includes('error') ? 'error' : levels.includes('warn') ? 'warn' : '';
};
const packs = () => state.ops?.driverPacks || [];
const pendingModels = () => (state.ops?.modelQueue || []).filter((entry) => !entry.hasPack);

const treeItems = [
  { label: 'Dashboard', icon: 'grid', page: 'dashboard' },
  { group: 'Deploy' },
  { label: 'Task sequences', icon: 'list', page: 'task-sequences', count: () => state.ui?.counts.taskSequences },
  { label: 'Machines', icon: 'laptop', page: 'machines' },
  { label: 'Offline domain join', page: 'domain-join', child: true },
  { label: 'Monitoring', icon: 'pulse', page: 'monitoring', count: () => state.live.length,
    dot: () => { const kinds = state.live.map((d) => deploymentStatus(d)[1]); return kinds.includes('error') ? 'error' : kinds.includes('warn') ? 'warn' : ''; } },
  { label: 'History', icon: 'clock', page: 'history' },
  { label: 'Statistics', icon: 'chart', page: 'statistics' },
  { label: 'Hardware', icon: 'chip', page: 'hardware' },
  { label: 'Compliance', page: 'compliance', child: true },
  { label: 'Wipe certificates', page: 'wipes', child: true },
  { group: 'Catalog' },
  { label: 'Applications', icon: 'box', page: 'applications', count: () => state.ui?.counts.applications },
  { label: 'Installers', page: 'applications/installers', child: true },
  { label: 'Customer profiles', page: 'applications/profiles', child: true },
  { label: 'winget catalog', page: 'winget', child: true },
  { label: 'Operating systems', icon: 'disc', page: 'operating-systems', count: () => state.ui?.counts.operatingSystems },
  { label: 'Built-in apps', page: 'built-in-apps', child: true },
  { label: 'Drivers', icon: 'chip', page: 'drivers', count: () => state.ui?.counts.drivers },
  { label: 'Driver packs', page: 'driver-packs', child: true, count: () => packs().length && `${packs().filter((p) => p.complete).length}/${packs().length}`,
    dot: () => (packs().some((p) => !p.complete) ? 'warn' : '') },
  { label: 'Models.txt queue', page: 'driver-packs/queue', child: true, count: () => state.ops?.modelQueue.length },
  { label: 'Coverage', page: 'driver-packs/coverage', child: true },
  { label: 'Updates & packages', icon: 'layers', page: 'packages', count: () => state.ui?.counts.packages },
  { group: 'Share' },
  { label: 'Sites', icon: 'server', page: 'sites' },
  { label: 'Boot images', icon: 'disc', page: 'boot-images', need: 'settings:read' },
  { label: 'Jobs', icon: 'clock', page: 'jobs', need: 'settings:read' },
  { label: 'Share check', icon: 'check', page: 'check', need: 'settings:read' },
  { label: 'Storage & cleanup', icon: 'box', page: 'storage', need: 'settings:read' },
  { label: 'Backups', icon: 'download', page: 'backups', need: 'settings:read' },
  { label: 'Labels', icon: 'copy', page: 'labels' },
  { label: 'Settings', icon: 'sliders', page: 'settings', need: 'settings:read', dot: () => (settingsDirty() ? 'info' : attention('settings')) },
  { label: 'Passwords', page: 'passwords', child: true, need: 'settings:read' },
  { label: 'Autopilot hashes', icon: 'key', page: 'autopilot', count: () => state.ops?.autopilotCount },
  { label: 'Users', icon: 'user', page: 'users', need: 'audit:read' },
  { label: 'Profiles', page: 'users/profiles', child: true, need: 'audit:read' },
  { label: 'Sign-in', page: 'users/sign-in', child: true, need: 'audit:read' },
  { label: 'Audit trail', icon: 'eye', page: 'audit', need: 'audit:read' },
  { label: 'Version history', icon: 'clock', page: 'versions', need: 'audit:read' },
];
const closedGroups = new Set(JSON.parse(localStorage.getItem('rdt-tree') || '[]'));
const dotTitles = { error: 'Needs attention', warn: 'Needs attention', info: 'Unsaved draft' };

function updateTree() {
  const { name, rest } = currentRoute();
  const page = name === 'new-task-sequence' ? 'task-sequences' : name;
  const exact = `${page}/${rest[0] || ''}`;
  const here = treeItems.some((item) => item.page === exact) ? exact : page;
  let group = '';
  const html = treeItems.map((item) => {
    if (item.group) {
      group = item.group;
      const open = !closedGroups.has(group);
      return `<button type="button" class="tree-group" data-action="tree-group" data-group="${group}" aria-expanded="${open}">${icon(open ? 'down' : 'right', 11)}${group}</button>`;
    }
    if (closedGroups.has(group) || !allowed(item)) return '';
    const dot = (item.dot || (() => attention(item.page)))();
    const count = item.count?.();
    return `<a class="twig ${item.child ? 'child' : ''} ${group ? 'in' : ''}" href="#/${item.page}" data-nav="${item.page}" ${item.page === here ? 'aria-current="page"' : ''}>
      ${item.icon ? icon(item.icon, 13) : ''}<span class="name">${escapeHtml(item.label)}</span>
      ${dot ? `<i class="dot ${dot}" role="img" aria-label="${dotTitles[dot]}" title="${dotTitles[dot]}"></i>` : ''}<span class="mono">${count || count === 0 ? escapeHtml(count) : ''}</span></a>`;
  }).join('');
  const tree = $('#tree');
  const focused = tree.contains(document.activeElement) && document.activeElement.dataset;
  const next = `<p class="tree-root" title="${escapeHtml(state.ui?.share || '')}">${icon('server', 13)}<span id="share-name">${escapeHtml(shareLabel(currentShare()))}</span></p>${html}`;
  if (tree.dataset.html === next) return;
  tree.innerHTML = next;
  tree.dataset.html = next;
  if (focused) $(focused.nav ? `[data-nav="${focused.nav}"]` : `[data-group="${focused.group}"]`, tree)?.focus();
}

// What somebody may not do is not offered, wherever a page puts it. The server decides anyway.
function hideForbidden() {
  const style = $('#forbidden') || document.head.appendChild(Object.assign(document.createElement('style'), { id: 'forbidden' }));
  style.textContent = `${allRights.filter((right) => !can(right)).map((right) => `[data-need~="${right}"]`).join(', ') || '#none'} { display: none !important; }`;
}

const currentShare = () => (state.ui?.shares || []).find((entry) => entry.id === state.ui.currentShare);

// ----- status bar ----------------------------------------------------------

let refreshTimer, pollTimer; // Two, or a poll that ends just then would cancel the refresh after a change.
const STATUS_EVERY = 5000; // So long until a page shows what somebody else saved.

function updateShell(data) {
  state.ui = data;
  state.rights = data.rights || [];
  hideForbidden();
  $('#version').textContent = `RDT ${data.version}`;
  $('#share-menu').innerHTML = `<span>${escapeHtml(shareLabel(currentShare()))}, ${escapeHtml(state.view ? t(roleNames[state.view]) : data.user || t(data.roleName))}</span>${icon('down', 12)}`;
  updateTree();
  lockForms();
}

let writing = false; // A read during a write is outdated at once: look again soon.
let statusMark = ''; // Tells whether something ended, failed or was changed, also by somebody else.
let polls = 0;
const FRAME_EVERY = 20; // Files that PCs add, and a technician's console, get no word of a change.

let changeMark = null; // The last change this page knows of.
let behind = false; // Somebody else changed something while this page holds unsaved input.

// Lists show what others save, as soon as no dialog is open and nothing is selected. A page to edit is never drawn again by
// itself, not even when it looks untouched: somebody could begin to type while it loads. There a note says so, and the
// server refuses to save an entry that somebody else changed meanwhile.
function followChanges(mark) {
  // The answer to a change of this page is still on its way: look again next time.
  if (sending) return;
  const known = changeMark === null || changeMark === mark || ownMarks.has(mark);
  changeMark = mark;
  if (!known) behind = true;
  if (!behind) return;
  const toEdit = currentRoute().name === 'settings' || $('form, textarea, [data-guard], #step-tree', view);
  if (toEdit) {
    behind = false;
    if (!known) toast('Somebody else saved something. Load this page again to see it.', 'info');
  } else if (modalRoot.hidden && $('#bulk-actions').hidden && !view.contains(document.activeElement?.closest?.('input, select'))) {
    behind = false;
    render();
  }
}

function updateStatus(status) {
  followChanges(status.changeMark ?? '');
  writing = status.locked || status.journalPending;
  $('#sb-write').innerHTML = status.readOnly ? badge('Read-only', 'warn') : badge('Read-write', 'ok');
  $('#sb-lock').textContent = status.locked ? 'write.lock held' : 'write.lock free';
  $('#sb-journal').innerHTML = status.journalPending ? badge('Journal pending', 'warn') : 'Journal clean';
  const last = status.lastChange;
  statusMark = [status.running, status.failed, last?.time, last?.path].join();
  $('#sb-change').textContent = last ? `Last change ${ageInDays(last.time) ? formatDate(last.time) : formatTime(last.time)}, ${last.user || last.role}` : '';
  $('#sb-change').title = last ? `${last.method} ${last.path}` : '';
  $('#sb-running').textContent = `${status.running} running`;
}

// Counts, health and lock. Every page has its own data; this only feeds the frame around it.
async function refreshShell() {
  clearTimeout(refreshTimer);
  try {
    const get = async (path) => (await request(path, { signal: AbortSignal.timeout(15000) })).json();
    const [data, ops, live, status] = await Promise.all([get('/api/state'), get('/api/ops/status').catch(() => state.ops), get('/api/monitoring'), get('/api/status')]);
    state.ops = ops;
    state.live = live;
    updateShell(data);
    updateStatus(status);
  } catch (error) {
    if (error.status === 401) return;
    $('#sb-write').innerHTML = badge('No answer from the server', 'error');
  }
  pollLater();
}

// Two refreshes can overlap: only the last one keeps a timer.
function pollLater() {
  clearTimeout(pollTimer);
  pollTimer = setTimeout(pollStatus, writing ? 2000 : STATUS_EVERY);
}

async function pollStatus() {
  if (!document.hidden) {
    const before = statusMark;
    try {
      updateStatus(await (await request('/api/status', { signal: AbortSignal.timeout(10000) })).json());
    } catch (error) {
      if (error.status === 401) return;
      $('#sb-write').innerHTML = badge('No answer from the server', 'error');
      return pollLater();
    }
    if (!state.ui || statusMark !== before || ++polls % FRAME_EVERY === 0) return refreshShell();
  }
  pollLater();
}

// Several changes in a row, such as an import, refresh the frame once.
function refreshShellSoon() {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(refreshShell, 250);
}

// ----- command palette -----------------------------------------------------

const go = (label, page, iconName, need) => ({ group: 'Go to', label, hint: `#/${page}`, icon: iconName, href: `#/${page}`, need });

const paletteCommands = () => [
  ...treeItems.filter((item) => item.page).map((item) => go(item.label, item.page, item.icon || 'right', item.need)),
  { label: 'New task sequence', hint: 'Guided builder', icon: 'plus', href: '#/new-task-sequence', need: 'sequences:write' },
  { label: 'New machine', hint: 'Machines.xml', icon: 'laptop', run: () => withMachines(() => machineForm(null)), need: 'machines:write' },
  { label: 'New application', hint: 'Installer from the share', icon: 'box', run: () => appForm(), need: 'apps:write' },
  { label: 'Upload an installer', hint: 'New application', icon: 'upload', run: () => uploadForm(), need: 'apps:write' },
  { label: 'New customer profile', hint: 'Bundle', icon: 'layers', run: () => withApps(() => profileForm()), need: 'apps:write' },
  { label: 'Import machines from CSV', hint: 'Machines.xml', icon: 'laptop', run: () => machineImportModal(), need: 'machines:write' },
  { label: 'Import operating system from ISO', hint: 'RDT_ISO_DIR', icon: 'disc', run: () => osImportForm(), need: 'images:write' },
  { label: 'Queue a model for driver sync', hint: 'Models.txt', icon: 'chip', run: () => queueForm(), need: 'machines:write' },
  { label: 'Simulate rules', hint: 'CustomSettings.ini', icon: 'play', run: () => openSimulator({}), need: 'settings:read' },
  { label: 'Install new rdt-anywhere agent', hint: 'Sites', icon: 'server', run: () => actions['site-new'](), need: 'sites:write' },
  { label: 'Import from MDT', hint: 'An existing deployment share', icon: 'download', href: '#/mdt-import', need: 'jobs:write settings:write sequences:write apps:write drivers:write images:write' },
  { label: 'Refresh winget catalog', hint: 'Control\\Winget', icon: 'refresh', run: () => actions['winget-refresh'](), need: 'apps:write' },
  { label: 'Update driver packs', hint: 'rdt drivers sync', icon: 'refresh', run: commands.drivers },
  { label: 'Update Windows images', hint: 'rdt os update', icon: 'copy', run: commands.images },
].filter(allowed).map((item) => ({ group: 'Do', ...item }));

async function openPalette() {
  if (modalRoot.hidden) modalInvoker = document.activeElement;
  else closeModal();
  closeMenus();
  modalRoot.innerHTML = `<div class="palette" role="dialog" aria-modal="true" aria-label="Search">
    <label>${icon('search', 14)}<input id="palette-input" type="text" role="combobox" aria-expanded="true" aria-controls="palette-list" aria-label="Search pages, PCs, sequences and actions" placeholder="PC, page, sequence or action" autocomplete="off" spellcheck="false"><span id="palette-count" class="muted"></span></label>
    <div id="palette-list" role="listbox" aria-label="Results"></div></div>`;
  modalRoot.hidden = false;
  const input = $('#palette-input');
  const list = $('#palette-list');
  let items = paletteCommands();
  let shown = [];
  let at = 0;
  const draw = () => {
    const words = input.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const groups = new Map();
    for (const item of items) {
      const parts = [item.group, item.label, String(item.hint)];
      const text = [...parts, ...parts.map(t)].join(' ').toLowerCase();
      if (!words.every((word) => text.includes(word)) || (!words.length && !['Go to', 'Do'].includes(item.group))) continue;
      const group = groups.get(item.group) || groups.set(item.group, []).get(item.group);
      if (group.length < (words.length ? 8 : 24)) group.push(item);
    }
    shown = [...groups.values()].flat();
    at = Math.min(at, Math.max(0, shown.length - 1));
    let index = -1;
    list.innerHTML = [...groups].map(([group, members]) => `<p>${escapeHtml(group)}</p>${members.map((item) => {
      index += 1;
      return `<div id="palette-${index}" role="option" class="option" data-index="${index}" aria-selected="${index === at}">${icon(item.icon, 13)}<span>${escapeHtml(item.label)}</span><span class="mono">${escapeHtml(item.hint)}</span></div>`;
    }).join('')}`).join('') || '<p>No match.</p>';
    $('#palette-count').textContent = `${shown.length} shown`;
    input.setAttribute('aria-activedescendant', shown.length ? `palette-${at}` : '');
    $(`#palette-${at}`)?.scrollIntoView({ block: 'nearest' });
  };
  const run = (item) => {
    if (!item) return;
    closeModal();
    if (!item.href) item.run();
    else if (!openAgain(item.href)) location.hash = item.href;
  };
  input.oninput = () => { at = 0; draw(); };
  input.onkeydown = (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step) at = (at + step + shown.length) % Math.max(1, shown.length);
    else if (event.key === 'Enter') return event.preventDefault(), run(shown[at]);
    else return;
    event.preventDefault();
    draw();
  };
  list.onclick = (event) => run(shown[event.target.closest('.option')?.dataset.index]);
  draw();
  input.focus();
  const get = (path) => api(path).catch(() => []);
  const [live, machines, sequences, apps] = await Promise.all(['monitoring', 'machines', 'task-sequences', 'applications'].map((name) => get(`/api/${name}`)));
  if (!input.isConnected) return;
  items = [
    ...items,
    ...live.map((d) => ({ group: 'PCs', label: d.computerName || d.id, hint: `${deploymentStatus(d)[0]}, ${d.stepName || 'no step yet'}`, icon: 'pulse', href: `#/monitoring/${enc(d.id)}` })),
    ...machines.map((m) => ({ group: 'Machines', label: machineVar(m, 'OSDComputerName') || m.description || m.serialNumber || m.guid, hint: m.serialNumber || m.uuid || m.macAddresses[0] || '', icon: 'laptop', href: `#/machines/${enc(m.guid)}` })),
    ...sequences.map((ts) => ({ group: 'Sequences', label: ts.name || ts.id, hint: ts.id, icon: 'list', href: `#/task-sequences/${enc(ts.id)}` })),
    ...apps.map((app) => ({ group: 'Applications', label: app.name, hint: [app.publisher, app.version].filter(Boolean).join(' '), icon: 'box', href: `#/applications/${enc(app.guid)}` })),
  ];
  draw();
}
