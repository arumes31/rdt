'use strict';

// Offline domain join: accounts prepared for PCs that cannot reach a domain controller.
// Classic scripts loaded in order by index.html: they share one global scope.

let joinData = { canProvision: false, prepared: [] };

const joinColumns = [
  { key: 'computer', label: 'Computer', width: 170, value: (j) => j.computer, html: (j) => `<strong>${escapeHtml(j.computer)}</strong>` },
  { key: 'domain', label: 'Domain', width: 220, value: (j) => j.domain },
  { key: 'state', label: 'State', width: 200, value: (j) => (j.taken ? 'Taken, not confirmed' : 'Waits for the PC'), html: (j) => (j.taken ? badge('Taken, not confirmed', 'warn') : badge('Waits for the PC', 'info')) },
  { key: 'created', label: 'Prepared', width: 170, filter: false, value: (j) => j.created, html: (j) => `<span class="mono">${escapeHtml(formatDate(j.created))}</span>` },
];

async function viewDomainJoin([computer]) {
  [joinData, state.machines] = await Promise.all([api('/api/domain-join'), optional('/api/machines', [])]);
  setPage('Offline domain join', 'each is used once and then deleted', [
    joinData.canProvision ? tool('join-new', 'plus', 'Prepare', { main: true, need: 'admin' }) : '',
    tool('join-upload', 'copy', 'Upload a djoin file', { main: !joinData.canProvision, need: 'admin' }),
  ].join(''));
  setView('<div id="join-list" class="fill"></div>');
  createGrid($('#join-list'), {
    id: 'domain-join',
    label: 'Prepared domain joins',
    rows: joinData.prepared,
    key: (j) => j.computer,
    cols: joinColumns,
    bar: $('#page-filters'),
    menu: (j) => [
      { label: 'Copy row', run: () => copyRow(joinColumns, j) },
      '-',
      { label: 'Delete', danger: true, need: 'admin', run: () => confirmRemove({
        title: 'Delete prepared join',
        body: `<p><b>${escapeHtml(j.computer)}</b> can no longer join offline. Its account in the domain stays.</p>`,
        run: async () => { await api(`/api/domain-join/${enc(j.computer)}`, { method: 'DELETE' }); toast('Deleted'); render(); },
      }) },
    ],
    empty: { title: 'Nothing prepared', text: 'A prepared join lets a PC join the domain without a domain controller in reach. The PC gets it over HTTPS when its rules say OfflineDomainJoin=YES.' },
  });
  if (routeMoved && computer) joinForm(joinData.canProvision ? 'new' : 'upload', computer);
}

function joinForm(mode, name = '') {
  const record = (computer) => state.machines.find((m) => machineVar(m, 'OSDComputerName').toLowerCase() === computer.toLowerCase());
  const upload = mode === 'upload';
  openModal(upload ? 'Upload a djoin file' : 'Prepare an offline domain join', `<form id="join-form"><div class="form-grid">
      <div class="field"><label for="join-computer">Computer name</label><input type="text" id="join-computer" required maxlength="15" list="join-names" value="${escapeHtml(name)}"><datalist id="join-names">${state.machines.map((m) => machineVar(m, 'OSDComputerName')).filter(Boolean).map((n) => `<option value="${escapeHtml(n)}"></option>`).join('')}</datalist></div>
      <div class="field"><label for="join-domain">Domain</label><input type="text" id="join-domain" ${upload ? '' : 'required'} placeholder="corp.example.com"></div>
      ${upload ? '<div class="field span-2"><label for="join-file">File of djoin /provision /savefile</label><input type="file" id="join-file" required></div>'
        : '<div class="field span-2"><label for="join-ou">Organizational unit</label><input type="text" id="join-ou" placeholder="OU=PCs,DC=corp,DC=example,DC=com"></div>'}</div>
      ${upload ? '<p class="hint">Delete your copy of the file afterwards: it works like the password of the PC.</p>'
        : '<label class="check"><input type="checkbox" id="join-reuse"><span>The account exists already: give it a new password<small>A PC that uses this account now loses its connection to the domain</small></span></label><p class="hint">The server runs djoin with the rights of its own account.</p>'}
      <label class="check"><input type="checkbox" id="join-record"><span>Set OfflineDomainJoin=YES in the machine record of this PC</span></label>
      <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Cancel</button><button class="btn btn-primary" type="submit">${upload ? 'Upload' : 'Prepare'}</button></div></form>`);
  const computer = $('#join-computer'), tick = $('#join-record');
  const fill = () => {
    const machine = record(computer.value.trim());
    tick.disabled = !machine;
    tick.checked = Boolean(machine);
    if (!machine) return;
    if (!$('#join-domain').value) $('#join-domain').value = machineVar(machine, 'JoinDomain');
    if ($('#join-ou') && !$('#join-ou').value) $('#join-ou').value = machineVar(machine, 'MachineObjectOU');
  };
  computer.oninput = fill;
  fill();
  $('#join-form').onsubmit = (event) => {
    event.preventDefault();
    withBusy($('[type="submit"]', event.currentTarget), async () => {
      try {
        const body = { computer: computer.value.trim(), domain: $('#join-domain').value.trim() };
        const machine = tick.checked && record(body.computer);
        if (upload) {
          // djoin writes UTF-16. TextDecoder follows the byte order mark only for the encoding it is told.
          const bytes = new Uint8Array(await $('#join-file').files[0].arrayBuffer());
          const wide = bytes[0] === 0xFF && bytes[1] === 0xFE;
          await api('/api/domain-join/upload', { method: 'POST', body: { ...body, data: new TextDecoder(wide ? 'utf-16le' : 'utf-8').decode(bytes) } });
        } else {
          await api('/api/domain-join', { method: 'POST', body: { ...body, ou: $('#join-ou').value.trim(), reuse: $('#join-reuse').checked } });
        }
        if (machine) {
          const variables = [...machine.variables.filter((v) => v.name.toLowerCase() !== 'offlinedomainjoin'), { name: 'OfflineDomainJoin', value: 'YES' }];
          await api(`/api/machines/${enc(machine.guid)}`, { method: 'PUT', body: { ...machine, variables } });
        }
        toast(`Ready for ${body.computer.toUpperCase()}`);
        closeModal();
        render();
      } catch (error) {
        toast(error.message, 'error');
      }
    });
  };
}
