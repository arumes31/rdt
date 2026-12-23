'use strict';

// Sites: the agents that boot and deploy PCs at other places.
// Classic scripts loaded in order by index.html: they share one global scope.

let siteData = { sites: [] };
let refreshSites = async () => {};

const siteState = (site) => {
  if (site.blocked) return ['Blocked', 'error'];
  if (!site.approved) return ['Waiting for approval', 'warn'];
  if (!site.lastSeen) return ['Joined', 'info'];
  if (!site.online) return ['Offline', 'error'];
  return site.status.problems.length ? ['Attention', 'warn'] : ['Online', 'ok'];
};
const siteBoot = (site) => {
  if (!site.status.bootImage) return ['None yet', 'warn'];
  return site.status.bootImage === siteData.bootImage ? ['Current', 'ok'] : ['Updating', 'warn'];
};
/** Does the agent run the program this server has for its kind of machine? */
const siteProgram = (site) => siteData.programs.find((program) => program.machine === site.status.machine);
const siteUpdate = (site) => {
  if (!site.status.version) return ['', ''];
  if (!site.status.program) return ['Updated by hand', ''];
  const program = siteProgram(site);
  if (!program?.hash) return ['No program here', ''];
  if (program.hash === site.status.program) return ['Current', 'ok'];
  if (site.settings.update === 'off') return ['Differs from this server', 'info'];
  if (site.settings.update === 'signed' && !program.signed) return ['Not signed', 'warn'];
  return [site.status.update ? 'Updating' : 'Update waits', 'info'];
};

function siteUpdateField(site) {
  const program = siteProgram(site);
  const option = (value, label, off = false) => `<option value="${value}" ${site.settings.update === value ? 'selected' : ''} ${off ? 'disabled' : ''}>${label}</option>`;
  const has = program?.hash
    ? `This server has ${program.version ? `rdt ${program.version}` : 'a program'} for this kind of machine, ${program.signed ? 'signed with the release key.' : `not signed: ${program.problem}.`}`
    : 'This server has no program for this kind of machine. Put one into its programs folder.';
  return `<div class="field"><label for="site-update">Updates of the agent</label><select id="site-update">
      ${option('off', 'Off')}
      ${option('signed', `Signed releases of RDT only${siteData.signedUpdates ? '' : ' (this version of rdt has no release key)'}`, !siteData.signedUpdates)}
      ${option('any', 'Any program in the programs folder of this server')}</select>
      <span class="hint">${escapeHtml(has)} The agent updates while no PC is connected, and goes back by itself when the new program does not report.${site.status.update ? ` Now: ${escapeHtml(site.status.update)}.` : ''}</span></div>`;
}

const siteLines = (id) => $(id).value.split('\n').map((line) => line.trim()).filter(Boolean);

const siteColumns = [
  { key: 'name', label: 'Site', width: 150, value: (s) => s.name, html: (s) => `<strong>${escapeHtml(s.name)}</strong>` },
  { key: 'state', label: 'State', width: 150, value: (s) => siteState(s)[0], html: (s) => badge(...siteState(s)) },
  { key: 'running', label: 'Deploying', width: 130, value: (s) => s.status.running.join(', ') },
  { key: 'boot', label: 'Boot image', width: 100, value: (s) => siteBoot(s)[0], html: (s) => badge(...siteBoot(s)) },
  { key: 'version', label: 'Version', width: 170, value: (s) => `${s.status.version} ${siteUpdate(s)[0]}`.trim(), html: (s) => (s.status.version ? `<span class="mono">${escapeHtml(s.status.version)}</span> ${badge(...siteUpdate(s))}` : '') },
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

const siteFacts = (site) => facts([
  ['Joined from', `<span class="mono">${escapeHtml(site.joinedFrom)}</span>`],
  ['Joined', escapeHtml(formatDate(site.created))],
]);

function siteRecord(site) {
  const { settings, status } = site;
  if (!site.approved) {
    return `<div class="site-record">${banner('warn', 'This agent waits for your approval. It gets no files and no passwords before that.')}
      ${siteFacts(site)}
      <p>Approve it only if you or a colleague just installed it there.</p>
      <button type="button" class="btn btn-primary" data-need="admin" data-action="site-approve" data-id="${escapeHtml(site.id)}">Approve</button></div>`;
  }
  const cache = [...status.cache].sort((a, b) => b.bytes - a.bytes);
  const hour = (id, value) => `<input type="number" id="${id}" min="0" max="24" value="${value}">`;
  return `<div class="site-record">${status.problems.map((text) => banner('warn', text)).join('')}
    ${status.preloadMissingBytes ? banner('info', `${formatBytes(status.preloadMissingBytes)} of the preload and the pinned content are still to be downloaded.`) : ''}
    <form id="site-form" data-edit="admin"><div class="form-grid">
      <div class="field"><label for="site-limit">Bandwidth limit (KB/s, 0 for none)</label><input type="number" id="site-limit" min="0" value="${settings.limitKbps}"></div>
      <div class="field"><label for="site-from">Limit from hour</label>${hour('site-from', settings.limitFrom)}</div>
      <div class="field"><label for="site-to">Limit until hour</label>${hour('site-to', settings.limitTo)}<span class="hint">Equal hours: always</span></div>
      <div class="field"><label for="site-ca">Secure Boot CA of the boot manager</label><select id="site-ca">${[['', 'As on this server'], ['2011', 'Windows Production PCA 2011'], ['2023', 'Windows UEFI CA 2023']].map(([value, label]) => `<option value="${value}" ${value === settings.secureBootCa ? 'selected' : ''}>${label}</option>`).join('')}</select><span class="hint">Single PCs can have another one, see Boot images</span></div>
      </div>
      <label class="check"><input type="checkbox" id="site-keep" ${settings.keepAdminPassword ? 'checked' : ''}><span>Keep the default administrator password at the site<small>Encrypted, for deployments while this server cannot be reached</small></span></label>
      ${siteUpdateField(site)}
      <div class="field"><label for="site-preload">Preload: fetch now, before a PC asks for it</label><textarea id="site-preload" class="code" rows="3" placeholder="Operating Systems\\Windows 11">${escapeHtml(settings.preload.join('\n'))}</textarea></div>
      <div class="field"><label for="site-pins">Pinned: always present and never removed</label><textarea id="site-pins" class="code" rows="3" placeholder="DriverPacks\\Lenovo\\21AB">${escapeHtml(settings.pins.join('\n'))}</textarea><span class="hint">One folder or file of the share per line.</span></div>
      <button type="submit" class="btn btn-primary" data-need="admin">Save</button>
    </form>
    <table class="g mt"><thead><tr><th>Cached content</th><th class="num">Size</th><th>Last new deployment</th><th>Kept until</th></tr></thead>
      <tbody>${cache.map((item) => `<tr><td>${escapeHtml(item.name)}</td><td class="num">${formatBytes(item.bytes)}</td><td>${item.lastDeployment ? escapeHtml(formatDate(item.lastDeployment)) : '<span class="muted">None yet</span>'}</td><td>${cacheUntil(item)}</td></tr>`).join('') || '<tr class="none"><td colspan="4">Nothing yet. Content arrives with the first deployment.</td></tr>'}</tbody></table></div>`;
}

async function approveSite(site) {
  try {
    await api(`/api/sites/${enc(site.id)}/approve`, { method: 'POST' });
    toast(`Approved. ${site.name} starts to load rules, scripts and boot files.`);
  } catch (error) {
    toast(error.message, 'error');
  }
}

const siteFormText = (form) => $$('input, select, textarea', form).map((field) => (field.type === 'checkbox' ? field.checked : field.value)).join('\u0000');
const siteChanged = () => {
  const form = $('#site-form');
  return Boolean(form) && allowed({ need: 'admin' }) && siteFormText(form) !== form.dataset.saved;
};

function wireSite(root, site) {
  if (!site.approved) return;
  const saved = $('#site-form', root);
  saved.dataset.saved = siteFormText(saved);
  lockForms();
  $('#site-form', root).onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        await api(`/api/sites/${enc(site.id)}`, { method: 'PUT', body: {
          limitKbps: Number($('#site-limit').value) || 0,
          limitFrom: Number($('#site-from').value) || 0,
          limitTo: Number($('#site-to').value) || 0,
          keepAdminPassword: $('#site-keep').checked,
          update: $('#site-update').value,
          secureBootCa: $('#site-ca').value,
          preload: siteLines('#site-preload'),
          pins: siteLines('#site-pins'),
        } });
        saved.dataset.saved = siteFormText(saved);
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
  openModal('Install new rdt-anywhere agent', `<form id="site-new">
    <p>rdt-anywhere runs on a mini PC or Raspberry Pi with Debian or Ubuntu. It boots and deploys the PCs of another site.</p>
    <div class="field"><label for="site-name">Name of the site</label><input type="text" id="site-name" maxlength="40" required placeholder="Branch office"></div>
    <fieldset><legend>IP addresses for the PCs there</legend>
      <label class="check"><input type="radio" name="dhcp" value="proxy" checked><span>The site has a DHCP server, such as its router<small>The agent only tells the PCs where to boot from</small></span></label>
      <label class="check"><input type="radio" name="dhcp" value="on"><span>The agent assigns them<small>Unless it finds another DHCP server. The agent needs a fixed address itself.</small></span></label>
    </fieldset>
    <div class="form-grid" id="site-range-row" hidden><div class="field"><label for="site-range">Address range</label><input type="text" id="site-range" class="mono" placeholder="10.20.0.100-10.20.0.199"></div></div>
    <div class="field"><label for="site-nic">Network card (optional)</label><input type="text" id="site-nic" class="mono" maxlength="15" placeholder="The one with the internet connection"></div>
    <label class="check"><input type="checkbox" id="site-new-keep"><span>Keep the default administrator password at the site<small>Encrypted. Without it, the technician enters a password while this server cannot be reached.</small></span></label>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Show the steps</button></div></form>`);
  const form = $('#site-new');
  const mode = () => form.elements.dhcp.value;
  form.onchange = () => {
    $('#site-range-row').hidden = mode() !== 'on';
    $('#site-range').required = mode() === 'on';
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    const name = $('#site-name').value.trim();
    withBusy($('[type="submit"]', form), async () => {
      try {
        const answer = await api('/api/sites', { method: 'POST', body: {
          name,
          settings: { keepAdminPassword: $('#site-new-keep').checked },
          install: { dhcp: mode(), range: mode() === 'on' ? $('#site-range').value.trim() : '', interface: $('#site-nic').value.trim() },
        } });
        siteSteps(name, answer);
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

function siteSteps(name, answer) {
  const source = answer.programs.length === 2 ? 'from this server' : `from ${answer.programs.length ? `this server (${answer.programs[0]}) or ` : ''}${answer.image}, which needs internet access there`;
  openModal(`Install rdt-anywhere for ${name}`, `<ol class="install-steps">
      <li>Install <b>Debian 13</b> or <b>Ubuntu Server 24.04</b> on the device, with an SSD and a network cable. On Debian, also install <span class="mono">sudo</span> and <span class="mono">curl</span>. ${siteData.bootConfigured ? '' : 'Set RDT_SITES_BOOT on this server too, or PCs cannot start there.'}</li>
      <li>Make sure the device reaches <span class="mono">${escapeHtml(siteData.address)}</span>, for example through the VPN.</li>
      <li>Sign in on the device and run this command within 15 minutes. It works once.
        <pre class="code" id="site-command">${escapeHtml(answer.install)}</pre>
        <button class="btn btn-primary" type="button" id="site-copy">Copy command</button></li>
      <li>Approve the agent here once it shows up. It gets nothing before that.</li>
      <li id="site-wait">${badge('Waiting for the agent', 'info')}</li>
    </ol>
    <details><summary>What the command does</summary>
      <p>It installs Samba, Kea and wimtools, gets the rdt program ${escapeHtml(source)}, joins this server with a key of its own and starts the agent as a service. curl accepts only this server's certificate.</p>
      <p>With rdt already in place, these two commands do the same:</p>
      <pre class="code">${escapeHtml(`${answer.command}\nsudo rdt service install agent`)}</pre></details>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button></div>`, true);
  $('#site-copy').onclick = () => {
    // Without https there is no clipboard, and another dialog would replace these steps.
    if (navigator.clipboard) return copyText(answer.install, 'Command copied');
    getSelection().selectAllChildren($('#site-command'));
    toast('Press Ctrl+C to copy the selected command.', 'info');
  };
  const wait = $('#site-wait');
  const look = async () => {
    if (!wait.isConnected) return;
    const found = (await api('/api/sites').catch(() => ({ sites: [] }))).sites.find((site) => site.name === name);
    if (!wait.isConnected) return;
    if (found && !found.approved) {
      wait.innerHTML = `<p>${badge('Waiting for approval', 'warn')} It joined from <span class="mono">${escapeHtml(found.joinedFrom)}</span>.</p>
        <button type="button" class="btn btn-primary" id="site-approve">Approve</button>`;
      $('#site-approve').onclick = async () => {
        await approveSite(found);
        look();
      };
      return;
    }
    if (found?.online && found.status.version) {
      wait.innerHTML = `${badge('Online', 'ok')} <span class="mono">${escapeHtml(found.status.address)}</span> Rules, scripts and boot files arrive now.`;
      return;
    }
    if (found) wait.innerHTML = badge('Approved, the agent starts', 'info');
    else if (Date.now() / 1000 > answer.expires) {
      wait.innerHTML = badge('The code has expired. Start again for a new one.', 'warn');
      return;
    }
    setTimeout(look, 3000);
  };
  setTimeout(look, 3000);
}
function siteIndexText({ index, address }) {
  if (index.error) return `The share could not be read: ${index.error}`;
  if (!index.generation) return 'Reading the share for the first time. Agents wait until this is done, which can take hours on a large share.';
  return `${address} · ${formatBytes(index.alwaysBytes)} always at every site, ${formatBytes(index.demandBytes)} on request`;
}

async function viewSites([id]) {
  siteData = await api('/api/sites');
  if (!siteData.enabled) {
    setPage('Sites', 'rdt-anywhere agents at other places');
    return setView(emptyState('rdt-anywhere is off', 'An rdt-anywhere agent is a small Linux box that boots and deploys PCs at another place. Set RDT_SITES_BIND, for example to 0.0.0.0:8443, and restart the server.'));
  }
  setPage('Sites', siteIndexText(siteData), tool('site-new', 'plus', 'Install new rdt-anywhere agent', { main: true, need: 'admin' }));
  const { index } = siteData;
  const notes = [
    !siteData.bootConfigured && 'RDT_SITES_BOOT is not set: agents get no boot files, and PCs cannot start from the network there.',
    index.problems.length && `Agents do not get these files: ${index.problems.join('; ')}`,
    index.unsettled.length && `Still changing, agents keep the version they have: ${index.unsettled.join('; ')}`,
  ].filter(Boolean);
  if (id && id !== 'new') rememberOpen('sites', id);
  setView(`${notes.map((text) => banner('warn', text)).join('')}<div id="site-list" class="fill"></div>`);
  const grid = createGrid($('#site-list'), {
    id: 'sites',
    label: 'Sites',
    rows: siteData.sites,
    key: (s) => s.id,
    cols: siteColumns,
    bar: $('#page-filters'),
    chips: [{ id: 'trouble', label: 'Needs attention', test: (s) => siteState(s)[1] !== 'ok' }],
    record: { title: (s) => s.name, note: (s) => (s.status.version ? `rdt ${s.status.version}` : ''), html: siteRecord, wire: wireSite, dirty: siteChanged },
    menu: (s) => [
      ...(s.approved ? [] : [{ label: 'Approve', need: 'admin', run: () => approveSite(s).then(render) }]),
      { label: 'Copy row', run: () => copyRow(siteColumns, s) },
      '-',
      { label: s.blocked ? 'Unblock agent' : 'Block agent', danger: !s.blocked, need: 'admin', run: () => blockSite(s) },
      { label: 'Remove', danger: true, need: 'admin', run: () => removeSite(s) },
    ],
    empty: {
      title: 'No sites yet',
      text: 'Install an rdt-anywhere agent at another site. It joins this server with a one-time code and then keeps rules, scripts and boot files current by itself.',
      action: '<button type="button" class="btn btn-primary" data-need="admin" data-action="site-new">Install new rdt-anywhere agent</button>',
    },
  });
  if (id === 'new' && routeMoved && isAdmin()) siteForm();
  refreshSites = async () => {
    const next = await api('/api/sites');
    if (!$('#site-list')) return;
    siteData = next;
    grid.update(siteData.sites);
    $('#page-sub').textContent = siteIndexText(siteData);
  };
  // The state of agents and boot images changes without anybody here doing something.
  const list = $('#site-list');
  const again = async () => {
    if (!list.isConnected) return;
    await refreshSites().catch(() => {});
    setTimeout(again, 10000);
  };
  setTimeout(again, 10000);
}
