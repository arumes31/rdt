'use strict';

// Click actions, event wiring and start-up. Loaded last.
// Classic scripts loaded in order by index.html: they share one global scope.

async function deleteSequence(id, button) {
  if (!confirm(`Delete task sequence ${id}? The TS.xml body and its Control folder are removed. Payload folders are kept.`)) return;
  await withBusy(button, async () => {
    try {
      await api(`/api/task-sequences/${enc(id)}`, { method: 'DELETE' });
      toast('Task sequence deleted');
      if (location.hash === '#/task-sequences') render();
      else location.hash = '#/task-sequences';
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

async function deleteCatalogEntry(kind, guid, name, endpoint, button) {
  const question = kind === 'application'
    ? `Remove ${name} from the catalog? The Applications folder is kept.`
    : `Remove ${name} from ${kind} metadata? Files in the share are kept.`;
  if (!confirm(question)) return;
  await withBusy(button, async () => {
    try {
      await api(`/api/${endpoint}/${enc(guid)}`, { method: 'DELETE' });
      toast(`${name} removed`);
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

const actions = {
  'close-modal': () => closeModal(),
  'lock-token': () => { clearToken(); promptToken(); },
  conditions: () => editConditions(),
  retry: () => render(),
  'finish-view': (element) => openFinishSummary(element.dataset.id),
  'app-new': () => appForm(null),
  'profile-new': () => profileForm(null),
  'app-edit': (element) => appForm(state.apps.find((app) => app.guid === element.dataset.guid)),
  'app-delete': (element) => {
    const app = state.apps.find((item) => item.guid === element.dataset.guid);
    if (app) deleteCatalogEntry('application', app.guid, app.name, 'applications', element);
  },
  'winget-refresh': (element) => withBusy(element, async () => {
    try {
      const info = await api('/api/winget/refresh', { method: 'POST' });
      toast(`winget catalog refreshed: ${info.packages} packages`);
      loadWingetInfo();
    } catch (error) {
      toast(error.message, 'error');
    }
  }),
  'winget-add': (element) => {
    const ids = $$('input[name="winget-id"]:checked').map((input) => input.value);
    if (!ids.length) {
      toast('Select at least one package', 'error');
      return;
    }
    return withBusy(element, async () => {
      try {
        const result = await api('/api/winget/add', { method: 'POST', body: { ids } });
        const skipped = result.skipped.length ? `, ${result.skipped.length} already present` : '';
        toast(`Added ${result.added.length} application(s)${skipped}`);
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  },
  'machine-new': () => machineForm(null),
  'machine-edit': (element) => machineForm(state.machines.find((m) => m.guid === element.dataset.guid)),
  'machine-delete': (element) => deleteCatalogEntry('machine record', element.dataset.guid, 'This machine', 'machines', element),
  'machine-import': () => machineImportModal(),
  'machine-export': () => downloadText('/api/machines/export.csv', 'rdt-machines.csv').catch((e) => toast(e.message, 'error')),
  'autopilot-download': (element) => downloadText(`/api/autopilot/${enc(element.dataset.file)}`, element.dataset.file).catch((e) => toast(e.message, 'error')),
  'autopilot-download-all': () => downloadText('/api/autopilot/all.csv', 'autopilot-all.csv').catch((e) => toast(e.message, 'error')),
  'model-remove': (element) => withBusy(element, async () => {
    try {
      await api('/api/ops/models/remove', { method: 'POST', body: { make: element.dataset.make, key: element.dataset.key } });
      toast(`Removed ${element.dataset.make} ${element.dataset.key}`);
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  }),
  'machine-var-add': () => $('#m-vars').insertAdjacentHTML('beforeend', machineVarRow()),
  'machine-var-remove': (element) => element.closest('.var-row').remove(),
  'app-move': (element) => moveAppRow(element, Number(element.dataset.dir)),
  'os-new': () => osForm(),
  'os-import': () => osImportForm(),
  'os-delete': (element) => deleteCatalogEntry('operating system', element.dataset.guid, element.dataset.name, 'operating-systems', element),
  'driver-new': () => driverForm(),
  'driver-delete': (element) => deleteCatalogEntry('driver', element.dataset.guid, element.dataset.name, 'drivers', element),
  'package-new': () => packageForm(),
  'package-delete': (element) => deleteCatalogEntry('package', element.dataset.guid, element.dataset.name, 'packages', element),
  'save-xml': (element) => {
    const editor = $('#ts-xml');
    if (!editor) return;
    return withBusy(element, async () => {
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
    });
  },
  'delete-ts': (element) => deleteSequence(element.dataset.id, element),
  'save-settings': (element) => {
    const file = element.dataset.file;
    const editor = file === 'bootstrap' ? $('#bootstrap-settings') : $('#custom-settings');
    if (!editor) return;
    return withBusy(element, async () => {
      try {
        await api(`/api/settings/${file}`, { method: 'PUT', body: { content: editor.value } });
        toast('Settings saved');
      } catch (error) {
        toast(error.message, 'error');
      }
    });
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

document.addEventListener('change', (event) => {
  const input = event.target;
  if (!(input instanceof HTMLInputElement) || input.type !== 'checkbox') return;
  const list = input.closest('.app-order-list');
  if (!list) return;
  syncAppOrder(list);
});

window.addEventListener('hashchange', render);

updateLockButton();
render();
if (!['dashboard', 'task-sequences', 'new-task-sequence'].includes(currentRoute().name)) {
  api('/api/state')
    .then((data) => {
      state.ui = data;
      updateRail(data);
    })
    .catch(() => {
      /* the view reports the error */
    });
}
