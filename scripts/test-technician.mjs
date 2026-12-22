// Run with node scripts/test-technician.mjs [path-to-rdt]. Uses only a temporary share.
import { chromium } from 'playwright';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, mkdir, readdir, writeFile, rm } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { tmpdir } from 'node:os';
import { randomUUID } from 'node:crypto';
import { basename, dirname, join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { createInterface } from 'node:readline';

const share = await mkdtemp(join(tmpdir(), 'rdt-web-'));
const token = randomUUID();
const techToken = randomUUID();
const reporter = randomUUID();
const iso = process.env.RDT_TEST_ISO && resolve(process.env.RDT_TEST_ISO);
let browser, server;
try {
  await mkdir(join(share, 'Control'));
  await writeFile(join(share, 'test.wim'), 'placeholder');
  await mkdir(join(share, 'Autopilot'));
  await writeFile(join(share, 'Autopilot', 'SN42.csv'), 'Device Serial Number,Hardware Hash\r\nSN42,HASH42\r\n');
  server = spawn(process.argv[2] || 'rdt', ['serve', share, '--bind', '127.0.0.1:0'], {
    env: { ...process.env, RDT_ISO_DIR: iso ? dirname(iso) : share, RDT_READ_ONLY: '0', RDT_TOKEN: token, RDT_TECH_TOKEN: techToken, RDT_LEGACY_EVENTS: '1', RDT_EVENT_TOKEN: reporter },
    windowsHide: true, stdio: ['ignore', 'pipe', 'inherit'],
  });
  const reader = createInterface({ input: server.stdout });
  const [line] = await Promise.race([once(reader, 'line'), once(server, 'error').then(([e]) => {throw e;}),
    once(server, 'exit').then(() => { throw Error('Server stopped before startup'); })]);
  const url = line.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
  const post = async (path, body, key = token) => {
    const res = await fetch(url + path, { method: 'POST', headers: { Authorization: 'Bearer ' + key, 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    if (!res.ok) throw Error(await res.text());
    if (res.status !== 204) return res.json();
  };
  if (iso) {
    const jobId = randomUUID();
    const parent = join(share, 'Operating Systems');
    await mkdir(parent, {recursive: true});
    const finished = assert.rejects(post('/api/os-import', {jobId, iso: basename(iso), folder: 'Cancelled'}), /Import cancelled/);
    const deadline = Date.now() + 15000;
    while (true) {
      const staging = (await readdir(parent)).find(name => name.startsWith('.rdt-import-'));
      if (staging && (await readdir(join(parent, staging))).length) break;
      assert.ok(Date.now() < deadline, '7-Zip did not start extracting the image');
      await Promise.race([delay(50), finished.then(() => { throw Error('Import ended too early'); })]);
    }
    const result = await fetch(url + '/api/os-import/' + jobId, {method: 'DELETE', headers: {Authorization: 'Bearer ' + token}});
    assert.ok(result.ok);
    await finished;
    assert.deepEqual(await readdir(parent), []);
    console.log('Cancelled live ISO extraction and verified staging cleanup.');
  }
  const os = await post('/api/operating-systems', { name: 'Lab', imageFile: 'test.wim', platform: 'x64', imageIndex: '1' });
  await writeFile(join(share, 'alternate.wim'), 'placeholder');
  await post('/api/operating-systems', { name: 'Alternate', imageFile: 'alternate.wim', platform: 'x86', imageIndex: '1' });
  const a = await post('/api/applications', {name: 'Alpha', commandLine: 'setup.exe'});
  const b = await post('/api/applications', {name: 'Beta', commandLine: 'setup.exe'});
  const order = [b.guid, a.guid];
  await post('/api/task-sequences', {id: 'new', name: 'Existing', osGuid: os.guid, applications: order});
  const headers = {Authorization: 'Bearer ' + token};
  for (const resource of ['operating-systems/' + os.guid, 'applications/' + a.guid]) {
    assert.equal((await fetch(url + '/api/' + resource, {method: 'DELETE', headers})).status, 409);
  }
  await post('/api/task-sequences', { id: 'TEST', name: 'Test', osGuid: os.guid, minimumTpmVersion: '2.0' });
  await post('/events', { uniqueID: 'a', computerName: 'PC2', messageID: '41016', severity: '2' }, reporter);
  await post('/events/summary', {
    summary: {
      UniqueId: 'hist1', ComputerName: 'PC-HIST', TaskSequence: 'Test', OperatingSystem: 'Windows 11',
      Result: 'Success', ActiveSeconds: 185, TimingBreakdown: 'Image: 120s | Apps: 65s', Warnings: 2, Errors: 0,
      Steps: [{ Name: 'Apply image', Status: 'done', Seconds: 120 }],
    },
    log: 'ok\n',
  }, reporter);
  await fetch(url + '/MDTMonitorEvent/PostEvent?uniqueID=a&computerName=PC1&messageID=41014&severity=3');
  browser = await chromium.launch({ executablePath: process.env.RDT_TEST_BROWSER || undefined });
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(7500);
  await page.addInitScript(key => sessionStorage.setItem('rdt-token', key), token);
  await page.goto(url + '/#/task-sequences/new');
  assert.equal(await page.inputValue('#ts-id'), 'new');
  await page.fill('#ts-description', 'Only this changes');
  const edited = page.waitForResponse(r => r.url().endsWith('/api/task-sequences/new') && r.request().method() === 'PUT');
  await page.click('#sequence-form [type="submit"]');
  assert.equal((await edited).status(), 200);
  const {request} = await (await fetch(url + '/api/task-sequences/new', {headers})).json();
  assert.equal(request.description, 'Only this changes');
  assert.equal(request.osGuid, os.guid);
  assert.deepEqual(request.applications, order);
  // Reorder checked applications in the Admin UI and verify persistence across reload.
  await page.locator('#ts-apps .app-order-row[data-checked="1"]').nth(1).locator('[data-action="app-move"][data-dir="-1"]').click();
  const reordered = page.waitForResponse(r => r.url().endsWith('/api/task-sequences/new') && r.request().method() === 'PUT');
  await page.click('#sequence-form [type="submit"]');
  assert.equal((await reordered).status(), 200);
  await page.reload();
  await page.locator('#ts-apps .app-order-row[data-checked="1"]').first().waitFor();
  assert.deepEqual(
    await page.locator('#ts-apps input[name="applications"]:checked').evaluateAll(els => els.map(el => el.value)),
    [a.guid, b.guid],
  );
  await page.goto(url + '/#/applications');
  const opener = page.locator('[data-action="app-new"]');
  await opener.click();
  const close = page.locator('.modal-close');
  await close.focus();
  await page.keyboard.press('Shift+Tab');
  assert.ok(await page.evaluate(() => document.activeElement.closest('#modal') !== null));
  await page.keyboard.press('Tab');
  assert.ok(await close.evaluate(el => document.activeElement === el));
  await page.keyboard.press('Escape');
  assert.ok(await opener.evaluate(el => document.activeElement === el));
  await page.goto(url + '/#/task-sequences/TEST');
  assert.equal(await page.inputValue('#ts-tpm'), '2.0');
  // An empty condition the dialog does not edit stays, with its comment.
  await page.$eval('#ts-xml', e => { e.value = e.value.replace(/(<step\b[^>]*>)/, '$1<condition><!-- keep --></condition>'); });
  await page.click('[data-action="conditions"]');
  await page.selectOption('#condition-target', {label: '2. step · Gather local only'});
  await page.getByText('Add group', { exact: true }).click();
  await page.locator('#condition-tree input').first().fill('Model');
  await page.locator('#condition-tree input').last().fill('Lab & Test');
  await page.locator('#condition-tree fieldset fieldset').getByText('Add group').click();
  await page.locator('#condition-tree select').last().waitFor();
  await page.locator('#condition-tree select[aria-label="Group operator"]').last().selectOption('and');
  await page.locator('#condition-tree input').nth(2).fill('Make');
  await page.click('#condition-apply');
  const xml = await page.inputValue('#ts-xml');
  assert.match(xml, /<operator type="or">.*<operator type="and">/s);
  assert.match(xml, /Lab &amp; Test/);
  assert.match(xml, /<condition><!-- keep --><\/condition>/);
  assert.match(xml, /RdtValidatedTpmVersion/);
  const saved = page.waitForResponse(r => r.url().endsWith('/xml') && r.request().method() === 'PUT');
  await page.click('[data-action="save-xml"]');
  assert.equal((await saved).status(), 200);
  await page.waitForFunction(() => document.querySelector('#ts-xml')?.defaultValue.includes('Lab &amp; Test'));
  await page.goto(url + '/#/monitoring');
  await page.getByText('Restarting', { exact: true }).waitFor();
  await page.getByText('Deployment history & timing').waitFor();
  await page.getByText('PC-HIST').waitFor();
  await page.getByText('Image: 120s | Apps: 65s').waitFor();
  assert.equal(await page.locator('#monitor-list tbody tr').count(), 2);
  assert.equal(await page.locator('#monitor-list tbody strong').first().textContent(), 'PC1');
  await page.locator('#monitor-list summary').first().click();
  await page.waitForResponse(r => r.url().endsWith('/api/monitoring'));
  await page.waitForFunction(() => document.activeElement?.matches('#monitor-list details[open] summary'));
  await page.selectOption('#monitor-filter', 'warnings');
  assert.equal(await page.locator('#monitor-list tbody strong').allTextContents().then(x => x.join()), 'PC2');
  await page.selectOption('#monitor-filter', 'errors');
  await page.getByText('Legacy · unverified').waitFor();
  assert.equal(await page.evaluate(() => deploymentStatus({status:'Running',lastSeen:1}, 800)[0]), 'Contact overdue');
  assert.equal(await page.evaluate(() => stepDuration(3700)), '01:01:40');
  // Dashboard operations panel: queue and remove a model in Models.txt.
  await page.goto(url + '/#/dashboard');
  await page.fill('#model-key', '21NX');
  const queued = page.waitForResponse(r => r.url().endsWith('/api/ops/models') && r.request().method() === 'POST');
  await page.click('#model-add-form button[type="submit"]');
  assert.equal((await queued).status(), 200);
  await page.getByText('Lenovo 21NX').waitFor();
  const removed = page.waitForResponse(r => r.url().endsWith('/api/ops/models/remove') && r.request().method() === 'POST');
  await page.click('[data-action="model-remove"][data-key="21NX"]');
  assert.equal((await removed).status(), 200);
  await page.getByText('No models queued for rdt drivers sync.').waitFor();
  // Settings Guided mode and Rule Simulator.
  await page.goto(url + '/#/settings');
  await page.fill('#custom-settings', '[Settings]\nPriority=Default\n[Default]\nOSDComputerName=LAB-%SerialNumber%\nAdminPassword=TopSecret99\n');
  await page.click('[data-ini-toggle="custom"][data-mode="guided"]');
  await page.locator('#custom-guided .ini-section').first().waitFor();
  await page.click('[data-ini-toggle="custom"][data-mode="raw"]');
  await page.fill('#sim-serial', 'SN42');
  await page.click('#sim-form button[type="submit"]');
  await page.getByText('LAB-SN42').first().waitFor();
  assert.ok(!(await page.textContent('#sim-result')).includes('TopSecret99'));
  // Machines CSV import and Autopilot panel.
  await page.goto(url + '/#/machines');
  await page.getByText('SN42.csv').waitFor();
  await page.click('[data-action="machine-import"]');
  await page.fill('#imp-csv', 'ComputerName,SerialNumber\nPC-IMP,SN-IMP-1\n');
  const imported = page.waitForResponse(r => r.url().endsWith('/api/machines/import') && r.request().method() === 'POST');
  await page.click('#machine-import-form button[type="submit"]');
  assert.equal((await imported).status(), 200);
  await page.getByText('PC-IMP').waitFor();
  // Technician RBAC & Audit trail API verification.
  const techHeaders = { Authorization: 'Bearer ' + techToken };
  const techState = await (await fetch(url + '/api/state', { headers: techHeaders })).json();
  assert.equal(techState.role, 'technician');
  assert.equal((await fetch(url + '/api/machines', { headers: techHeaders })).status, 200);
  assert.equal((await fetch(url + '/api/machines/export.csv', { headers: techHeaders })).status, 200);
  assert.equal((await fetch(url + '/api/autopilot/all.csv', { headers: techHeaders })).status, 200);
  assert.equal((await fetch(url + '/api/settings/customsettings', { headers: techHeaders })).status, 403);
  assert.equal((await fetch(url + '/api/audit', { headers: techHeaders })).status, 403);
  const auditList = await (await fetch(url + '/api/audit', { headers })).json();
  assert.ok(auditList.some(e => e.path === '/api/machines/import'));
  // Malformed URL hash must not throw URIError.
  await page.goto(url + '/#/task-sequences/%E0%A4%A');
  await page.getByText('Task sequence', { exact: false }).first().waitFor();
  // Lock button clears token and prompts for authentication.
  await page.click('#token-lock');
  await page.locator('#token-form').waitFor();
  assert.equal(await page.evaluate(() => sessionStorage.getItem('rdt-token')), null);
  assert.deepEqual(errors, []);
  console.log('Selection order, delete guards, modal focus, TPM, nested conditions, monitoring and authentication passed.');
} finally {
  await browser?.close();
  if (server?.pid && server.exitCode === null) {
    const exited = once(server, 'exit');
    server.kill();
    await exited;
  }
  await rm(share, { recursive: true, force: true });
}
