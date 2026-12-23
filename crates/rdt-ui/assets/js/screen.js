'use strict';

// The screen of a PC during its deployment, with mouse and keyboard when an admin takes control.
// Classic scripts loaded in order by index.html: they share one global scope.

// Only verified reports: the PC proves with them which deployment it is.
const canViewScreen = (d) => d.authenticated && d.status !== 'Success';

// Windows virtual keys by the name the browser gives a key.
const windowsKeys = {
  Backspace: 8, Tab: 9, Enter: 13, Escape: 27, ' ': 32, PageUp: 33, PageDown: 34, End: 35, Home: 36,
  ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Insert: 45, Delete: 46, ContextMenu: 93,
  ...Object.fromEntries(Array.from({ length: 12 }, (_, i) => [`F${i + 1}`, 112 + i])),
};

const isMac = /Mac/.test(navigator.platform);

// A key press for the PC, or null for a key it does not need, such as Shift alone.
function keyInput(event) {
  const altGr = event.getModifierState('AltGraph');
  const held = altGr ? [] : [event.ctrlKey && 'ctrl', event.altKey && 'alt', event.metaKey && 'win'].filter(Boolean);
  const special = windowsKeys[event.key];
  // A Mac types @ and brackets with Alt. As text the space would press no button.
  const typed = event.key.length === 1 && event.key !== ' ' && (!held.length || (isMac && held.join() === 'alt'));
  if (typed) return { t: 'text', s: event.key };
  const letter = /^[a-z0-9]$/i.test(event.key) ? event.key.toUpperCase().charCodeAt(0) : 0;
  const code = special || (held.length ? letter : 0);
  return code ? { t: 'key', k: code, m: event.shiftKey ? [...held, 'shift'] : held } : null;
}

function screenText(d, answer, waited) {
  const silent = answer.age === null ? waited : answer.age;
  if (!answer.online) return `The agent at ${d.site} is not connected.`;
  if (answer.note === 'locked') return 'The PC shows the sign-in or lock screen, which cannot be sent.';
  if (silent > 15) return 'No picture from the PC. It restarts, Windows Setup runs, or its progress screen is closed.';
  return answer.number ? `Live from ${d.site || 'the main share'}` : 'Asking the PC. This takes a few seconds.';
}

// The PC sends its screen only while this dialog asks for it. Access ends with the deployment.
function viewScreen(d) {
  const name = d.computerName || d.id;
  const path = `/api/monitoring/${enc(d.id)}`;
  openModal(`Screen of ${name}`, `<div class="screen-bar">
      <span id="screen-state" class="muted" role="status">Asking the PC. This takes a few seconds.</span><span class="grow"></span>
      <span id="screen-keys" hidden>
        <button type="button" class="btn" data-key="aside" aria-pressed="false">Show desktop</button>
        <button type="button" class="btn" data-key="alt-tab">Alt+Tab</button>
        <button type="button" class="btn" data-key="win">Windows key</button>
        <input type="text" id="screen-text" aria-label="Text for the PC" placeholder="Text for the PC, then Enter" autocomplete="off" spellcheck="false">
      </span>
      <button type="button" class="btn btn-primary" id="screen-control" disabled>Take control</button></div>
    <div id="screen-area" class="screen" tabindex="0" role="application" aria-label="Screen of ${escapeHtml(name)}" aria-describedby="screen-hint"><img id="screen-picture" alt="" draggable="false" hidden></div>
    <p class="hint" id="screen-hint">With control, every key goes to the PC. Ctrl+Alt+End gives the keyboard back. The PC shows a note while you look. When the deployment is finished, the access ends and nothing of it stays on the PC.</p>`, true);
  $('#modal .modal-card').classList.add('huge');
  const picture = $('#screen-picture');
  const area = $('#screen-area');
  const text = $('#screen-state');
  const button = $('#screen-control');
  const keys = $('#screen-keys');
  const started = Date.now();
  let have = 0;
  let controls = false;
  let aside = false;
  let queue = [];

  const showControl = (on) => {
    controls = on;
    button.textContent = on ? 'Stop control' : 'Take control';
    keys.hidden = !on;
    area.classList.toggle('live', on);
    if (on) area.focus();
  };
  const send = (...inputs) => {
    if (!controls) return;
    // Only the last of several movements counts.
    if (inputs[0].t === 'move' && queue.at(-1)?.t === 'move') queue.pop();
    queue.push(...inputs);
  };
  const flush = async () => {
    if (!picture.isConnected) return;
    const inputs = queue.splice(0, 60);
    if (inputs.length) {
      try {
        // Not through api(): that would reload the counts of the whole console after each click.
        await request(`${path}/input`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(inputs) });
      } catch (error) {
        if (picture.isConnected) text.textContent = error.message;
      }
    }
    setTimeout(flush, 120);
  };
  const look = async () => {
    if (!picture.isConnected) return;
    try {
      const answer = await api(`${path}/screen?have=${have}`, { signal: AbortSignal.timeout(15000) });
      if (!picture.isConnected) return;
      // The server forgot the view while nobody asked, and counts from the start again.
      if (answer.number < have) have = 0;
      if (controls && !answer.controlled) {
        queue = [];
        resetAside();
        showControl(false);
        toast(`Control of ${name} ended: the PC did not answer, or another administrator took it.`, 'info');
      }
      if (answer.picture) {
        picture.src = answer.picture;
        picture.hidden = false;
        have = answer.number;
      }
      button.disabled = !answer.controllable;
      button.title = answer.controllable || !answer.number ? '' : 'The rules allow looking only (ScreenView)';
      text.textContent = screenText(d, answer, (Date.now() - started) / 1000);
    } catch (error) {
      if (!picture.isConnected) return;
      text.textContent = error.message;
      if (error.status === 410) {
        showControl(false);
        button.disabled = true;
        return;
      }
    }
    setTimeout(look, controls ? 250 : 1000);
  };

  button.onclick = () => withBusy(button, async () => {
    try {
      await api(`${path}/control`, { method: 'POST', body: { on: !controls } });
      queue = [];
      showControl(!controls);
    } catch (error) {
      toast(error.message, 'error');
    }
  });
  const resetAside = () => {
    aside = false;
    const toggle = $('[data-key="aside"]', keys);
    toggle.setAttribute('aria-pressed', 'false');
    toggle.textContent = 'Show desktop';
  };
  keys.onclick = (event) => {
    const key = event.target.dataset.key;
    if (!key) return;
    if (key === 'aside') {
      aside = !aside;
      event.target.setAttribute('aria-pressed', String(aside));
      event.target.textContent = aside ? 'Show progress' : 'Show desktop';
      send({ t: 'desktop', on: aside });
    }
    if (key === 'alt-tab') send({ t: 'key', k: 9, m: ['alt'] });
    if (key === 'win') send({ t: 'key', k: 91, m: [] });
    area.focus();
  };
  // For characters this keyboard makes in two steps, such as ^ and `, and for pasted text.
  $('#screen-text').onkeydown = (event) => {
    if (event.key !== 'Enter' || event.isComposing) return;
    event.preventDefault();
    const words = [...event.target.value];
    for (let at = 0; at < words.length; at += 200) send({ t: 'text', s: words.slice(at, at + 200).join('') });
    event.target.value = '';
    area.focus();
  };

  const place = (event) => {
    const box = picture.getBoundingClientRect();
    const part = (value, from, size) => Math.min(1, Math.max(0, (value - from) / size));
    return { x: part(event.clientX, box.left, box.width), y: part(event.clientY, box.top, box.height) };
  };
  const mouse = (type) => (event) => {
    if (!controls || picture.hidden) return;
    event.preventDefault();
    if (type === 'down') {
      area.focus();
      area.setPointerCapture(event.pointerId);
    }
    // The browser counts left, middle, right.
    send(type === 'move' ? { t: 'move', ...place(event) } : { t: type, b: Math.min(event.button, 2), ...place(event) });
  };
  area.onpointermove = mouse('move');
  area.onpointerdown = mouse('down');
  area.onpointerup = mouse('up');
  area.oncontextmenu = (event) => controls && event.preventDefault();
  area.addEventListener('wheel', (event) => {
    if (!controls) return;
    event.preventDefault();
    send({ t: 'wheel', d: Math.max(-1200, Math.min(1200, Math.round(-event.deltaY))) });
  }, { passive: false });
  area.addEventListener('keydown', (event) => {
    if (!controls) return;
    if (event.ctrlKey && event.altKey && event.key === 'End') {
      event.preventDefault();
      event.stopPropagation();
      button.focus();
      return;
    }
    const input = keyInput(event);
    // Keys belong to the PC now, also those that close dialogs or open the search here.
    event.preventDefault();
    event.stopPropagation();
    if (input) send(input);
  });
  area.focus();
  look();
  flush();
}
