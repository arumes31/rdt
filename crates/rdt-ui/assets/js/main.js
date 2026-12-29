'use strict';

// Pages, click actions, keyboard shortcuts and start-up. Loaded last.
// Classic scripts loaded in order by index.html: they share one global scope.

const routes = {
  dashboard: () => viewDashboard(),
  'new-task-sequence': () => viewSequenceForm(null),
  'task-sequences': ([id, part]) => (part === 'steps' ? viewStepEditor(id) : part === 'xml' ? viewSequenceXml(id) : id ? viewSequenceForm(id) : viewSequences()),
  machines: (rest) => viewMachines(rest),
  monitoring: (rest) => viewMonitoring(rest),
  history: () => viewHistory(),
  statistics: (rest) => viewStatistics(rest),
  run: (rest) => viewRun(rest),
  hardware: () => viewHardware(),
  applications: (rest) => viewApplications(rest),
  winget: () => viewWinget(),
  'operating-systems': () => viewOperatingSystems(),
  drivers: () => viewDrivers(),
  'driver-packs': (rest) => viewDriverPacks(rest),
  packages: () => viewPackages(),
  jobs: (rest) => viewJobs(rest),
  'boot-images': () => viewBootImages(),
  labels: () => viewLabels(),
  sites: (rest) => viewSites(rest),
  settings: () => viewSettings(),
  passwords: () => viewPasswords(),
  'built-in-apps': (rest) => viewBuiltInApps(rest),
  'domain-join': (rest) => viewDomainJoin(rest),
  compliance: () => viewCompliance(),
  wipes: () => viewWipes(),
  autopilot: () => viewAutopilot(),
  audit: () => viewAudit(),
  versions: (rest) => viewVersions(rest),
  users: (rest) => viewUsers(rest),
  account: () => viewAccount(),
  ...shareToolRoutes,
};
const pageTitles = {
  dashboard: 'Dashboard', 'new-task-sequence': 'New task sequence', 'task-sequences': 'Task sequences', machines: 'Machines', monitoring: 'Monitoring',
  history: 'Deployment history & timing', statistics: 'Statistics', applications: 'Applications', winget: 'winget catalog', 'operating-systems': 'Operating systems', drivers: 'Drivers',
  'driver-packs': 'Driver packs', packages: 'Updates & packages', jobs: 'Jobs', labels: 'Labels', 'boot-images': 'Boot images', sites: 'Sites', settings: 'Settings', autopilot: 'Autopilot hashes', audit: 'Audit trail',
  run: 'Deployment run', hardware: 'Hardware',
  ...shareToolTitles,
  versions: 'Version history', passwords: 'Passwords', 'built-in-apps': 'Built-in apps', 'domain-join': 'Offline domain join', compliance: 'Compliance', wipes: 'Wipe certificates', users: 'Users', account: 'My account',
};

const reported = (work) => work.catch(showError);

const actions = {
  skip: () => view.focus(),
  'nav-toggle': () => {
    const open = document.body.classList.toggle('nav-open');
    $('#nav-toggle').setAttribute('aria-expanded', String(open));
    if (open) ($('#tree [aria-current]') || $('#tree a')).focus();
  },
  menu: (element) => (menuAnchor === element ? closeMenus() : openMenu(element, menus[element.dataset.menu]())),
  'share-menu': (element) => (menuAnchor === element ? closeMenus() : openMenu(element, shareMenu())),
  palette: () => openPalette(),
  'tree-group': (element) => {
    const { group } = element.dataset;
    closedGroups.has(group) ? closedGroups.delete(group) : closedGroups.add(group);
    localStorage.setItem('rdt-tree', JSON.stringify([...closedGroups]));
    updateTree();
  },
  'close-modal': () => closeModal(),
  retry: () => { if (leaveRecord()) render(); },
  'grid-export': () => exportGrid?.(),
  'clear-selection': () => selectionGrid?.clear(),
  'queue-act': (element) => {
    if (element.dataset.run) commands[element.dataset.run]();
    else location.hash = `#/applications/${element.dataset.chip}`;
  },
  conditions: () => editConditions(),
  'screen-view': (element) => { const d = state.live.find((entry) => entry.id === element.dataset.id); if (d) viewScreen(d); },
  'finish-view': (element) => openFinishSummary(element.dataset.id),
  'statistics-runs': () => exportStatistics('runs.csv'),
  'statistics-durations': () => exportStatistics('durations.csv'),
  'run-summary': () => openFinishSummary(openRun.id),
  'run-log': () => downloadRunLog(),
  'run-bundle': (element) => downloadBundle(element),
  'run-ai': (element) => draftCause(element),

  'app-new': () => appForm(),
  'app-upload': () => uploadForm(),
  'app-files': (element) => { if (leaveRecord()) uploadForm(appByGuid(element.dataset.guid)); },
  'profile-new': () => withApps(() => profileForm()),
  'app-delete': (element) => removeApps([appByGuid(element.dataset.guid)]),
  'app-remove': () => removeApps(selectionGrid.picked()),
  'app-update': (element) => updateFromWinget(selectionGrid.picked(), element),
  'app-update-one': (element) => updateFromWinget([appByGuid(element.dataset.guid)], element),
  'app-sequence': () => addToSequences(selectionGrid.picked()),
  'app-bundle': () => profileForm(selectionGrid.picked().filter((app) => !isProfile(app)).map((app) => app.guid)),
  'pins-record': (element) => pinInstallers(selectionGrid.picked().filter((app) => !isProfile(app)), true, element),
  'pins-record-one': (element) => pinInstallers([appByGuid(element.dataset.guid)], true, element),
  'pins-remove-one': (element) => pinInstallers([appByGuid(element.dataset.guid)], false, element),
  'cache-set': () => wingetCacheForm(selectionGrid.picked()),
  'app-release': () => releaseForm({ applications: selectionGrid.picked() }),
  'ts-release': () => releaseForm({ sequences: selectionGrid.picked() }),
  'ts-available': () => { if (leaveRecord()) releaseForm({ sequences: [openSequence] }); },
  'site-gaps': (element) => closeSiteGaps(element.dataset.id, element),
  'app-export': () => appGrid.export('rdt-applications.csv', selectionGrid.picked()),
  'app-move': (element) => moveAppRow(element, Number(element.dataset.dir)),
  'winget-refresh': (element) => refreshWinget(element),
  'winget-add': (element) => addFromWinget(element),

  ...shareToolActions,
  'site-approve': (element) => { const site = siteData.sites.find((entry) => entry.id === element.dataset.id); if (site) approveSite(site).then(render); },
  'site-new': () => {
    if (currentRoute().name === 'sites') siteForm();
    else location.hash = '#/sites/new';
  },
  'machine-new': () => withMachines(() => machineForm(null)),
  'machine-delete': (element) => removeMachine(state.machines.find((m) => m.guid === element.dataset.guid)),
  'machine-import': () => machineImportModal(),
  'machine-export': () => reported(downloadText('/api/machines/export.csv', 'rdt-machines.csv')),
  'machine-var-add': () => $('#m-vars').insertAdjacentHTML('beforeend', machineVarRow()),
  'machine-var-remove': (element) => element.closest('.var-row').remove(),
  'autopilot-download-all': () => reported(downloadText('/api/autopilot/all.csv', 'autopilot-all.csv')),

  'os-new': () => osForm(),
  'os-import': () => osImportForm(),
  'image-update': () => commands.images(),
  'driver-new': () => driverForm(),
  'driver-sync': () => commands.drivers(),
  'packs-update': () => updatePacks(selectionGrid.picked()),
  'packs-remove': () => removePacks(selectionGrid.picked()),
  'driver-remove': () => removeDrivers(selectionGrid.picked()),
  'coverage-load': () => loadCoverage(),
  'coverage-refresh': (element) => refreshCoverage(element),
  'coverage-csv': () => reported(downloadText('/api/driver-packs/report.csv', 'rdt-driver-coverage.csv')),
  'run-cancel': (element) => cancelRun(element),
  'label-template': (element) => editTemplate(element.dataset.id),
  'label-template-new': () => editTemplate(null),
  'label-template-remove': (element) => removeTemplate(element.dataset.id),
  'label-printer': (element) => printerForm(element.dataset.id),
  'label-printer-new': () => printerForm(null),
  'label-printer-remove': (element) => removePrinter(element.dataset.id),
  'label-test': (element) => testLabel(element.dataset.id, element),
  'job-run': (element) => runJob(jobById(element.dataset.id), element),
  'job-schedule': (element) => scheduleForm(jobById(element.dataset.id)),
  'job-log': (element) => showRunLog(element.dataset),
  'boot-build': () => buildBootImage(),
  'boot-restore': () => restoreBootImage(),
  'model-queue': () => queueForm(),
  'package-new': () => packageForm(),

  'save-xml': (element) => {
    const editor = $('#ts-xml');
    if (!editor || !leaveOtherInputs(editor.parentElement)) return;
    const sent = inputState(editor.parentElement);
    return withBusy(element, async () => {
      try {
        const saved = await api(`/api/task-sequences/${enc(element.dataset.id)}/xml`, { method: 'PUT', body: { xml: editor.value, revision: editor.dataset.revision } });
        guardInput(editor.parentElement, sent);
        toast('Task sequence XML saved');
        // No longer one of the guided builder: its page would be the step editor now. Who edits XML stays there.
        const xml = `#/task-sequences/${enc(element.dataset.id)}/xml`;
        if (saved.editable || location.hash === xml) render();
        else location.hash = xml;
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  },
  'delete-ts': () => deleteSequence(currentRoute().rest[0]),
  'duplicate-ts': () => duplicateSequence(currentRoute().rest[0]),
  'steps-save': (element) => saveSteps(element),
  'steps-undo': () => travelSteps(stepEdit.past, stepEdit.future),
  'steps-redo': () => travelSteps(stepEdit.future, stepEdit.past),
  'steps-convert': (element) => convertSteps(element),
  'steps-more': (element) => stepMoreMenu(element),
  'step-add': (element) => stepAddMenu(element),
  'step-add-group': () => addGroup(),

  'apps-save': (element) => reported(saveBuiltInApps(element)),
  'apps-scan': (element) => reported(scanBuiltInApps(element)),
  'join-new': () => joinForm('new'),
  'join-upload': () => joinForm('upload'),
  'compliance-csv': () => reported(downloadText('/api/compliance.csv', 'rdt-compliance.csv')),
  'wipe-sequence': () => offerWipe(),
  'passwords-on': () => passwordsOn(),
  'passwords-off': () => passwordsOff(),
  'passwords-abandon': () => passwordsAbandon(),
  'passwords-move': (element) => withBusy(element, () => reported(switchPasswords({ on: true }, 'Passwords moved to the server'))),

  ...userActions,
  ...accountActions,

  'sim-run': () => runSimulation(),
  'settings-save': (element) => saveSettings(element),
  'settings-discard': () => discardSettings(),
  'settings-backup': () => {
    for (const [name, { file }] of Object.entries(iniFiles)) saveFile(new Blob([settingsDraft.ini[name].saved], { type: 'text/plain' }), file);
  },
  'copy-mcp': () => copyText(`rdt mcp ${quoted(share())}`, 'Command copied'),
  'alert-new': () => alertForm(),
  'alert-mail': () => mailForm(),
  'ai-settings': () => aiForm(),
  'webhook-test': (element) => withBusy(element, async () => {
    try {
      await api('/api/server/webhook-test', { method: 'POST' });
      toast('Test message sent');
    } catch (error) {
      toast(error.message, 'error');
    }
  }),
};

document.addEventListener('click', (event) => {
  const target = event.target.closest('[data-action]');
  const handler = target && actions[target.dataset.action];
  if (!handler) return;
  event.preventDefault();
  handler(target, event);
});

// Text that is marked up to a place beside the dialog ends in a click there, too.
let pressedOn = null;
modalRoot.addEventListener('pointerdown', (event) => { pressedOn = event.target; });
modalRoot.addEventListener('click', (event) => {
  if (event.target === modalRoot && pressedOn === modalRoot) leaveModal();
});

// Below 1024 px the tree lies over the page: a tap beside it closes it.
document.addEventListener('pointerdown', (event) => {
  if (document.body.classList.contains('nav-open') && !event.target.closest('#tree, #nav-toggle')) actions['nav-toggle']();
});

document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') {
    if (event.isComposing || event.defaultPrevented) return;
    if (!modalRoot.hidden) leaveModal();
    else if (document.body.classList.contains('nav-open')) {
      actions['nav-toggle']();
      $('#nav-toggle').focus();
    }
    return;
  }
  const key = event.key.toLowerCase();
  const command = event.ctrlKey || event.metaKey;
  if (command && !event.shiftKey && !event.altKey && key === 'k') {
    event.preventDefault();
    // Not over a dialog: it would throw away what was typed there.
    if (modalRoot.hidden || $('.palette', modalRoot)) openPalette();
  } else if (command && key === ',' && can('settings:read') && modalRoot.hidden) {
    event.preventDefault();
    location.hash = '#/settings';
  } else if (event.altKey && !command && key === 'n' && can('sequences:write') && modalRoot.hidden) {
    event.preventDefault();
    location.hash = '#/new-task-sequence';
  }
});

document.addEventListener('change', (event) => {
  const input = event.target;
  if (!(input instanceof HTMLInputElement) || input.type !== 'checkbox') return;
  const list = input.closest('.app-order-list');
  if (!list) return;
  syncAppOrder(list);
});

window.addEventListener('hashchange', () => {
  if (location.hash === renderedHash) return;
  if (leaveRecord()) render();
  else history.replaceState(null, '', renderedHash);
});

// A link to the list that is already open fires no hashchange, though its row or filter may be closed by now.
function openAgain(href) {
  if (href !== location.hash || !$('[data-grid]', view)) return false;
  if (leaveRecord()) {
    renderedHash = null;
    render();
  }
  return true;
}
document.addEventListener('click', (event) => {
  const link = event.target.closest('a[href^="#/"]');
  if (link && !event.ctrlKey && !event.metaKey && !event.shiftKey && openAgain(link.getAttribute('href'))) event.preventDefault();
});

$('#menus').innerHTML = Object.keys(menus).map((name) => `<button type="button" class="bar-btn" data-action="menu" data-menu="${name}" aria-haspopup="menu" aria-expanded="false">${name}</button>`).join('');
$('#menus').addEventListener('pointerover', (event) => {
  // With one menu open the others open on hover, as in any menu bar.
  const button = event.target.closest('[data-menu]');
  if (button && menuAnchor?.closest('#menus') && menuAnchor !== button) openMenu(button, menus[button.dataset.menu]());
});
$('#nav-toggle').innerHTML = icon('list', 15);
$('#palette-open').innerHTML = `${icon('search', 13)}<span>Search or run</span><kbd>Ctrl K</kbd>`;

loadBrand();
// The first page waits for its language, so that it does not change under the eyes.
loadLanguage().finally(() => {
  afterEntra();
  refreshShell();
  render();
});
