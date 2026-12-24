'use strict';

// Fields with the look of the console: the list of a dropdown, switches, and the rows of a property sheet.
// Classic scripts loaded in order by index.html: they share one global scope.

// ----- dropdowns -------------------------------------------------------------------
// The browser draws the open list of a <select> in its own way. With a mouse or a keyboard the console shows it as
// one of its menus instead; the <select> stays what the form reads. A phone keeps its own picker.

const ownList = (element) => element?.matches?.('select:not([multiple]):not(:disabled)') && matchMedia('(pointer: fine)').matches;

function openList(select) {
  select.focus({ preventScroll: true });
  const options = [...select.options].filter((option) => !option.hidden);
  openMenu(select, options.map((option) => ({
    label: option.text || '–',
    checked: option.selected,
    run: () => {
      if (option.disabled || option.selected) return;
      option.selected = true;
      for (const name of ['input', 'change']) select.dispatchEvent(new Event(name, { bubbles: true }));
    },
  })));
  const pop = openPops[0];
  pop.classList.add('list');
  pop.setAttribute('translate', 'no'); // The options are translated already, or are names.
  pop.style.minWidth = `${select.getBoundingClientRect().width}px`;
  const rows = $$('.item', pop);
  rows[options.findIndex((option) => option.selected)]?.focus();
  let typed = '';
  let last = 0;
  pop.addEventListener('keydown', (event) => {
    if (event.key.length !== 1 || event.key === ' ' && !typed || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    typed = Date.now() - last > 700 ? event.key : typed + event.key;
    last = Date.now();
    const at = rows.indexOf(document.activeElement);
    const start = typed.length > 1 ? at : at + 1;
    const order = [...rows.slice(start), ...rows.slice(0, start)];
    order.find((row) => row.textContent.trim().toLowerCase().startsWith(typed.toLowerCase()))?.focus();
  });
}

document.addEventListener('mousedown', (event) => {
  if (event.button || !ownList(event.target)) return;
  event.preventDefault();
  if (menuAnchor === event.target) closeMenus(true);
  else openList(event.target);
});

document.addEventListener('keydown', (event) => {
  if (!ownList(event.target)) return;
  const arrow = ['ArrowDown', 'ArrowUp'].includes(event.key);
  if (event.key !== ' ' && event.key !== 'F4' && !(arrow && event.altKey)) return;
  event.preventDefault();
  openList(event.target);
});

// The list would stay where it is while its field moves away.
document.addEventListener('scroll', (event) => {
  if (menuAnchor?.localName === 'select' && !openPops.some((pop) => pop.contains(event.target))) closeMenus();
}, true);

// ----- switches ----------------------------------------------------------------------
// A few short choices side by side. They are radio buttons, so forms, keyboard and screen readers know them.

const switchField = (name, label, choices, value, attributes = '') => `<span class="switch" role="radiogroup" aria-label="${escapeHtml(label)}">${choices.map(([key, text]) => `<label class="btn"><input type="radio" name="${escapeHtml(name)}" value="${escapeHtml(key)}" ${attributes} ${key === value ? 'checked' : ''}><span>${escapeHtml(text)}</span></label>`).join('')}</span>`;

const onOff = (name, label, on, attributes = '') => switchField(name, label, [['1', 'On'], ['', 'Off']], on ? '1' : '', attributes);

// ----- property sheets ---------------------------------------------------------------
// Names on the left, values on the right, a hint behind them. In a narrow pane they stand below each other.

const sheetHead = (title, right = '') => `<h3>${escapeHtml(title)}<span class="grow"></span>${right}</h3>`;

// `id`: the field the name belongs to. Switches and lists name themselves, and leave more room for the hint.
const sheetRow = (label, control, { hint = '', id = '' } = {}) => `<div class="row ${hint ? (control.startsWith('<span class="switch"') ? 'short' : '') : 'wide'}">${id ? `<label for="${id}">${escapeHtml(label)}</label>` : `<span>${escapeHtml(label)}</span>`}
  <div class="val">${control}</div>${hint ? `<span class="hint">${escapeHtml(hint)}</span>` : ''}</div>`;

const unitField = (unit, input) => `<span class="unit">${input}<i>${escapeHtml(unit)}</i></span>`;
