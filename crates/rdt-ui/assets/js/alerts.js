'use strict';

// Beside the settings: who hears of what, and the AI summary.
// Classic scripts loaded in order by index.html: they share one global scope.

let alertData = null;
let aiData = null;

const alertEvents = [
  ['failed', 'A deployment failed'],
  ['silent', 'A PC stopped reporting'],
  ['success', 'A deployment succeeded'],
  ['started', 'A deployment started'],
  ['batch', 'A batch is finished', 'Nothing ran for 10 minutes after two or more deployments'],
  ['offline', 'A site agent is offline', 'After 10 minutes, and again when it answers'],
];

const alertsPane = () => pane('Alerts', '<button type="button" class="btn" data-need="server:write" data-action="alert-mail">Mail server</button><button type="button" class="btn" data-need="server:write" data-action="alert-new">Add target</button>', '<div id="alerts-pane"><p class="pad muted">Loading</p></div>')
  + pane('AI summary of failed runs', '<button type="button" class="btn" data-need="server:write" data-action="ai-settings">Set up</button>', '<div id="ai-pane"></div>');

// The panes fill themselves: a server without them must not keep the settings from opening.
async function loadAlerts() {
  try {
    [alertData, aiData] = await Promise.all([api('/api/server/alerts'), api('/api/server/ai')]);
    drawAlerts();
  } catch (error) {
    if (error.name !== 'AbortError' && $('#alerts-pane')) $('#alerts-pane').innerHTML = banner('error', error.message);
  }
}

function targetState(target) {
  if (!target.enabled) return '<span class="muted">Off</span>';
  if (target.report.error) return `<span title="${escapeHtml(target.report.error)}">${target.report.partly ? badge('Not to everybody', 'warn') : badge('Not delivered', 'error')}</span>`;
  return badge('On', 'ok');
}

function targetNote(target) {
  const events = alertEvents.filter(([kind]) => target.events.includes(kind)).map(([kind]) => kind).join(', ');
  const { waiting, lastSent } = target.report;
  return joined([events, target.quietFrom && `quiet ${target.quietFrom} to ${target.quietTo}`, waiting && `${waiting} waiting`, lastSent && `last sent ${formatDate(lastSent)}`]);
}

function drawAlerts() {
  const host = $('#alerts-pane');
  if (!host) return;
  host.innerHTML = `${alertData.available ? '' : banner('warn', 'Only a running server keeps these settings.')}<table class="g"><tbody>${alertData.targets.map((target) => `<tr data-id="${escapeHtml(target.id)}">
      <td class="wide"><button type="button" class="open" data-alert="edit"><strong>${escapeHtml(target.name)}</strong></button> <span class="mono muted">${escapeHtml(target.kind === 'email' ? target.to.join(', ') : target.host)}</span><br><span class="muted truncate" title="${escapeHtml(targetNote(target))}">${escapeHtml(targetNote(target))}</span></td>
      <td>${targetState(target)}</td><td class="right"><button type="button" class="btn" data-need="server:write" data-alert="test">Send test</button></td></tr>`).join('') || '<tr class="none"><td>No targets yet. Add an e-mail address or a webhook.</td></tr>'}</tbody></table>`;
  host.onclick = (event) => {
    const button = event.target.closest('[data-alert]');
    const target = button && alertData.targets.find((entry) => entry.id === button.closest('tr').dataset.id);
    if (!target) return;
    if (button.dataset.alert === 'edit') alertForm(target);
    else testAlert(target, button);
  };
  $('#ai-pane').innerHTML = `<p class="pad">${aiData.enabled ? `${badge('On', 'ok')} <span class="mono">${escapeHtml(aiData.model)}</span> at <span class="mono">${escapeHtml(aiData.url)}</span>` : 'Off. An admin can turn on a button that drafts the cause of a failed run.'}
    <span class="muted">Nothing is sent by itself: you see the request first.</span></p>`;
}

const testAlert = (target, button) => withBusy(button, async () => {
  try {
    await api(`/api/server/alerts/${enc(target.id)}/test`, { method: 'POST' });
    toast(`Test message sent to ${target.name}`);
  } catch (error) {
    toast(error.message, 'error');
  }
  await loadAlerts();
});

// Secrets go out empty when nobody typed a new one: the server keeps what it has.
async function saveAlerts(change) {
  const next = { revision: alertData.revision, mail: { ...alertData.mail }, targets: alertData.targets.map((target) => ({ ...target })) };
  change(next);
  alertData = await api('/api/server/alerts', { method: 'PUT', body: next });
  drawAlerts();
}

// Submit a form of this page: closes the dialog when the server took it.
function onSave(form, save, message) {
  form.onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', form), async () => {
      try {
        await save();
        if (form.isConnected) closeModal();
        toast(message);
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

async function alertForm(target = null) {
  if (!alertData) return;
  const [sequences, sites] = await Promise.all([optional('/api/task-sequences', []), optional('/api/sites', { sites: [] })]);
  const t = target || { name: '', enabled: true, kind: 'email', events: ['failed', 'silent'], sites: [], sequences: [], quietFrom: '', quietTo: '', maxPerHour: 12, to: [], host: '' };
  // A filter can name a site or sequence that is gone: it must not vanish by opening the form.
  const choices = (known, chosen) => {
    const all = [...known, ...chosen.filter((id) => !known.some(([value]) => value === id)).map((id) => [id, `${id} (gone)`])];
    return all.map(([value, label]) => `<option value="${escapeHtml(value)}" ${chosen.includes(value) ? 'selected' : ''}>${escapeHtml(label)}</option>`).join('');
  };
  const siteList = [['', 'Main share'], ...sites.sites.map((site) => [site.name, site.name])];
  openModal(target ? `Alerts to ${t.name}` : 'Add alert target', `<form id="alert-form">
    <div class="form-grid">
      <div class="field"><label for="alert-name">Name</label><input type="text" id="alert-name" maxlength="60" required value="${escapeHtml(t.name)}" placeholder="Night shift"></div>
      <div class="field"><label for="alert-kind">Send by</label><select id="alert-kind"><option value="email">E-mail</option><option value="webhook" ${t.kind === 'webhook' ? 'selected' : ''}>Webhook (Slack, Teams, Mattermost)</option></select></div>
      <div class="field span-2" data-kind="email"><label for="alert-to">Recipients</label><textarea id="alert-to" class="code" rows="2" placeholder="ops@example.com">${escapeHtml(t.to.join('\n'))}</textarea><span class="hint">One address per line. ${alertData.mail.host ? `Sent by ${escapeHtml(alertData.mail.host)}.` : 'Set up the mail server first.'}</span></div>
      <div class="field span-2" data-kind="webhook"><label for="alert-url">Address</label><input type="password" id="alert-url" class="mono" autocomplete="off" placeholder="${t.host ? `set: ${escapeHtml(t.host)}` : 'https://'}"><span class="hint">It holds a secret, so it is not shown again.</span></div></div>
    <fieldset><legend>Events</legend>${alertEvents.map(([kind, label, note]) => `<label class="check"><input type="checkbox" name="event" value="${kind}" ${t.events.includes(kind) ? 'checked' : ''}><span>${label}${note ? `<small>${note}</small>` : ''}</span></label>`).join('')}</fieldset>
    <div class="form-grid">
      <div class="field"><label for="alert-sites">Sites</label><select id="alert-sites" multiple size="4">${choices(siteList, t.sites)}</select><span class="hint">None selected: all of them.</span></div>
      <div class="field"><label for="alert-sequences">Task sequences</label><select id="alert-sequences" multiple size="4">${choices(sequences.map((ts) => [ts.id, ts.name || ts.id]), t.sequences)}</select><span class="hint">None selected: all of them.</span></div>
      <div class="field"><label for="alert-from">Quiet from</label><input type="time" id="alert-from" value="${escapeHtml(t.quietFrom)}"></div>
      <div class="field"><label for="alert-until">Quiet until</label><input type="time" id="alert-until" value="${escapeHtml(t.quietTo)}"></div>
      <p class="hint span-2">What happens in quiet hours comes afterwards in one summary. On the server it is ${escapeHtml(alertData.serverTime)} now.</p>
      <div class="field"><label for="alert-limit">Messages an hour, at most</label><input type="number" id="alert-limit" min="1" max="60" required value="${Number(t.maxPerHour) || 12}"><span class="hint">More events than that come in a summary.</span></div>
      <label class="check"><input type="checkbox" id="alert-on" ${t.enabled ? 'checked' : ''}><span>Turned on</span></label></div>
    <div class="modal-foot">${target ? '<button class="btn" type="button" id="alert-remove">Remove</button><span class="grow"></span>' : ''}<button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" data-need="server:write">Save</button></div></form>`, true);
  const form = $('#alert-form');
  const kind = $('#alert-kind');
  const show = () => $$('[data-kind]', form).forEach((field) => { field.hidden = field.dataset.kind !== kind.value; });
  kind.onchange = show;
  show();
  const picked = (id) => Array.from($(id).selectedOptions, (option) => option.value);
  onSave(form, () => saveAlerts((next) => {
    const saved = {
      ...t,
      name: $('#alert-name').value.trim(),
      enabled: $('#alert-on').checked,
      kind: kind.value,
      events: $$('[name="event"]:checked', form).map((box) => box.value),
      sites: picked('#alert-sites'),
      sequences: picked('#alert-sequences'),
      quietFrom: $('#alert-from').value,
      quietTo: $('#alert-until').value,
      maxPerHour: Number($('#alert-limit').value) || 0,
      url: $('#alert-url').value.trim(),
      to: $('#alert-to').value.split(/[\s,;]+/).filter(Boolean),
    };
    if (target) next.targets[next.targets.findIndex((entry) => entry.id === target.id)] = saved;
    else next.targets.push(saved);
  }), 'Alert target saved');
  if (target) {
    $('#alert-remove').onclick = () => confirmRemove({
      title: 'Remove alert target',
      body: `<p><b>${escapeHtml(t.name)}</b> gets no more messages. What still waits for it is dropped.</p>`,
      run: async () => {
        await saveAlerts((next) => { next.targets = next.targets.filter((entry) => entry.id !== target.id); });
        toast(`${t.name} removed`);
      },
    });
  }
}

function mailForm() {
  if (!alertData) return;
  const { mail } = alertData;
  openModal('Mail server for alerts', `<form id="mail-form"><div class="form-grid">
      <div class="field"><label for="mail-host">Server</label><input type="text" id="mail-host" class="mono" required value="${escapeHtml(mail.host)}" placeholder="smtp.example.com"></div>
      <div class="field"><label for="mail-port">Port</label><input type="number" id="mail-port" min="1" max="65535" required value="${mail.port || 587}"></div>
      <div class="field"><label for="mail-security">Encryption</label><select id="mail-security"><option value="starttls">STARTTLS (usually port 587)</option><option value="tls" ${mail.security === 'tls' ? 'selected' : ''}>TLS from the start (usually port 465)</option></select></div>
      <div class="field"><label for="mail-from">Sender</label><input type="email" id="mail-from" required value="${escapeHtml(mail.from)}" placeholder="rdt@example.com"></div>
      <div class="field"><label for="mail-user">User</label><input type="text" id="mail-user" class="mono" autocomplete="off" value="${escapeHtml(mail.user)}"><span class="hint">Empty when the server asks for no sign-in.</span></div>
      <div class="field"><label for="mail-password">Password</label><input type="password" id="mail-password" autocomplete="new-password" placeholder="${mail.passwordSet ? 'set, not shown' : 'not set'}"></div>
      <div class="field span-2"><label for="mail-fingerprint">SHA-256 of its certificate (optional)</label><input type="text" id="mail-fingerprint" class="mono" spellcheck="false" value="${escapeHtml(mail.fingerprint)}"><span class="hint">Only for a server whose certificate no public authority signed. A failed test names the fingerprint.</span></div></div>
    <p class="hint">Without encryption nothing is sent.</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" data-need="server:write">Save</button></div></form>`);
  onSave($('#mail-form'), () => saveAlerts((next) => {
    next.mail = {
      host: $('#mail-host').value.trim(),
      port: Number($('#mail-port').value) || 0,
      security: $('#mail-security').value,
      from: $('#mail-from').value.trim(),
      user: $('#mail-user').value.trim(),
      password: $('#mail-password').value,
      fingerprint: $('#mail-fingerprint').value.trim(),
    };
  }), 'Mail server saved. Send a test to a target to try it.');
}

function aiForm() {
  if (!aiData) return;
  openModal('AI summary of failed runs', `<form id="ai-form">
    <p>Adds a button to failed runs. It sends an excerpt of the log to a language model and shows a draft of the cause. Passwords are taken out, and an admin sees and confirms each request.</p>
    <label class="check"><input type="checkbox" id="ai-on" ${aiData.enabled ? 'checked' : ''}><span>Turned on<small>Turning it off deletes the key</small></span></label>
    <div class="form-grid">
      <div class="field"><label for="ai-model">Model</label><input type="text" id="ai-model" class="mono" autocomplete="off" spellcheck="false" value="${escapeHtml(aiData.model || 'claude-opus-5-6')}"></div>
      <div class="field"><label for="ai-key">API key</label><input type="password" id="ai-key" autocomplete="off" placeholder="${aiData.keySet ? 'set, not shown' : 'not set'}"></div>
      <div class="field span-2"><label for="ai-url">Address</label><input type="text" id="ai-url" class="mono" spellcheck="false" value="${escapeHtml(aiData.url)}"><span class="hint">The Anthropic API, or a server that takes the same requests at /v1/messages. The provider bills each request.</span></div></div>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit" data-need="server:write">Save</button></div></form>`);
  onSave($('#ai-form'), async () => {
    aiData = await api('/api/server/ai', { method: 'PUT', body: {
      enabled: $('#ai-on').checked, model: $('#ai-model').value.trim(), key: $('#ai-key').value.trim(), url: $('#ai-url').value.trim() } });
    drawAlerts();
  }, 'AI summary saved');
}
