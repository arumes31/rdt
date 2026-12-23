'use strict';

// Certificates of secure wipes.
// Classic scripts loaded in order by index.html: they share one global scope.

const wipeStates = { erased: ['Erased', 'ok'], failed: ['Failed', 'error'], started: ['Not finished', 'warn'] };
const wipeColumns = [
  { key: 'serial', label: 'Serial number', width: 150, value: (w) => w.serialNumber, html: (w) => `<strong class="mono">${escapeHtml(w.serialNumber || 'unknown')}</strong>` },
  { key: 'computer', label: 'Computer', width: 130, value: (w) => w.computer },
  { key: 'model', label: 'Model', width: 190, value: (w) => w.model },
  { key: 'result', label: 'Result', width: 130, value: (w) => (wipeStates[w.result] || [w.result])[0], html: (w) => badge(...(wipeStates[w.result] || [w.result])) },
  { key: 'disks', label: 'Disks', width: 220, value: (w) => w.disks.map((d) => d.serial).join(', '), html: (w) => `<span class="mono truncate">${escapeHtml(w.disks.map((d) => d.serial || 'unknown').join(', '))}</span>` },
  { key: 'technician', label: 'Technician', width: 140, value: (w) => w.technician },
  { key: 'site', label: 'Site', width: 110, value: (w) => w.site },
  { key: 'received', label: 'Reported', width: 170, filter: false, value: (w) => w.received, html: (w) => `<span class="mono">${escapeHtml(formatDate(w.received))}</span>` },
];

async function viewWipes() {
  const [wipes, sequences] = await Promise.all([api('/api/wipes'), api('/api/task-sequences')]);
  const ready = sequences.some((ts) => ts.steps.some((step) => step.kind === 'wipe'));
  setPage('Wipe certificates', 'in Logs\\WipeCertificates, kept for good', [
    ready ? '' : tool('wipe-sequence', 'plus', 'Offer secure wipe on PCs', { main: true, need: 'admin' }),
    tool('grid-export', 'download', 'Export grid'),
  ].join(''));
  setView('<div id="wipe-list" class="fill"></div>');
  const open = (w) => openWipe(w.id);
  const grid = createGrid($('#wipe-list'), {
    id: 'wipes',
    label: 'Wipe certificates',
    rows: wipes,
    key: (w) => w.id,
    cols: wipeColumns,
    bar: $('#page-filters'),
    open,
    menu: (w) => [{ label: 'Open certificate', run: () => open(w) }, { label: 'Copy row', run: () => copyRow(wipeColumns, w) }],
    empty: { title: 'No PC was wiped yet', text: ready
      ? 'Start the PC from the network or a USB stick and choose "Erase this PC for good". It asks for the serial number of the PC before it erases anything.'
      : 'Offer the secure wipe first. PCs then ask at the start whether to install Windows or to erase them for good.' },
  });
  exportGrid = () => grid.export('rdt-wipe-certificates.csv');
}

// The page needs the token, which a plain link cannot send. The window opens first, or the browser blocks it.
async function openWipe(id) {
  const page = window.open('', '_blank');
  if (!page) {
    toast('Allow pop-ups for this site to open the certificate.', 'error');
    return;
  }
  page.opener = null;
  try {
    const html = await (await request(`/api/wipes/${enc(id)}`)).text();
    page.document.open();
    page.document.write(html);
    page.document.close();
  } catch (error) {
    page.close();
    if (error.status !== 401) toast(error.message, 'error');
  }
}

function offerWipe() {
  confirmRemove({
    title: 'Offer secure wipe',
    body: '<p>Every PC that starts from this share then asks whether to install Windows or to erase it for good. An erase needs somebody at the PC who types its serial number or name.</p><p>Delete the task sequence SECURE-WIPE to take the choice away again.</p>',
    run: async () => {
      const { id } = await api('/api/wipes/sequence', { method: 'POST' });
      toast(`Task sequence ${id} created`);
      render();
    },
  });
}
