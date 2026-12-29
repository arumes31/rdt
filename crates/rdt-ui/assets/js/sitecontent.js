'use strict';

// Which sites get an application or a task sequence. The main share always has everything.
// Classic scripts loaded in order by index.html: they share one global scope.

/** Every site with its name, and what sites miss. Asked again with each page that shows it. */
let siteContent = { sites: [], gaps: [] };

const loadSiteContent = async () => { siteContent = await optional('/api/site-content', { sites: [], gaps: [] }); };
const siteName = (id) => siteContent.sites.find((site) => site.id === id)?.name || t('Unknown site');

function availableText(entry) {
  const sites = entry.sites || [];
  if (!sites.length) return t('Master only');
  return sites.includes('all') ? t('All sites') : sites.map(siteName).join(', ');
}

const availableColumn = { key: 'sites', label: 'Available at', width: 140, value: availableText,
  html: (entry) => (entry.sites?.length ? `<span class="truncate" title="${escapeHtml(availableText(entry))}">${escapeHtml(availableText(entry))}</span>` : `<span class="muted">${escapeHtml(availableText(entry))}</span>`) };
const availableChip = { id: 'at-sites', label: 'Available at sites', test: (entry) => entry.sites?.length > 0 };

/** The field "Available at" of a form, or of a property sheet (`sheet`). `chosen` is what the entry has. */
function siteField(chosen, prefix, sheet = false) {
  const sites = chosen || [];
  const mode = !sites.length ? 'master' : sites.includes('all') ? 'all' : 'some';
  if (!siteContent.sites.length && mode === 'master') {
    if (sheet) return sheetRow('Available at', '<span class="hint">Master only: there are no other sites (rdt-anywhere) yet.</span>');
    return '<p class="hint">Available at: this matters only with other sites (rdt-anywhere), and there are none yet.</p>';
  }
  // A site the entry names and nobody knows stays, or saving would drop it.
  const known = [...siteContent.sites, ...sites.filter((id) => id !== 'all' && !siteContent.sites.some((site) => site.id === id)).map((id) => ({ id, name: t('Unknown site'), approved: true }))];
  const modes = [['master', 'Master only'], ['all', 'All sites'], ['some', 'Selected sites']];
  const list = `<div class="options" ${mode === 'some' ? '' : 'hidden'}>${known.map((site) => `<label class="check"><input type="checkbox" name="site" value="${escapeHtml(site.id)}" ${sites.includes(site.id) ? 'checked' : ''}><span translate="no">${escapeHtml(site.name)}</span>${site.approved ? '' : ` ${badge('Waiting for approval', 'warn')}`}</label>`).join('') || `<span class="hint">${t('No sites yet')}</span>`}</div>`;
  const hint = 'PCs of the main share can always use it.';
  if (sheet) return sheetRow('Available at', `<div class="site-field">${switchField('available', 'Available at', modes, mode)}${list}</div>`, { hint });
  return `<div class="field site-field"><label for="${prefix}-available">Available at</label>
    <select id="${prefix}-available" name="available">${modes.map(([value, label]) => `<option value="${value}" ${mode === value ? 'selected' : ''}>${label}</option>`).join('')}</select>
    ${list}<span class="hint">${hint}</span></div>`;
}
document.addEventListener('change', (event) => {
  if (event.target.name === 'available') event.target.closest('.site-field').querySelector('.options').hidden = event.target.value !== 'some';
});

/** What the field says, or undefined when the form has none: the server then keeps the sites. Null after a message. */
function readSites(form) {
  const select = $('select[name="available"], input[name="available"]:checked', form);
  if (!select) return undefined;
  if (select.value === 'master') return [];
  if (select.value === 'all') return ['all'];
  const sites = $$('.site-field input[name="site"]:checked', form).map((input) => input.value);
  if (sites.length) return sites;
  toast('Select at least one site, or choose Master only.', 'error');
  return null;
}

// ----- gaps: something goes to a site without the applications it needs there ----

const gapSites = (gap) => gap.sites.map(siteName).join(', ');
const gapSubject = (gap) => (gap.kind === 'rules' ? t('The rules') : gap.name);

const gapRows = (gaps) => `<table class="g boxed"><thead><tr><th>Used by</th><th>Missing application</th><th>Site</th></tr></thead><tbody translate="no">${gaps
  .map((gap) => `<tr><td>${escapeHtml(gapSubject(gap))}</td><td>${escapeHtml(gap.applications.map((app) => app.name).join(', '))}</td><td>${escapeHtml(gapSites(gap))}</td></tr>`).join('')}</tbody></table>`;

/** Give each missing application to the sites that miss it, and keep the sites it has. A gap names everything that is
 * missing, also what the missing applications need themselves. */
async function closeGaps(gaps) {
  const wanted = new Map();
  for (const gap of gaps) {
    for (const app of gap.applications) wanted.set(app.guid, new Set([...(wanted.get(app.guid) || []), ...gap.sites]));
  }
  // Applications with the same sites go in one call.
  const calls = new Map();
  for (const [guid, sites] of wanted) {
    const key = [...sites].sort().join(',');
    calls.set(key, [...(calls.get(key) || []), guid]);
  }
  for (const [sites, applications] of calls) {
    await api('/api/site-content', { method: 'POST', body: { applications, sites: sites.split(','), add: true } });
  }
}

/** After saving: name what a site misses, and offer to release it. */
function showGaps(gaps) {
  if (!gaps?.length) return;
  openModal('Applications missing at a site', `<p>It is saved. These applications are not available at sites that need them, so PCs there would go without:</p>
    ${gapRows(gaps)}
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Leave it</button><button class="btn btn-primary" type="button" id="gaps-close" data-need="sites:write">Release these applications too</button></div>`, true);
  $('#gaps-close').onclick = (event) => withBusy(event.currentTarget, async () => {
    try {
      await closeGaps(gaps);
      closeModal();
      toast('The applications are released');
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}

/** For one or many entries of a list. */
function releaseForm({ applications = [], sequences = [] }) {
  const entries = [...applications, ...sequences];
  const same = entries.every((entry) => availableText(entry) === availableText(entries[0]));
  openModal('Available at', `<form id="release-form"><p translate="no"><b>${escapeHtml(entries.map((entry) => entry.name || entry.id).join(', '))}</b></p>
    ${siteField(same ? entries[0].sites : [], 'release')}
    ${same ? '' : `<p class="hint">${t('The selected entries differ. This replaces the sites of all of them.')}</p>`}
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" ${siteContent.sites.length ? '' : 'disabled'}>Save</button></div></form>`);
  const form = $('#release-form');
  form.onsubmit = (event) => {
    event.preventDefault();
    const sites = readSites(form);
    if (!sites) return;
    withBusy($('[type="submit"]', form), async () => {
      try {
        const { gaps } = await api('/api/site-content', { method: 'POST', body: { applications: applications.map((app) => app.guid), sequences: sequences.map((ts) => ts.id), sites } });
        closeModal();
        toast('Saved. The sites take it over within a few minutes.');
        const own = new Set([...sequences.map((ts) => ts.id), ...applications.map((app) => catalogKey(app.guid))]);
        await render();
        showGaps(gaps.filter((gap) => own.has(gap.id) || own.has(catalogKey(gap.id)) || gap.applications.some((app) => own.has(catalogKey(app.guid)))));
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

/** On the page Sites: what one site gets, and what it misses. */
function siteReceives(site) {
  const got = site.receives;
  if (!got) return '';
  const gaps = siteContent.gaps.filter((gap) => gap.sites.includes(site.id)).map((gap) => ({ ...gap, sites: [site.id] }));
  const row = (label, names) => `<tr><td>${label}</td><td class="num">${names.length}</td><td translate="no">${escapeHtml(names.join(', ')) || '—'}</td></tr>`;
  return `<table class="g mt"><thead><tr><th>Available here</th><th class="num">Count</th><th>Together ${formatBytes(got.bytes)}</th></tr></thead><tbody>
      ${row('Task sequences', got.sequences)}${row('Applications', got.applications)}${row('Operating systems', got.systems)}</tbody></table>
    <p class="hint">Choose under "Available at" in an application or task sequence. Images follow the sequences.</p>
    ${gaps.length ? `${banner('warn', t('Something this site gets needs applications that it does not get.'))}${gapRows(gaps)}
      <button type="button" class="btn btn-primary" data-need="sites:write" data-action="site-gaps" data-id="${escapeHtml(site.id)}">Release these applications too</button>` : ''}`;
}

async function closeSiteGaps(id, button) {
  await withBusy(button, async () => {
    try {
      await closeGaps(siteContent.gaps.filter((gap) => gap.sites.includes(id)).map((gap) => ({ ...gap, sites: [id] })));
      toast('The applications are released');
      render();
    } catch (error) {
      toast(error.message, 'error');
    }
  });
}
