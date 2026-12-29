'use strict';

// Imported MDT sequences: the offer to convert them, and what the conversion changes.
// Classic scripts loaded in order by index.html: they share one global scope.

const convertBanner = (count) => (count && stepsWritable() ? `<div class="banner info">${icon('list', 14)}<span>This sequence comes from MDT. ${escapeHtml(plural(count, 'part'))} of it can become steps of this editor or go.</span>
  <button type="button" class="btn" data-action="steps-convert">Convert</button></div>` : '');

const convertWords = { removed: 'Goes', off: 'Goes, switched off', renewed: 'Stays, tidied up' };

function convertList(changes) {
  if (!changes.length) return '<p class="muted">Nothing to change.</p>';
  return Object.entries(convertWords).map(([what, words]) => {
    const own = changes.filter((change) => change.what === what);
    if (!own.length) return '';
    return `<h3>${escapeHtml(words)} <span class="muted">${own.length}</span></h3><ul class="queue">${own.map((change) => `<li><span class="text"><b translate="no">${escapeHtml(change.step)}</b>
      <span>${[change.place, change.what === 'renewed' && stepKinds[change.kind]?.label, ...change.detail.split(/\. /)].filter(Boolean).map((part) => `<span>${escapeHtml(part)}</span>`).join(' · ')}</span></span></li>`).join('')}</ul>`;
  }).join('');
}

async function convertSteps(button) {
  if (stepsDirty()) return toast('Save or undo your changes first.', 'error');
  const load = (off) => api(`/api/task-sequences/${enc(stepEdit.id)}/convert?removeOff=${off}`);
  await withBusy(button, async () => {
    let result;
    try { result = await load(false); } catch (error) { return toast(error.message, 'error'); }
    let off = 0;
    eachStep(stepEdit.tree.nodes, ({ node }) => { if (node.disable) off += 1; });
    openModal('Convert task sequence', `<form id="convert-form"><p>Names, order, groups, conditions and settings stay. Nothing is written before you save, and you can undo it.</p>
      ${off ? `<label class="check"><input type="checkbox" id="convert-off"><span>Also remove what is switched off (${off})</span></label>` : ''}
      <div id="convert-changes">${convertList(result.changes)}</div>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Convert</button></div></form>`, true);
    const form = $('#convert-form');
    if (off) {
      $('#convert-off').onchange = async (event) => {
        try {
          result = await load(event.target.checked);
          $('#convert-changes').innerHTML = convertList(result.changes);
        } catch (error) { toast(error.message, 'error'); }
      };
    }
    form.onsubmit = (event) => {
      event.preventDefault();
      result.tree.nodes.forEach(adoptStep);
      closeModal();
      changeSteps(() => { Object.assign(stepEdit, { tree: result.tree, selected: 0, closed: new Set() }); });
      $('#convert-banner').innerHTML = '';
      tellSteps('Converted, not saved');
      toast('Converted. Look through it, then save.');
    };
  });
}

// The images a step offers besides its own. The wizard asks when there is more than one.
function imageOffer(node, label, hint) {
  const own = catalogKey(stepVariable(node, 'OSGUID')?.value || '');
  const picked = (stepVariable(node, 'ImageChoices')?.value || '').split(/[,;\s]+/).filter(Boolean);
  const keys = new Set(picked.map(catalogKey));
  const known = new Set(state.os.map((os) => catalogKey(os.guid)));
  const rows = [...state.os.map((os) => [os.guid, os.name]), ...picked.filter((id) => !known.has(catalogKey(id))).map((id) => [id, `Unavailable · ${id}`])].filter(([guid]) => catalogKey(guid) !== own);
  const list = rows.map(([guid, name]) => `<label class="check"><input type="checkbox" data-offer="${escapeHtml(guid)}" ${keys.has(catalogKey(guid)) ? 'checked' : ''}><span>${escapeHtml(name)}</span></label>`).join('');
  return sheetRow(label, `<div id="image-offer" class="offer">${list || '<span class="hint">There is no other image.</span>'}</div>`, { hint });
}

function setImageOffer(node) {
  const guids = $$('#image-offer input:checked').map((input) => input.dataset.offer);
  if (guids.length) setStepVariable(node, 'ImageChoices', guids.join(';'));
  else node.variables = node.variables.filter((v) => (v.name || v.property).toLowerCase() !== 'imagechoices');
}
