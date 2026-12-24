'use strict';

// The raw XML editor of a sequence page.
const xmlDraft = () => ({
  value: $('#ts-xml').value,
  note: 'Apply updates the XML draft. Save XML to publish it. Custom conditions may require XML editing afterwards.',
  apply: (doc) => {
    const editor = $('#ts-xml');
    editor.value = new XMLSerializer().serializeToString(doc);
    editor.focus();
    toast('Draft updated. Save XML to publish these conditions.');
  },
});

// Work on a private XML document until the operator explicitly applies the edit.
// Unsupported expressions stay in their original location and can be inspected as XML.
// `source`: the document as `value`, a `note`, and `apply(doc)` for the result.
function editConditions(source = xmlDraft()) {
  const doc = new DOMParser().parseFromString(source.value, 'application/xml');
  if (doc.querySelector('parsererror') || doc.documentElement.nodeName !== 'sequence') {
    toast('Fix the XML syntax before editing conditions.', 'error');
    return;
  }
  const targets = $$('step, group', doc);
  if (!targets.length) return toast('There are no steps or groups to edit.', 'error');
  openModal('Step conditions', `<div class="field"><label for="condition-target">Step or group</label>
    <select id="condition-target">${targets.map((node, i) => `<option value="${i}">${i + 1}. ${node.nodeName} · ${escapeHtml(node.getAttribute('name'))}${node.querySelector(':scope > condition') ? ' •' : ''}</option>`).join('')}</select>
    <span class="hint">A dot marks existing conditions. Direct rules must all match. Add groups for nested AND / OR logic.</span></div>
    <div id="condition-tree"></div>
    <p class="hint">${escapeHtml(source.note)}</p>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button>
    <button class="btn btn-primary" type="button" id="condition-apply">Apply</button></div>`, true);
  const target = $('#condition-target');
  const tree = $('#condition-tree');
  const touched = new Set();
  const edited = new Set(); // Groups created or changed in this dialog.
  const operators = ['equals', 'notEquals', 'greaterThan', 'lessThan', 'greaterThanOrEquals', 'lessThanOrEquals'];
  function button(label, fn) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'btn';
    b.textContent = label;
    b.onclick = () => { fn(); draw(); };
    return b;
  }
  function field(label, value, options, change) {
    const input = document.createElement(options ? 'select' : 'input');
    input.setAttribute('aria-label', label);
    if (options) options.forEach(x => input.add(new Option(x, x)));
    else { input.type = 'text'; input.placeholder = label; }
    input.value = value;
    input.oninput = () => change(input.value);
    return input;
  }
  function expression() {
    const node = doc.createElement('expression');
    node.setAttribute('type', 'SMS_TaskSequence_VariableConditionExpression');
    for (const name of ['Variable', 'Operator', 'Value']) {
      const item = doc.createElement('variable');
      item.setAttribute('name', name);
      item.textContent = name === 'Operator' ? 'equals' : '';
      node.append(item);
    }
    touched.add(node);
    return node;
  }
  function drawRule(node, parent) {
    const row = document.createElement('div');
    row.className = 'condition-rule';
    // Exactly one of each, or the editor would hide a duplicate it does not change.
    const parts = ['Variable', 'Operator', 'Value'].map(key => {
      const found = [...node.children].filter(c => c.nodeName === 'variable' && c.getAttribute('name')?.toLowerCase() === key.toLowerCase());
      return found.length === 1 ? found[0] : null;
    });
    const op = operators.find(x => x.toLowerCase() === parts[1]?.textContent.toLowerCase());
    const hasOverrides = ['variable', 'operator', 'value'].some(key => node.hasAttribute(key));
    // The engine evaluates fields only on an <expression>; any other item stays XML.
    if (!hasOverrides && node.nodeName === 'expression' && node.getAttribute('type') === 'SMS_TaskSequence_VariableConditionExpression' && op && parts.every(Boolean)) {
      parts.forEach((v, i) => row.append(field(v.getAttribute('name'), i === 1 ? op : v.textContent,
        i === 1 ? operators : null, x => { v.textContent = x; touched.add(node); })));
    } else {
      const pre = document.createElement('code');
      pre.textContent = new XMLSerializer().serializeToString(node);
      row.append(pre);
    }
    row.append(button('Remove rule', () => { edited.add(node.parentNode); node.remove(); }));
    parent.append(row);
  }
  function drawGroup(node, parent, root) {
    const block = document.createElement('fieldset');
    const actions = document.createElement('div');
    actions.className = 'inline-actions';
    if (!root) {
      actions.append(field('Group operator', node.getAttribute('type').toLowerCase(), ['and', 'or'],
        value => { edited.add(node); node.setAttribute('type', value); }));
      actions.append(button('Remove group', () => { edited.add(node.parentNode); node.remove(); }));
    }
    function append(child) {
      if (!node.parentNode) targets[target.value].append(node);
      node.append(child);
      edited.add(node);
    }
    actions.append(button('Add rule', () => append(expression())), button('Add group', () => {
      const group = doc.createElement('operator');
      group.setAttribute('type', 'or');
      edited.add(group);
      group.append(expression());
      append(group);
    }));
    block.append(actions);
    for (const child of node.children) {
      if (child.nodeName === 'operator' && /^(and|or)$/i.test(child.getAttribute('type'))) drawGroup(child, block, false);
      else drawRule(child, block);
    }
    parent.append(block);
  }
  function draw() {
    const node = targets[target.value];
    tree.replaceChildren();
    drawGroup(node.querySelector(':scope > condition') || doc.createElement('condition'), tree, true);
  }
  target.onchange = () => {
    draw();
    if (!touched.size && !edited.size) rememberModal(); // Looking at another step changes nothing.
  };
  $('#condition-apply').onclick = () => {
    for (const rule of touched) {
      // The same child drawRule edits: a <variable> named Variable.
      const name = [...rule.children].find(x => x.nodeName === 'variable' && x.getAttribute('name')?.toLowerCase() === 'variable');
      if (rule.isConnected && !name?.textContent.trim()) {
        return toast('Enter a variable for every new rule.', 'error');
      }
    }
    // An untouched empty group is valid (it evaluates to false); only one edited here is a mistake.
    if ([...edited].some(op => op.isConnected && op.nodeName === 'operator' && !op.childElementCount)) return toast('Remove empty groups or add a rule.', 'error');
    // Only a condition emptied here: another empty one can come before a later condition or hold a comment.
    [...edited].filter(c => c.nodeName === 'condition' && c.isConnected &&
      ![...c.childNodes].some(n => n.nodeType !== Node.TEXT_NODE || n.textContent.trim())).forEach(c => c.remove());
    closeModal();
    source.apply(doc);
  };
  draw();
}
