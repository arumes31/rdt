'use strict';

// Sites: the agents that boot and deploy PCs at other places.
// Classic scripts loaded in order by index.html: they share one global scope.

let siteData = { sites: [] };

const siteState = (site) => {
  if (site.blocked) return ['Blocked', 'error'];
  if (!site.lastSeen) return ['Joined', 'info'];
  if (!site.online) return ['Offline', 'error'];
  return site.status.problems.length ? ['Attention', 'warn'] : ['Online', 'ok'];
};
const siteBoot = (site) => {
  if (!site.status.bootImage) return ['None yet', 'warn'];
  return site.status.bootImage === siteData.bootImage ? ['Current', 'ok'] : ['Updating', 'warn'];
};
const siteLines = (id) => $(id).value.split('\n').map((line) => line.trim()).filter(Boolean);

const siteColumns = [
  { key: 'name', label: 'Site', width: 150, value: (s) => s.name, html: (s) => `<strong>${escapeHtml(s.name)}</strong>` },
  { key: 'state', label: 'State', width: 100, value: (s) => siteState(s)[0], html: (s) => badge(...siteState(s)) },
  { key: 'running', label: 'Deploying', width: 130, value: (s) => s.status.running.join(', ') },
  { key: 'boot', label: 'Boot image', width: 100, value: (s) => siteBoot(s)[0], html: (s) => badge(...siteBoot(s)) },
  { key: 'cached', label: 'Cached', width: 80, num: true, filter: false, value: (s) => s.status.cachedBytes, html: (s) => formatBytes(s.status.cachedBytes) },
  { key: 'free', label: 'Free', width: 80, num: true, filter: false, value: (s) => s.status.freeBytes, html: (s) => formatBytes(s.status.freeBytes) },
  { key: 'dhcp', label: 'DHCP', width: 180, value: (s) => s.status.dhcp, html: (s) => `<span class="truncate" title="${escapeHtml(s.status.dhcp)}">${escapeHtml(s.status.dhcp)}</span>` },
  { key: 'address', label: 'Address', width: 110, value: (s) => s.status.address, html: (s) => `<span class="mono">${escapeHtml(s.status.address)}</span>` },
  { key: 'seen', label: 'Last seen', width: 160, filter: false, value: (s) => s.lastSeen, html: (s) => `<span class="mono">${escapeHtml(formatDate(s.lastSeen))}</span>` },
];

const cacheUntil = (item) => {
  if (item.inUse) return badge('In use', 'info');
  return item.pinned ? badge('Pinned', 'ok') : escapeHtml(new Date(item.expires * 1000).toLocaleDateString());
};

function siteRecord(site) {
  const { settings, status } = site;
  const cache = [...status.cache].sort((a, b) => b.bytes - a.bytes);
  const hour = (id, value) => `<input type="number" id="${id}" min="0" max="24" value="${value}">`;
  return `${status.problems.map((text) => banner('warn', text)).join('')}
    ${status.preloadMissingBytes ? banner('info', `${formatBytes(status.preloadMissingBytes)} of the preload and the pinned content are still to be downloaded.`) : ''}
    <form id="site-form"><div class="form-grid">
      <div class="field"><label for="site-limit">Bandwidth limit (KB/s, 0 for none)</label><input type="number" id="site-limit" min="0" value="${settings.limitKbps}"></div>
      <div class="field"><label for="site-from">Limit from hour</label>${hour('site-from', settings.limitFrom)}</div>
      <div class="field"><label for="site-to">Limit until hour</label>${hour('site-to', settings.limitTo)}<span class="hint">Equal hours: always</span></div>
      </div>
      <label class="check"><input type="checkbox" id="site-keep" ${settings.keepAdminPassword ? 'checked' : ''}><span>Keep the default administrator password at the site<small>Encrypted, for deployments while this server cannot be reached</small></span></label>
      <div class="field"><label for="site-preload">Preload: fetch now, before a PC asks for it</label><textarea id="site-preload" class="code" rows="3" placeholder="Operating Systems\\Windows 11">${escapeHtml(settings.preload.join('\n'))}</textarea></div>
      <div class="field"><label for="site-pins">Pinned: always present and never removed</label><textarea id="site-pins" class="code" rows="3" placeholder="DriverPacks\\Lenovo\\21AB">${escapeHtml(settings.pins.join('\n'))}</textarea><span class="hint">One folder or file of the share per line.</span></div>
      <button type="submit" class="btn btn-primary" data-need="admin">Save</button>
    </form>
    <table class="g mt"><thead><tr><th>Cached content</th><th class="num">Size</th><th>Last new deployment</th><th>Kept until</th></tr></thead>
      <tbody>${cache.map((item) => `<tr><td>${escapeHtml(item.name)}</td><td class="num">${formatBytes(item.bytes)}</td><td>${item.lastDeployment ? escapeHtml(formatDate(item.lastDeployment)) : '<span class="muted">None yet</span>'}</td><td>${cacheUntil(item)}</td></tr>`).join('') || '<tr class="none"><td colspan="4">Nothing yet. Content arrives with the first deployment.</td></tr>'}</tbody></table>`;
}

function wireSite(root, site) {
  $('#site-form', root).onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        await api(`/api/sites/${enc(site.id)}`, { method: 'PUT', body: {
          limitKbps: Number($('#site-limit').value) || 0,
          limitFrom: Number($('#site-from').value) || 0,
          limitTo: Number($('#site-to').value) || 0,
          keepAdminPassword: $('#site-keep').checked,
          preload: siteLines('#site-preload'),
          pins: siteLines('#site-pins'),
        } });
        toast(`${site.name} saved. The agent takes it over within a minute.`);
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

async function blockSite(site) {
  const change = async () => {
    await api(`/api/sites/${enc(site.id)}/blocked`, { method: 'POST', body: { blocked: !site.blocked } });
    toast(site.blocked ? `${site.name} may connect again` : `${site.name} is blocked`);
    render();
  };
  if (site.blocked) return change().catch((error) => toast(error.message, 'error'));
  confirmRemove({
    title: 'Block agent',
    body: `<p><b>${escapeHtml(site.name)}</b> gets no more files and no passwords. What it has stays on it.</p>
      <p>If the device was stolen, also change the default administrator password: the site may have kept it.</p>`,
    run: change,
  });
}

function removeSite(site) {
  confirmRemove({
    title: 'Remove site',
    body: `<p>The agent of <b>${escapeHtml(site.name)}</b> loses its access and must join again with a new code. Its cached files stay on it.</p>`,
    run: async () => {
      await api(`/api/sites/${enc(site.id)}`, { method: 'DELETE' });
      toast(`${site.name} removed`);
      render();
    },
  });
}

function siteForm() {
  openModal('Add site', `<form id="site-new">
    <div class="field"><label for="site-name">Name</label><input type="text" id="site-name" maxlength="40" required placeholder="Branch office"></div>
    <label class="check"><input type="checkbox" id="site-new-keep"><span>Keep the default administrator password at the site<small>Encrypted. Without it, the technician enters a password while this server cannot be reached.</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Create code</button></div></form>`);
  $('#site-new').onsubmit = (event) => {
    event.preventDefault();
    const name = $('#site-name').value.trim();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        const answer = await api('/api/sites', { method: 'POST', body: { name, settings: { keepAdminPassword: $('#site-new-keep').checked } } });
        openModal(`Join ${name}`, `<p>Run this on the agent within 15 minutes. The code works once.</p>
          <pre class="code" id="site-command">${escapeHtml(answer.command)}</pre>
          <p class="hint">Assigning addresses needs a range, such as <span class="mono">--dhcp-range 10.20.0.100-10.20.0.199</span>. Without one the agent only adds the boot information.</p>
          <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button><button class="btn btn-primary" type="button" id="site-copy">Copy command</button></div>`, true);
        $('#site-copy').onclick = () => copyText(answer.command, 'Command copied');
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

function siteIndexText({ index, address }) {
  if (index.error) return `The share could not be read: ${index.error}`;
  if (!index.generation) return 'Reading the share for the first time. Agents wait until this is done, which can take hours on a large share.';
  return `${address} · ${formatBytes(index.alwaysBytes)} always at every site, ${formatBytes(index.demandBytes)} on request`;
}

async function viewSites([id]) {
  siteData = await api('/api/sites');
  if (!siteData.enabled) {
    setPage('Sites', 'agents at other places');
    return setView(emptyState('Site agents are off', 'An agent is a small Linux box that boots and deploys PCs at another place. Set RDT_SITES_BIND, for example to 0.0.0.0:8443, and restart the server.'));
  }
  setPage('Sites', siteIndexText(siteData), tool('site-new', 'plus', 'Add site', { main: true, need: 'admin' }));
  const { index } = siteData;
  const notes = [
    !siteData.bootConfigured && 'RDT_SITES_BOOT is not set: agents get no boot files, and PCs cannot start from the network there.',
    index.problems.length && `Agents do not get these files: ${index.problems.join('; ')}`,
    index.unsettled.length && `Still changing, agents keep the version they have: ${index.unsettled.join('; ')}`,
  ].filter(Boolean);
  if (id) rememberOpen('sites', id);
  setView(`${notes.map((text) => banner('warn', text)).join('')}<div id="site-list" class="fill"></div>`);
  createGrid($('#site-list'), {
    id: 'sites',
    label: 'Sites',
    rows: siteData.sites,
    key: (s) => s.id,
    cols: siteColumns,
    bar: $('#page-filters'),
    chips: [{ id: 'trouble', label: 'Needs attention', test: (s) => siteState(s)[1] !== 'ok' }],
    record: { title: (s) => s.name, note: (s) => (s.status.version ? `rdt ${s.status.version}` : ''), html: siteRecord, wire: wireSite },
    menu: (s) => [
      { label: 'Copy row', run: () => copyRow(siteColumns, s) },
      '-',
      { label: s.blocked ? 'Unblock agent' : 'Block agent', danger: !s.blocked, need: 'admin', run: () => blockSite(s) },
      { label: 'Remove', danger: true, need: 'admin', run: () => removeSite(s) },
    ],
    empty: {
      title: 'No sites yet',
      text: 'Add a site to get a one-time code. The agent joins with it and then keeps rules, scripts and boot files current by itself.',
      action: '<button type="button" class="btn btn-primary" data-need="admin" data-action="site-new">Add site</button>',
    },
  });

}
