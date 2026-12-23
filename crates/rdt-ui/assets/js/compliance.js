'use strict';

// Compliance: what the check at the end of deployments found.
// Classic scripts loaded in order by index.html: they share one global scope.

const complianceBadge = (result) => (result === 'passed' ? badge('Passed', 'ok') : result === 'failed' ? badge('Failed', 'error') : '<span class="muted">Not applicable</span>');
const failedChecks = (pc) => pc.checks.filter((check) => check.result === 'failed').map((check) => check.check).join(', ');

const complianceColumns = [
  { key: 'computer', label: 'Computer', width: 150, value: (p) => p.computerName, html: (p) => `<strong>${escapeHtml(p.computerName)}</strong>` },
  { key: 'result', label: 'Result', width: 110, value: (p) => (p.failed ? 'Failed' : 'Passed'), html: (p) => complianceBadge(p.failed ? 'failed' : 'passed') },
  { key: 'failed', label: 'Failed checks', width: 300, value: failedChecks },
  { key: 'passed', label: 'Passed', width: 70, num: true, filter: false, value: (p) => p.passed },
  { key: 'sequence', label: 'Task sequence', width: 200, value: (p) => p.taskSequence },
  { key: 'site', label: 'Site', width: 120, value: (p) => p.site },
  { key: 'received', label: 'Checked', width: 170, filter: false, value: (p) => p.received, html: (p) => `<span class="mono">${escapeHtml(formatDate(p.received))}</span>` },
];

async function viewCompliance() {
  const pcs = await api('/api/compliance');
  setPage('Compliance', 'at the end of each deployment', tool('compliance-csv', 'download', 'Export CSV', { main: true }));
  setView('<div id="compliance-list" class="fill"></div>');
  createGrid($('#compliance-list'), {
    id: 'compliance',
    label: 'Compliance results',
    rows: pcs,
    key: (p) => p.id,
    cols: complianceColumns,
    bar: $('#page-filters'),
    chips: [{ id: 'failed', label: 'Failed', test: (p) => p.failed > 0 }],
    open: (p) => showCompliance(p),
    menu: (p) => [
      { label: 'Show checks', run: () => showCompliance(p) },
      { label: 'Open summary', run: () => openFinishSummary(p.id) },
      { label: 'Copy row', run: () => copyRow(complianceColumns, p) },
    ],
    empty: { title: 'No results yet', text: 'Turn on "Check compliance" in a task sequence and set the Compliance rules. Results stay as long as the finish summaries.' },
  });
}

function showCompliance(pc) {
  openModal(`Compliance of ${pc.computerName}`, `<table class="g"><thead><tr><th>Check</th><th>Result</th><th>Wanted</th><th>Found</th></tr></thead><tbody>
    ${pc.checks.map((c) => `<tr><td translate="no">${escapeHtml(c.check)}</td><td>${complianceBadge(c.result)}</td><td translate="no">${escapeHtml(c.wanted)}</td><td translate="no">${escapeHtml(c.found)}</td></tr>`).join('')}</tbody></table>
    <div class="modal-foot"><button class="btn" type="button" data-action="close-modal">Close</button></div>`, true);
}
