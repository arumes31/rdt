'use strict';

// The data grid of the catalog pages: sorting, filters under the heads, chips, selection, row menu
// and a record pane with a splitter.
// Classic scripts loaded in order by index.html: they share one global scope.

// Sorting, filters and the open row survive a save and a change of page.
const gridMemory = new Map();
let selectionGrid = null;
let exportGrid = null; // What "Export grid" does on the open page.

const compareValues = (a, b) => (typeof a === 'number' && typeof b === 'number' ? a - b
  : String(a ?? '').localeCompare(String(b ?? ''), undefined, { numeric: true }));

// options: id, label, rows, key(row), cols, sort, dir, chips, filters, select, bulk(rows), menu(row),
//   open(row) or record { title, html, wire, live, dirty }, empty { title, text, action }, bar (element for chips)
// col: key, label, value(row), html(row), width, num, filter (default true), time (the value is a Unix time)
// chip: id, label, test(row), group (of chips that exclude each other: one of them is enough)
function createGrid(host, options) {
  const { id, cols, key } = options;
  const memory = gridMemory.get(id) || { sort: options.sort || cols[0].key, dir: options.dir || 1, filters: {}, chips: new Set(), open: null, split: 236, top: 0 };
  memory.sort ||= options.sort || cols[0].key;
  gridMemory.set(id, memory);
  const selected = new Set();
  let rows = options.rows;
  let last = null;
  let drawn = null;
  let recordKey = null;
  const chips = options.chips || [];
  const bar = options.bar;

  const colOf = (name) => cols.find((col) => col.key === name);
  const timeCell = (value) => value && `<span class="mono">${escapeHtml(formatDate(value))}</span>`;
  const cell = (col, row) => (col.html ? col.html(row) : col.time ? timeCell(col.value(row)) : escapeHtml(col.value(row) ?? '')) || '<span class="muted">—</span>';
  const visible = () => {
    const wanted = Object.entries(memory.filters).filter(([name, text]) => text && colOf(name));
    const active = chips.filter((chip) => memory.chips.has(chip.id));
    const fits = (chip, row) => (chip.group ? active.some((other) => other.group === chip.group && other.test(row)) : chip.test(row));
    const sort = colOf(memory.sort) || cols[0];
    return rows
      .filter((row) => active.every((chip) => fits(chip, row)) &&
        wanted.every(([name, text]) => {
          // The cell may show the value in another language: both are found.
          const value = String(colOf(name).value(row) ?? '');
          return value.toLowerCase().includes(text.toLowerCase()) || t(value).toLowerCase().includes(text.toLowerCase());
        }))
      .sort((a, b) => memory.dir * compareValues(sort.value(a), sort.value(b)) || compareValues(key(a), key(b)));
  };
  const picked = () => rows.filter((row) => selected.has(key(row)));
  const opens = options.record || options.open;

  host.innerHTML = `<div class="grid" data-grid="${id}">
    <div class="grid-scroll"><table class="g" aria-label="${escapeHtml(options.label)}">
      <thead><tr>${options.select ? '<th class="tick"><input type="checkbox" data-g="all" aria-label="Select all rows"></th>' : ''}${cols.map((col) => `<th data-col="${col.key}" class="${col.num ? 'num' : ''}" ${col.width ? `style="width:${col.width}px"` : ''}><button type="button" data-g="sort">${escapeHtml(col.label)}<span></span></button></th>`).join('')}${options.menu ? '<th class="more"><span class="sr">Actions</span></th>' : ''}</tr>
      ${options.filters === false ? '' : `<tr class="filters">${options.select ? '<th></th>' : ''}${cols.map((col) => `<th>${col.filter === false ? '' : `<input type="text" data-filter="${col.key}" placeholder="Filter" aria-label="Filter by ${escapeHtml(col.label)}" value="${escapeHtml(memory.filters[col.key] || '')}">`}</th>`).join('')}${options.menu ? '<th></th>' : ''}</tr>`}</thead>
      <tbody></tbody></table></div></div>`;
  const root = host.firstElementChild;
  const body = $('tbody', root);
  const scroll = $('.grid-scroll', root);

  function rowHtml(row) {
    const name = escapeHtml(key(row));
    return `<tr data-key="${name}" class="${selected.has(key(row)) ? 'on' : ''} ${options.record && memory.open === key(row) ? 'cur' : ''}">
      ${options.select ? `<td class="tick"><input type="checkbox" data-g="pick" aria-label="Select ${escapeHtml(cols[0].value(row))}" ${selected.has(key(row)) ? 'checked' : ''}></td>` : ''}
      ${cols.map((col, i) => `<td class="${col.num ? 'num' : ''}">${i || !opens ? cell(col, row) : `<button type="button" class="open" data-g="open">${cell(col, row)}</button>`}</td>`).join('')}
      ${options.menu ? `<td class="more"><button type="button" class="icon-btn" data-g="menu" aria-haspopup="menu" title="Actions for ${escapeHtml(cols[0].value(row))}" aria-label="Actions for ${escapeHtml(cols[0].value(row))}">${icon('more', 14, 2.6)}</button></td>` : ''}</tr>`;
  }

  function draw(keepRows = false) {
    const shown = visible();
    const filtered = memory.chips.size || Object.values(memory.filters).some(Boolean);
    const width = cols.length + (options.select ? 1 : 0) + (options.menu ? 1 : 0);
    const html = shown.map(rowHtml).join('') || `<tr class="none"><td colspan="${width}">${rows.length || filtered || !options.empty
      ? 'No row matches. <button type="button" class="link" data-g="clear">Clear the filters</button>'
      : emptyState(options.empty.title, options.empty.text, options.empty.action)}</td></tr>`;
    // An open row menu gives the focus back to its row: leave that one alone until the next draw.
    if (html !== drawn && !keepRows && !body.contains(menuAnchor)) {
      const focus = body.contains(document.activeElement) && document.activeElement;
      const at = focus && [focus.closest('tr').dataset.key, focus.dataset.g];
      body.innerHTML = html;
      drawn = html;
      if (at?.[0]) $(`tr[data-key="${CSS.escape(at[0])}"] [data-g="${at[1]}"]`, body)?.focus({ preventScroll: true });
    }
    for (const head of $$('th[data-col]', root)) {
      const sorted = head.dataset.col === memory.sort;
      head.setAttribute('aria-sort', sorted ? (memory.dir > 0 ? 'ascending' : 'descending') : 'none');
      $('span', head).innerHTML = sorted ? icon(memory.dir > 0 ? 'up' : 'down', 11) : '';
    }
    const all = $('[data-g="all"]', root);
    if (all) {
      const count = shown.filter((row) => selected.has(key(row))).length;
      all.checked = count > 0 && count === shown.length;
      all.indeterminate = count > 0 && count < shown.length;
    }
    if (bar) drawBar(shown.length);
    drawBulk();
    drawRecord();
  }

  function drawBar(count) {
    const focused = bar.contains(document.activeElement) && document.activeElement.dataset.chip;
    bar.innerHTML = `<span class="muted" role="status">${count} of ${rows.length}</span>${chips.map((chip) => {
      const on = memory.chips.has(chip.id);
      return `<button type="button" class="chip" data-chip="${chip.id}" aria-pressed="${on}">${escapeHtml(chip.label)}${on ? icon('x', 11) : ''}</button>`;
    }).join('')}`;
    if (focused) $(`[data-chip="${focused}"]`, bar)?.focus();
  }

  function drawBulk() {
    if (!options.select) return;
    const chosen = picked();
    const target = $('#bulk-actions');
    target.hidden = !chosen.length;
    $('#page-actions').hidden = chosen.length > 0;
    if (!chosen.length) return target.replaceChildren();
    const focused = target.contains(document.activeElement) && document.activeElement.dataset.action;
    target.innerHTML = `<b role="status">${chosen.length} selected</b>${options.bulk(chosen)}<span class="grow"></span><button type="button" class="btn" data-action="clear-selection">Clear selection</button>`;
    if (focused) $(`[data-action="${focused}"]`, target)?.focus();
  }

  // Typed text must not vanish because a poll or a filter redraws the rows: only another row redraws the record.
  function drawRecord() {
    if (!options.record) return;
    const row = rows.find((item) => key(item) === memory.open);
    const wanted = row ? memory.open : null;
    if (wanted === recordKey) {
      if (row && options.record.live) options.record.live($('.record-body', root), row);
      return;
    }
    recordKey = wanted;
    $('.splitter', root)?.remove();
    $('.record', root)?.remove();
    root.classList.toggle('split', Boolean(row));
    if (!row) return;
    root.style.setProperty('--split', `${memory.split}px`);
    root.insertAdjacentHTML('beforeend', `<div class="splitter" role="separator" tabindex="0" aria-label="Resize the record pane" aria-orientation="horizontal" aria-valuemin="90" aria-valuemax="480" aria-valuenow="${memory.split}"></div>
      <section class="pane record" aria-label="${escapeHtml(options.record.title(row))}"><header><h2>${escapeHtml(options.record.title(row))}</h2><span class="mono muted truncate">${escapeHtml(options.record.note?.(row) ?? '')}</span><span class="grow"></span>${options.record.actions?.(row) ?? ''}
        <button type="button" class="icon-btn" data-g="close" title="Close the record" aria-label="Close the record">${icon('x', 14)}</button></header><div class="record-body">${options.record.html(row)}</div></section>`);
    options.record.wire?.($('.record', root), row);
    wireSplitter($('.splitter', root));
  }

  function wireSplitter(splitter) {
    const set = (height) => {
      memory.split = Math.round(Math.max(90, Math.min(480, root.clientHeight - 120, height)));
      root.style.setProperty('--split', `${memory.split}px`);
      splitter.setAttribute('aria-valuenow', memory.split);
    };
    splitter.onpointerdown = (event) => {
      const from = memory.split + event.clientY;
      splitter.setPointerCapture(event.pointerId);
      splitter.onpointermove = (move) => set(from - move.clientY);
      splitter.onpointerup = splitter.onpointercancel = () => { splitter.onpointermove = null; };
    };
    splitter.onkeydown = (event) => {
      const step = { ArrowUp: 20, ArrowDown: -20 }[event.key];
      if (!step) return;
      event.preventDefault();
      set(memory.split + step);
    };
  }

  function openRow(row) {
    if (!options.record) return options.open?.(row);
    const next = row && key(row) === memory.open ? null : row && key(row);
    if (recordKey && options.record.dirty?.() && !leaveRecord()) return;
    memory.open = next;
    draw();
    if (next) $(`tr[data-key="${CSS.escape(next)}"]`, body)?.scrollIntoView({ block: 'nearest' });
    else if (row) $(`tr[data-key="${CSS.escape(key(row))}"] [data-g="open"]`, body)?.focus({ preventScroll: true });
  }

  const rowAt = (element) => {
    const name = element.closest('tr[data-key]')?.dataset.key;
    return rows.find((row) => key(row) === name);
  };

  root.addEventListener('click', (event) => {
    const control = event.target.closest('[data-g]');
    const row = body.contains(event.target) && rowAt(event.target);
    if (!control) {
      // A click anywhere in the row opens its record, unless it marked text or hit another control.
      if (row && options.record && !event.target.closest('a, button, input, select') && getSelection().isCollapsed) openRow(row);
      return;
    }
    const kind = control.dataset.g;
    if (kind === 'sort') {
      const name = control.closest('th').dataset.col;
      memory.dir = memory.sort === name ? -memory.dir : 1;
      memory.sort = name;
    } else if (kind === 'all') {
      const shown = visible().map(key);
      const on = !shown.every((name) => selected.has(name));
      shown.forEach((name) => (on ? selected.add(name) : selected.delete(name)));
    } else if (kind === 'pick') {
      const order = visible().map(key);
      const name = key(row);
      const from = event.shiftKey && order.includes(last) ? order.indexOf(last) : order.indexOf(name);
      const [low, high] = [from, order.indexOf(name)].sort((a, b) => a - b);
      order.slice(low, high + 1).forEach((item) => (control.checked ? selected.add(item) : selected.delete(item)));
      last = name;
    } else if (kind === 'clear') {
      memory.filters = {};
      memory.chips.clear();
      $$('[data-filter]', root).forEach((input) => { input.value = ''; });
    } else if (kind === 'menu') {
      return openMenu(control, options.menu(row));
    } else if (kind === 'open') {
      return openRow(row);
    } else if (kind === 'close') {
      return openRow(rows.find((item) => key(item) === memory.open));
    }
    draw();
  });
  root.addEventListener('contextmenu', (event) => {
    const row = options.menu && body.contains(event.target) && rowAt(event.target);
    if (!row || event.target.closest('input, a')) return;
    event.preventDefault();
    openMenu($('[data-g="menu"]', event.target.closest('tr')), options.menu(row), { left: event.clientX, right: event.clientX, top: event.clientY, bottom: event.clientY });
  });
  root.addEventListener('input', (event) => {
    if (!event.target.dataset.filter) return;
    memory.filters[event.target.dataset.filter] = event.target.value;
    draw();
  });
  body.addEventListener('keydown', (event) => {
    const step = { ArrowDown: 'nextElementSibling', ArrowUp: 'previousElementSibling' }[event.key];
    const kind = document.activeElement.dataset.g;
    if (!step || !kind) return;
    const target = $(`[data-g="${kind}"]`, document.activeElement.closest('tr')[step] || body.lastChild);
    if (!target) return;
    event.preventDefault();
    target.focus();
  });
  scroll.addEventListener('scroll', () => { memory.top = scroll.scrollTop; }, { passive: true });
  if (bar) {
    bar.onclick = (event) => {
      const name = event.target.closest('[data-chip]')?.dataset.chip;
      if (!name) return;
      memory.chips.has(name) ? memory.chips.delete(name) : memory.chips.add(name);
      draw();
    };
  }

  const grid = {
    picked,
    visible,
    draw,
    openRow,
    clear() { selected.clear(); draw(); },
    update(next) {
      rows = next;
      const known = new Set(rows.map(key));
      [...selected].forEach((name) => known.has(name) || selected.delete(name));
      draw(marksText(body)); // Somebody marks text to copy it: the next update draws it.
    },
    export(name, chosen = visible()) {
      saveCsv(name, [cols.map((col) => col.label), ...chosen.map((row) => cols.map((col) => plainValue(col, row)))]);
    },
  };
  if (options.select) selectionGrid = grid;
  draw();
  scroll.scrollTop = memory.top;
  return grid;
}

const marksText = (root) => !getSelection().isCollapsed && root.contains(getSelection().anchorNode);

// Draw the body of an open record again, but not under the hands of somebody who works in it.
function redrawRecord(body, html) {
  const focus = body.contains(document.activeElement) && document.activeElement;
  if (body.dataset.html === html || marksText(body) || (focus && !focus.dataset.action)) return;
  body.innerHTML = html;
  body.dataset.html = html;
  if (focus) $(`[data-action="${focus.dataset.action}"]`, body)?.focus({ preventScroll: true });
}

// Open one row of a grid from elsewhere, for example `#/machines/<guid>`.
function rememberOpen(id, name, chip = null) {
  const memory = gridMemory.get(id) || { sort: null, dir: 1, filters: {}, chips: new Set(), open: null, split: 236, top: 0 };
  memory.filters = {};
  memory.chips = new Set(chip ? [chip] : []);
  if (name) memory.open = name;
  gridMemory.set(id, memory);
}

function resetSelection() {
  selectionGrid = null;
  exportGrid = null;
  $('#bulk-actions').hidden = true;
  $('#bulk-actions').replaceChildren();
  $('#page-actions').hidden = false;
}

// What leaves the console: a time that a spreadsheet understands, not the number the grid sorts by.
const plainValue = (col, row) => (col.time ? sheetTime(col.value(row)) : col.value(row) ?? '');
const copyRow = (cols, row) => copyText(cols.map((col) => plainValue(col, row)).join('\t'), 'Row copied');
