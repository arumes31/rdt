'use strict';

// winget catalog: search and add.
// Classic scripts loaded in order by index.html: they share one global scope.

let wingetSearch = { query: '', hits: [] };
let wingetSearchCtl;
let wingetGrid = null;

const wingetColumns = [
  { key: 'name', label: 'Name', width: 240, value: (hit) => hit.name, html: (hit) => `<strong>${escapeHtml(hit.name)}</strong>` },
  { key: 'id', label: 'ID', width: 260, value: (hit) => hit.id, html: (hit) => `<span class="mono">${escapeHtml(hit.id)}</span>` },
  { key: 'publisher', label: 'Publisher', width: 180, value: (hit) => hit.publisher },
  { key: 'version', label: 'Version', width: 120, value: (hit) => hit.version, html: (hit) => `<span class="mono">${escapeHtml(hit.version)}</span>` },
  { key: 'state', label: 'On the share', width: 120, filter: false, value: (hit) => (inCatalog(hit) ? 'Added' : ''), html: (hit) => (inCatalog(hit) ? badge('Added', 'ok') : '<span class="muted">No</span>') },
];
const inCatalog = (hit) => state.apps.some((app) => isWinget(app) && app.comments.slice(WINGET_MARK.length).trim().toLowerCase() === hit.id.toLowerCase());

async function viewWinget() {
  state.apps = await api('/api/applications');
  setPage('winget catalog', '', `${tool('winget-refresh', 'refresh', 'Refresh catalog', { main: true, need: 'admin' })}${tool('', 'box', 'Applications', { href: '#/applications' })}`);
  $('#page-filters').innerHTML = `<span id="winget-info" class="muted"></span>
    <form id="winget-search" role="search"><input type="search" name="q" value="${escapeHtml(wingetSearch.query)}" placeholder="ID, name, publisher or moniker" aria-label="Search the winget catalog"><button class="btn" type="submit">Search</button></form>`;
  setView('<div id="winget-error"></div><div id="winget-results" class="fill"></div>');
  wingetGrid = createGrid($('#winget-results'), {
    id: 'winget',
    label: 'winget packages',
    rows: wingetSearch.hits,
    key: (hit) => hit.id,
    cols: wingetColumns,
    select: true,
    bulk: (hits) => tool('winget-add', 'plus', `Add ${plural(hits.filter((hit) => !inCatalog(hit)).length, 'application')}`, { main: true, need: 'admin' }),
    empty: { title: 'Search the catalog', text: 'Find packages by ID, name, publisher or moniker, tick them and add them to the applications of this share.' },
  });
  $('#winget-search').onsubmit = (event) => {
    event.preventDefault();
    searchWinget(event.target.elements.q.value.trim());
  };
  await loadWingetInfo();
}

async function loadWingetInfo() {
  let text;
  try {
    const info = await api('/api/winget');
    text = info ? `${info.packages.toLocaleString()} packages, downloaded ${formatDate(info.downloaded)}` : 'Not downloaded yet. Refresh the catalog first.';
  } catch (error) {
    text = error.message;
  }
  if ($('#winget-info')) $('#winget-info').textContent = text;
}

async function searchWinget(query) {
  wingetSearchCtl?.abort();
  const ctl = wingetSearchCtl = new AbortController();
  try {
    const hits = await api(`/api/winget/search?q=${enc(query)}`, { signal: ctl.signal });
    if (ctl.signal.aborted) return;
    wingetSearch = { query, hits };
    $('#winget-error').innerHTML = hits.length ? '' : banner('info', `No package matches "${query}".`);
    wingetGrid.update(hits);
  } catch (error) {
    if (ctl.signal.aborted || error.name === 'AbortError') return;
    $('#winget-error').innerHTML = banner('error', error.message);
  }
}

async function addFromWinget(button) {
  const ids = wingetGrid.picked().filter((hit) => !inCatalog(hit)).map((hit) => hit.id);
  if (!ids.length) return toast('Every selected package is already on the share.', 'error');
  await withBusy(button, async () => {
    try {
      const result = await api('/api/winget/add', { method: 'POST', body: { ids } });
      const skipped = result.skipped.length ? `, ${result.skipped.length} already present` : '';
      toast(`Added ${plural(result.added.length, 'application')}${skipped}`);
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

async function refreshWinget(button) {
  await withBusy(button, async () => {
    toast('Downloading the winget catalog…', 'info');
    try {
      const info = await api('/api/winget/refresh', { method: 'POST' });
      toast(`winget catalog refreshed: ${info.packages.toLocaleString()} packages`);
      if (['applications', 'winget', 'dashboard'].includes(currentRoute().name) && modalRoot.hidden && !recordChanged()) render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}
