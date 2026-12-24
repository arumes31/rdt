'use strict';

// Version history of the control files: who changed what, the difference, and the way back.
// Classic scripts loaded in order by index.html: they share one global scope.

const versionRoles = { admin: 'Admin', technician: 'Technician', outside: 'Outside RDT', job: 'Job' };

// What a call did, in words. An unknown one shows its method and path.
const versionActions = [
  [/^PUT \/api\/settings\//, 'Rules saved'],
  [/^POST \/api\/undo\//, 'Change undone'],
  [/^POST \/api\/versions\//, 'Version restored'],
  [/^POST \/api\/task-sequences$/, 'Sequence created'],
  [/^POST \/api\/task-sequences\/.*\/duplicate$/, 'Sequence duplicated'],
  [/^PUT \/api\/task-sequences\//, 'Sequence changed'],
  [/^DELETE \/api\/task-sequences\//, 'Sequence deleted'],
  [/^POST \/api\/applications\/remove$/, 'Applications removed'],
  [/^POST \/api\/applications\/sequences$/, 'Applications added to sequences'],
  [/^POST \/api\/applications$/, 'Application added'],
  [/^PUT \/api\/applications\//, 'Application changed'],
  [/^DELETE \/api\/applications\//, 'Application removed'],
  [/^POST \/api\/winget\//, 'Applications from winget'],
  [/^POST \/api\/machines\/import$/, 'Machines imported'],
  [/^POST \/api\/machines$/, 'Machine added'],
  [/^PUT \/api\/machines\//, 'Machine changed'],
  [/^DELETE \/api\/machines\//, 'Machine deleted'],
  [/^(POST|PUT|DELETE) \/api\/operating-systems/, 'Operating systems changed'],
  [/^(POST|PUT|DELETE) \/api\/drivers/, 'Drivers changed'],
  [/^(POST|PUT|DELETE) \/api\/packages/, 'Packages changed'],
  [/^job winget-cache$/, 'winget installers on the share'],
  [/^job mdt-import$/, 'Import from MDT'],
];
const versionAction = (entry) => versionActions.find(([test]) => test.test(entry.action))?.[1] || entry.action;
const versionKinds = { added: 'New', removed: 'Deleted', changed: '' };

const versionLink = (path) => `#/versions/${path.split(/[\\/]/).map(enc).join('/')}`;

let versionList = { changes: [], more: false };
let versionOpen = null;

async function viewVersions(rest) {
  const file = rest.join('/');
  const load = (below) => api(`/api/versions?${new URLSearchParams({ file, ...(below ? { below } : {}) })}`);
  versionList = await load();
  setPage('Version history', file, [
    file ? tool('', 'list', 'All files', { href: '#/versions' }) : '',
    tool('retry', 'refresh', 'Reload'),
  ].join(''));
  if (versionList.off) {
    setView(emptyState('No version history', versionList.off));
    return;
  }
  setView(`<div class="versions">
    <section class="pane"><header><h2>Changes</h2><span class="grow"></span><span class="muted" title="Kept for each file">${versionList.keep} versions, ${versionList.days} days</span></header>
      <div class="pane-body"><ul id="version-list"></ul></div></section>
    <section class="pane" id="version-pane"></section></div>`);
  const list = $('#version-list');
  const draw = () => {
    list.innerHTML = versionList.changes.map((entry) => `<li><button type="button" class="version ${entry.id === versionOpen ? 'cur' : ''}" data-version="${entry.id}" ${entry.id === versionOpen ? 'aria-current="true"' : ''}>
        <b title="${escapeHtml(entry.action)}">${escapeHtml(versionAction(entry))}</b><time class="mono muted">${formatDate(entry.time)}</time>
        <span class="muted">${escapeHtml(versionRoles[entry.role] || entry.role)}</span>
        <span class="mono truncate" title="${escapeHtml(entry.files.map((f) => f.path).join('\n'))}">${escapeHtml(entry.files.map((f) => f.path.replace(/^Control\//, '')).join(', '))}</span></button></li>`).join('')
      || '<li class="pad muted">Nothing was changed yet. Every change of a rule, catalog, sequence or machine record appears here.</li>';
    if (versionList.more) list.insertAdjacentHTML('beforeend', '<li class="pad"><button type="button" class="btn" data-version="more">Show older changes</button></li>');
  };
  const open = async (id) => {
    versionOpen = id;
    draw();
    $(`[data-version="${id}"]`, list)?.focus({ preventScroll: true });
    await showVersion(id);
  };
  list.onclick = (event) => {
    const { version } = event.target.closest('[data-version]')?.dataset || {};
    if (version === 'more') {
      return withBusy(event.target, async () => {
        try {
          const older = await load(versionList.changes.at(-1).id);
          versionList = { ...older, changes: [...versionList.changes, ...older.changes] };
          draw();
        } catch (error) {
          if (error.name !== 'AbortError') toast(error.message, 'error');
        }
      });
    }
    if (version) open(Number(version));
  };
  if (!versionList.changes.some((entry) => entry.id === versionOpen)) versionOpen = versionList.changes[0]?.id ?? null;
  draw();
  if (versionOpen) await showVersion(versionOpen);
  else $('#version-pane').innerHTML = '';
}

async function showVersion(id) {
  const pane = $('#version-pane');
  const entry = versionList.changes.find((item) => item.id === id);
  if (!pane || !entry) return;
  try {
    const { files } = await api(`/api/versions/${id}`);
    if (!pane.isConnected || versionOpen !== id) return;
    pane.innerHTML = `<header><h2>${escapeHtml(versionAction(entry))}</h2><span class="muted truncate">${formatDate(entry.time)}</span><span class="grow"></span>
        <button type="button" class="btn" data-need="admin" data-restore="before">Restore the state before</button>
        <button type="button" class="btn" data-need="admin" data-restore="after">Restore the state after</button></header>
      <div class="pane-body">${files.map(diffHtml).join('')}</div>`;
    pane.onclick = (event) => {
      const { restore } = event.target.closest('[data-restore]')?.dataset || {};
      if (restore) withBusy(event.target, () => restoreVersion(entry, restore));
    };
  } catch (error) {
    if (error.name !== 'AbortError' && pane.isConnected) pane.innerHTML = `<div class="pad">${banner('error', error.message)}</div>`;
  }
}

const diffNotes = {
  layout: 'Only the layout changed: spaces, line ends or the order of attributes.',
  binary: 'This file is no text, so there is nothing to compare.',
  same: 'The file already has this content.',
};

function diffHtml(file) {
  const signs = { same: ' ', removed: '−', added: '+' };
  const words = { removed: 'Removed', added: 'Added' };
  return `<section class="diff"><h3><span class="mono">${escapeHtml(file.path)}</span>${versionKinds[file.kind] ? badge(versionKinds[file.kind]) : ''}</h3>
    ${file.note ? `<p class="pad muted">${diffNotes[file.note]}</p>` : `<table class="diff-lines"><tbody>${file.hunks.map((hunk) => hunk.map((line) => `<tr class="${line.kind}">
      <td class="no">${line.old ?? ''}</td><td class="no">${line.new ?? ''}</td><td class="sign">${signs[line.kind]}${words[line.kind] ? `<span class="sr">${words[line.kind]}</span>` : ''}</td>
      <td class="text"><code>${escapeHtml(line.text)}</code>${line.hidden && line.kind === 'added' ? '<em class="muted">hidden value changed</em>' : ''}</td></tr>`).join('')).join('<tr class="gap"><td colspan="4">…</td></tr>')}</tbody></table>`}
    ${file.truncated ? '<p class="pad muted">The rest is left out here. A restore takes the whole file.</p>' : ''}</section>`;
}

async function restoreVersion(entry, side) {
  let files;
  try {
    ({ files } = await api(`/api/versions/${entry.id}?restore=${side}`));
  } catch (error) {
    if (error.name !== 'AbortError') toast(error.message, 'error');
    return;
  }
  const different = files.filter((file) => file.note !== 'same');
  if (!different.length) return toast('The files already have this content.', 'info');
  const many = different.length > 1;
  openModal('Restore version', `<form id="restore-form"><p>This is what changes in the files as they are now. The restore is a new change, which can be undone.</p>
      ${many ? `<fieldset><legend>Files</legend>${different.map((file) => checkbox('file', file.path, true, file.path, versionKinds[file.kind] === 'New' ? 'Comes back' : versionKinds[file.kind] === 'Deleted' ? 'Is deleted' : '')).join('')}</fieldset>` : ''}
      <div class="diff-box">${different.map(diffHtml).join('')}</div>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">Restore</button></div></form>`, true);
  $('#restore-form').onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget;
    const chosen = many ? $$('input[name="file"]:checked', form).map((input) => input.value) : different.map((file) => file.path);
    if (!chosen.length) return toast('Select at least one file', 'error');
    withBusy($('[type="submit"]', form), async () => {
      try {
        const { empty } = await api(`/api/versions/${entry.id}/restore`, { method: 'POST', body: { state: side, files: chosen } });
        toast('Version restored');
        versionOpen = null;
        await render();
        if (empty.length) tellEmptyPasswords(empty);
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}

// A password that was only on the server is in no version: deleting its place deleted it.
function tellEmptyPasswords(empty) {
  openModal('These passwords are empty now', `<p>The version is back, but the server no longer has these passwords. PCs deploy without them until you enter them again.</p>
    <ul class="checks">${empty.map((entry) => `<li>${badge('Empty', 'warn')}<span class="mono">${escapeHtml(entry.file)}: ${escapeHtml(entry.place)}</span></li>`).join('')}</ul>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button></div>`);
}
