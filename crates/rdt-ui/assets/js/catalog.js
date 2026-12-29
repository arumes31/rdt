'use strict';

// Operating systems, drivers and packages.
// Classic scripts loaded in order by index.html: they share one global scope.

const stateCell = (present) => badge(present ? 'Available' : 'Missing', present ? 'ok' : 'error');
const codeCell = (text) => text && `<span class="mono truncate" title="${escapeHtml(text)}">${escapeHtml(text)}</span>`;

// The pages of the three catalogs differ in their columns and texts only.
function catalogGrid({ id, kind, rows, cols, empty, chips = [], actions = () => [], bulk = null, remove = (row) => removeEntry(kind, id, row) }) {
  setView(`<div id="${id}-list" class="fill"></div>`);
  const grid = createGrid($(`#${id}-list`), {
    id,
    label: $('#page-title').textContent,
    rows,
    key: (row) => row.guid,
    cols,
    bar: $('#page-filters'),
    ...(bulk ? { select: true, bulk } : {}),
    chips: [...chips, { id: 'missing', label: 'Missing on the share', test: (row) => !(row.exists ?? row.folderExists) }],
    menu: (row) => [
      { label: 'Copy row', run: () => copyRow(cols, row) },
      { label: 'Copy GUID', run: () => copyText(row.guid, 'GUID copied') },
      ...actions(row),
      '-',
      { label: 'Remove', danger: true, need: `${id === 'drivers' ? 'drivers:write' : 'images:write'} delete`, run: () => remove(row) },
    ],
    empty,
  });
  exportGrid = () => grid.export(`rdt-${id}.csv`);
}

function removeEntry(kind, endpoint, row) {
  confirmRemove({
    title: `Remove ${kind}`,
    body: `<p><b>${escapeHtml(row.name)}</b> leaves the catalog. Its files on the share are kept. The server refuses while a task sequence still uses it.</p>`,
    run: async () => {
      await api(`/api/${endpoint}/${enc(row.guid)}`, { method: 'DELETE' });
      toast(`${row.name} removed`);
      render();
    },
  });
}

// The PC compares this hash before the first step that erases its disk.
const HASH_STATES = { recorded: ['Recorded', 'ok'], outdated: ['Outdated', 'error'], none: ['None', 'warn'] };

async function recordHash(system) {
  toast(`Reading ${system.imageFile}. A large image takes minutes, the page can be left.`);
  try {
    await api(`/api/operating-systems/${enc(system.guid)}/hash`, { method: 'POST' });
    toast(`Hash of ${system.name} recorded`);
    renderWhenIdle('operating-systems');
  } catch (error) {
    toast(error.message, 'error');
  }
}

async function viewOperatingSystems() {
  const [systems, ops] = await Promise.all([api('/api/operating-systems'), optional('/api/ops/status', null)]);
  state.os = systems;
  const files = new Map((ops?.osServicing || []).map((file) => [catalogKey(file.guid), file]));
  const rows = systems.map((system) => ({ ...system, file: files.get(catalogKey(system.guid)) }));
  setPage('Operating systems', 'in Control\\OperatingSystems.xml', [
    tool('os-import', 'disc', 'Import from ISO', { main: true, need: 'images:write' }),
    tool('os-new', 'plus', 'Register image', { need: 'images:write' }),
    tool('image-update', 'refresh', 'Update images'),
    tool('grid-export', 'download', 'Export grid'),
  ].join(''));
  catalogGrid({
    id: 'operating-systems',
    kind: 'operating system',
    rows,
    actions: (o) => (o.exists ? [{ label: 'Record file hash', need: 'images:write', run: () => recordHash(o) }] : []),
    chips: [{ id: 'old', label: `Older than ${OLD_IMAGE_DAYS} days`, test: (o) => o.exists && o.file && ageInDays(o.file.modified) > OLD_IMAGE_DAYS }],
    cols: [
      { key: 'name', label: 'Name', width: 260, value: (o) => o.name, html: (o) => `<strong>${escapeHtml(o.name)}</strong>` },
      { key: 'platform', label: 'Platform', width: 80, value: (o) => o.platform },
      { key: 'image', label: 'Image file', width: 320, value: (o) => o.imageFile, html: (o) => codeCell(o.imageFile) },
      { key: 'index', label: 'Index', width: 60, num: true, filter: false, value: (o) => Number(o.imageIndex || 1) },
      { key: 'size', label: 'Size', width: 80, num: true, filter: false, value: (o) => o.file?.sizeBytes ?? 0, html: (o) => (o.exists && o.file ? formatBytes(o.file.sizeBytes) : '') },
      { key: 'age', label: 'Age', width: 60, num: true, filter: false, value: (o) => (o.exists && o.file ? ageInDays(o.file.modified) : ''), html: (o) => (o.exists && o.file ? `<span class="${ageInDays(o.file.modified) > OLD_IMAGE_DAYS ? 'warn' : ''}" title="${escapeHtml(formatDate(o.file.modified))}">${ageInDays(o.file.modified)} d</span>` : '') },
      { key: 'hash', label: 'File hash', width: 90, value: (o) => (o.exists && o.file ? HASH_STATES[o.file.hashState][0] : ''), html: (o) => (o.exists && o.file ? badge(...HASH_STATES[o.file.hashState]) : '') },
      { key: 'state', label: 'State', width: 100, filter: false, value: (o) => (o.exists ? 'Available' : 'Missing'), html: (o) => stateCell(o.exists) },
    ],
    empty: {
      title: 'No operating systems registered',
      text: 'Take the editions out of a Windows setup ISO, or register a WIM or VHD image that already exists in the share.',
      action: '<button type="button" class="btn btn-primary" data-need="images:write" data-action="os-import">Import from ISO</button> <button type="button" class="btn" data-need="images:write" data-action="os-new">Register image</button>',
    },
  });
}

async function viewDrivers() {
  const drivers = await api('/api/drivers');
  setPage('Drivers', 'folders in Control\\Drivers.xml', `${tool('driver-new', 'plus', 'Register drivers', { main: true, need: 'drivers:write' })}${tool('grid-export', 'download', 'Export grid')}`);
  catalogGrid({
    id: 'drivers',
    kind: 'driver',
    rows: drivers,
    chips: lastUsedChips,
    bulk: () => '<button type="button" class="btn err" data-need="drivers:write delete" data-action="driver-remove">Remove</button>',
    remove: (driver) => removeDrivers([driver]),
    cols: [
      { key: 'name', label: 'Name', width: 260, value: (d) => d.name, html: (d) => `<strong>${escapeHtml(d.name)}</strong>` },
      { key: 'source', label: 'Source', width: 380, value: (d) => d.source, html: (d) => codeCell(d.source) },
      { key: 'class', label: 'Class', width: 120, value: (d) => d.class },
      lastUsedColumn,
      { key: 'state', label: 'State', width: 100, filter: false, value: (d) => (d.folderExists ? 'Available' : 'Missing'), html: (d) => stateCell(d.folderExists) },
    ],
    empty: {
      title: 'No drivers registered',
      text: 'Copy a driver folder into Out-of-Box Drivers, then register it here. A selection profile in the task sequence decides which ones it injects.',
      action: '<button type="button" class="btn btn-primary" data-need="drivers:write" data-action="driver-new">Register drivers</button>',
    },
  });
}

function removeDrivers(drivers) {
  const one = drivers.length === 1;
  confirmRemove({
    title: one ? 'Remove driver' : `Remove ${drivers.length} drivers`,
    body: `<p><b>${escapeHtml(drivers.slice(0, 10).map((driver) => driver.name).join(', '))}</b>${drivers.length > 10 ? ` <span>and ${drivers.length - 10} more</span>` : ''}</p>
      <p>They leave the catalog and its groups. PCs do not get them any more.</p>`,
    choice: 'Also delete their folders on the share. Folders that another driver uses stay.',
    run: async (files) => {
      const { deleted, problems } = await api('/api/drivers/remove', { method: 'POST', body: { guids: drivers.map((driver) => driver.guid), files } });
      toast(one ? `${drivers[0].name} removed` : `${drivers.length} drivers removed`);
      if (files) toast(`${plural(deleted, 'folder')} deleted`);
      if (problems.length) toast(problems.join(' '), 'error');
      render();
    },
  });
}

async function viewPackages() {
  const packages = await api('/api/packages');
  setPage('Updates & packages', 'in Control\\Packages.xml', `${tool('package-new', 'plus', 'Register package', { main: true, need: 'images:write' })}${tool('grid-export', 'download', 'Export grid')}`);
  catalogGrid({
    id: 'packages',
    kind: 'package',
    rows: packages,
    cols: [
      { key: 'name', label: 'Name', width: 260, value: (p) => p.name, html: (p) => `<strong>${escapeHtml(p.name)}</strong>` },
      { key: 'type', label: 'Type', width: 110, value: (p) => p.packageType },
      { key: 'version', label: 'Version', width: 110, value: (p) => p.version, html: (p) => codeCell(p.version) },
      { key: 'language', label: 'Language', width: 80, value: (p) => p.language },
      { key: 'source', label: 'Source', width: 340, value: (p) => p.source, html: (p) => codeCell(p.source) },
      { key: 'state', label: 'State', width: 100, filter: false, value: (p) => (p.folderExists ? 'Available' : 'Missing'), html: (p) => stateCell(p.folderExists) },
    ],
    empty: {
      title: 'No packages registered',
      text: 'Register a folder with CAB or MSU files that is already on the share. A sequence applies them when its option is on.',
      action: '<button type="button" class="btn btn-primary" data-need="images:write" data-action="package-new">Register package</button>',
    },
  });
}

// ----- dialogs ---------------------------------------------------------------

function osForm() {
  openModal(
    'Register operating system',
    `<form id="os-form">
      <div class="form-grid">
        <div class="field"><label for="os-name">Name</label><input id="os-name" name="name" required placeholder="Windows 11 Enterprise x64"></div>
        <div class="field"><label for="os-platform">Platform</label><select id="os-platform" name="platform"><option value="x64">x64</option><option value="x86">x86</option></select></div>
        <div class="field span-2"><label for="os-image">Image file</label><input id="os-image" name="imageFile" required placeholder="Operating Systems\\Windows 11\\install.wim"><span class="hint">Path relative to the share root. The file must already exist.</span></div>
        <div class="field"><label for="os-index">Image index</label><input id="os-index" name="imageIndex" type="number" min="1" value="1"></div>
        <div class="field"><label for="os-image-name">Image name</label><input id="os-image-name" name="imageName" placeholder="Windows 11 Enterprise"></div>
        <div class="field span-2"><label for="os-description">Description</label><input id="os-description" name="description"></div>
      </div>
      <div class="modal-foot">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>
      </div>
    </form>`,
    false,
  );

  $('#os-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const payload = {
      name: form.name.value.trim(),
      description: form.description.value.trim(),
      platform: form.platform.value,
      imageFile: form.imageFile.value.trim(),
      imageIndex: form.imageIndex.value.trim(),
      imageName: form.imageName.value.trim(),
    };
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        await api('/api/operating-systems', { method: 'POST', body: payload });
        toast('Operating system registered');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function driverForm() {
  openModal(
    'Register driver folder',
    `<form id="driver-form">
      <div class="field"><label for="driver-name">Name</label><input id="driver-name" name="name" required placeholder="Dell Latitude 7440"></div>
      <div class="field"><label for="driver-folder">Driver folder</label><input id="driver-folder" name="folder" required placeholder="Out-of-Box Drivers\\Dell\\Latitude 7440"><span class="hint">Path relative to the share root. The folder must already exist.</span></div>
      <div class="modal-foot">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>
      </div>
    </form>`,
    false,
  );

  $('#driver-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        await api('/api/drivers', {
          method: 'POST',
          body: { name: form.name.value.trim(), folder: form.folder.value.trim() },
        });
        toast('Driver registered');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}

function packageForm() {
  openModal(
    'Register package',
    `<form id="package-form">
      <div class="form-grid">
        <div class="field"><label for="pkg-name">Name</label><input id="pkg-name" name="name" required placeholder="2026-01 Cumulative Update"></div>
        <div class="field"><label for="pkg-type">Type</label><input id="pkg-type" name="packageType" value="Package" placeholder="Package"></div>
        <div class="field span-2"><label for="pkg-folder">Package folder</label><input id="pkg-folder" name="folder" required placeholder="Packages\\2026-01 CU x64"><span class="hint">Path relative to the share root. The folder must already exist.</span></div>
        <div class="field"><label for="pkg-version">Version</label><input id="pkg-version" name="version"></div>
        <div class="field"><label for="pkg-language">Language</label><input id="pkg-language" name="language" placeholder="en-us"></div>
      </div>
      <div class="modal-foot">
        <button class="btn" type="button" data-action="close-modal">Cancel</button>
        <button class="btn btn-primary" type="submit">Register</button>
      </div>
    </form>`,
    false,
  );

  $('#package-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    await withBusy(form.querySelector('button[type="submit"]'), async () => {
      try {
        await api('/api/packages', {
          method: 'POST',
          body: {
            name: form.name.value.trim(),
            folder: form.folder.value.trim(),
            packageType: form.packageType.value.trim(),
            version: form.version.value.trim(),
            language: form.language.value.trim(),
          },
        });
        toast('Package registered');
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  });
}
