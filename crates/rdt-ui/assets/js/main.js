'use strict';

// Click actions, event wiring and start-up. Loaded last.
// Classic scripts loaded in order by index.html: they share one global scope.

async function deleteSequence(id) {
  if (!confirm(`Delete task sequence ${id}? The TS.xml body and its Control folder are removed. Payload folders are kept.`)) return;
  try {
    await api(`/api/task-sequences/${enc(id)}`, { method: 'DELETE' });
    toast('Task sequence deleted');
    location.hash = '#/task-sequences';
    render();
  } catch (error) {
    toast(error.message, 'error');
  }
}

async function deleteCatalogEntry(kind, guid, name, endpoint) {
  const question = kind === 'application'
    ? `Remove ${name} from the catalog? The Applications folder is kept.`
    : `Remove ${name} from ${kind} metadata? Files in the share are kept.`;
  if (!confirm(question)) return;
  try {
    await api(`/api/${endpoint}/${enc(guid)}`, { method: 'DELETE' });
    toast(`${name} removed`);
    render();
  } catch (error) {
    toast(error.message, 'error');
  }
}

const actions = {
  'close-modal': () => closeModal(),
  conditions: () => editConditions(),
  retry: () => render(),
  'finish-view': (element) => openFinishSummary(element.dataset.id),
  'app-new': () => appForm(null),
  'profile-new': () => profileForm(null),
  'app-edit': (element) => appForm(state.apps.find((app) => app.guid === element.dataset.guid)),
  'app-delete': (element) => {
    const app = state.apps.find((item) => item.guid === element.dataset.guid);
    if (app) deleteCatalogEntry('application', app.guid, app.name, 'applications');
  },
  'winget-refresh': async (element) => {
    element.disabled = true;
    try {
      const info = await api('/api/winget/refresh', { method: 'POST' });
      toast(`winget catalog refreshed: ${info.packages} packages`);
      loadWingetInfo();
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      element.disabled = false;
    }
  },
  'winget-add': async () => {
    const ids = $$('input[name="winget-id"]:checked').map((input) => input.value);
    if (!ids.length) {
      toast('Select at least one package', 'error');
      return;
    }
    try {
      const result = await api('/api/winget/add', { method: 'POST', body: { ids } });
      const skipped = result.skipped.length ? `, ${result.skipped.length} already present` : '';
      toast(`Added ${result.added.length} application(s)${skipped}`);
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  },  'machine-new': () => machineForm(null),
  'machine-edit': (element) => machineForm(state.machines.find((m) => m.guid === element.dataset.guid)),
  'machine-delete': (element) => deleteCatalogEntry('machine record', element.dataset.guid, 'This machine', 'machines'),
  'machine-var-add': () => $('#m-vars').insertAdjacentHTML('beforeend', machineVarRow()),
  'machine-var-remove': (element) => element.closest('.var-row').remove(),
  'os-new': () => osForm(),
  'os-import': () => osImportForm(),
  'os-delete': (element) => deleteCatalogEntry('operating system', element.dataset.guid, element.dataset.name, 'operating-systems'),
  'driver-new': () => driverForm(),
  'driver-delete': (element) => deleteCatalogEntry('driver', element.dataset.guid, element.dataset.name, 'drivers'),
  'package-new': () => packageForm(),
  'package-delete': (element) => deleteCatalogEntry('package', element.dataset.guid, element.dataset.name, 'packages'),
  'save-xml': async (element) => {
    const editor = $('#ts-xml');
    if (!editor) return;
    try {
      await api(`/api/task-sequences/${enc(element.dataset.id)}/xml`, {
        method: 'PUT',
        body: { xml: editor.value },
      });
      toast('Task sequence XML saved');
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  },
  'delete-ts': (element) => deleteSequence(element.dataset.id),
  'save-settings': async (element) => {
    const file = element.dataset.file;
    const editor = file === 'bootstrap' ? $('#bootstrap-settings') : $('#custom-settings');
    if (!editor) return;
    try {
      await api(`/api/settings/${file}`, { method: 'PUT', body: { content: editor.value } });
      toast('Settings saved');
    } catch (error) {
      toast(error.message, 'error');
    }
  },
};

document.addEventListener('click', (event) => {
  const target = event.target.closest('[data-action]');
  if (!target) return;
  const handler = actions[target.dataset.action];
  if (!handler) return;
  event.preventDefault();
  handler(target, event);
});

modalRoot.addEventListener('click', (event) => {
  if (event.target === modalRoot) closeModal();
});

document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && !modalRoot.hidden) closeModal();
});

window.addEventListener('hashchange', render);

render();
api('/api/state')
  .then((data) => {
    state.ui = data;
    updateRail(data);
  })
  .catch(() => {
    /* the view reports the error */
  });
