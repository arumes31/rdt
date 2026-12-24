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
const kept = await mkdtemp(join(tmpdir(), 'rdt-kept-'));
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
  await writeFile(join(share, 'Control', 'CustomSettings.ini'), '; site rules\r\n[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\nJoinDomain=corp.example\r\nSkipSummary=NO\r\n');
  server = spawn(process.argv[2] || 'rdt', ['serve', share, '--bind', '127.0.0.1:0'], {
    env: { ...process.env, RDT_STATE_DIR: kept, RDT_ISO_DIR: iso ? dirname(iso) : share, RDT_READ_ONLY: '0', RDT_TOKEN: token, RDT_TECH_TOKEN: techToken, RDT_LEGACY_EVENTS: '1', RDT_EVENT_TOKEN: reporter },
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
  const signIn = async (target, key) => {
    await target.goto(url);
    await target.evaluate(value => sessionStorage.setItem('rdt-token', value), key);
    await target.reload();
  };
  const toast = (text) => page.locator('.toast', { hasText: text }).last();
  const cell = (text) => page.locator('#view .g tbody tr', { hasText: text }).first();
  await signIn(page, token);
  await page.goto(url + '/#/task-sequences/new');
  assert.equal(await page.inputValue('#ts-id'), 'new');
  await page.fill('#ts-description', 'Only this changes');
  const edited = page.waitForResponse(r => r.url().endsWith('/api/task-sequences/new') && r.request().method() === 'PUT');
  await page.click('[form="sequence-form"]');
  assert.equal((await edited).status(), 200);
  const {request} = await (await fetch(url + '/api/task-sequences/new', {headers})).json();
  assert.equal(request.description, 'Only this changes');
  assert.equal(request.osGuid, os.guid);
  assert.deepEqual(request.applications, order);
  // Reorder checked applications in the Admin UI and verify persistence across reload.
  await page.locator('#ts-apps .app-order-row[data-checked="1"]').nth(1).locator('[data-action="app-move"][data-dir="-1"]').click();
  const reordered = page.waitForResponse(r => r.url().endsWith('/api/task-sequences/new') && r.request().method() === 'PUT');
  await page.click('[form="sequence-form"]');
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
  await page.goto(url + '/#/history');
  await page.getByText('Deployment history & timing').waitFor();
  await page.getByText('PC-HIST').waitFor();
  await page.getByText('Image: 120s | Apps: 65s').waitFor();
  // The record of the same run is in the statistics. The server writes it a moment later.
  for (let tries = 0; ; tries += 1) {
    const { weeks } = await (await fetch(url + '/api/statistics', {headers})).json();
    if (weeks.some((week) => week.ok)) break;
    assert.ok(tries < 50, 'the run never reached the statistics');
    await delay(100);
  }
  await page.goto(url + '/#/statistics');
  await page.locator('.stats .weeks .day').first().waitFor();
  await page.locator('.stats-low').getByText('Apply image').waitFor();
  await page.goto(url + '/#/monitoring');
  await page.getByText('Restarting', { exact: true }).waitFor();
  const computers = () => page.locator('#monitor-list tbody [data-g="open"]').allTextContents().then(x => x.join());
  assert.equal(await computers(), 'PC1,PC2');
  // The event log stays open and keeps the focus while the list refreshes.
  await page.locator('#monitor-list tbody [data-g="open"]').first().click();
  await page.locator('.record .event-log').waitFor();
  // The server pushes a new report: nothing asks for the list.
  await page.waitForFunction(() => document.querySelector('#page-sub').textContent === 'live');
  await fetch(url + '/MDTMonitorEvent/PostEvent?uniqueID=a&computerName=PC1&messageID=41014&severity=3&message=pushed');
  await page.locator('.record .event-log').getByText('pushed').waitFor();
  await page.waitForFunction(() => document.querySelector('.record') && document.activeElement?.matches('[data-g="open"]'));
  await page.getByText('Legacy · unverified').waitFor();
  await page.click('[data-chip="warnings"]');
  assert.equal(await computers(), 'PC2');
  await page.click('[data-chip="warnings"]');
  await page.click('[data-chip="errors"]');
  assert.equal(await computers(), 'PC1');
  await page.click('[data-chip="errors"]');
  await page.fill('[data-filter="computer"]', 'pc2');
  assert.equal(await computers(), 'PC2');
  assert.equal(await page.evaluate(() => deploymentStatus({status:'Running',lastSeen:1}, 800)[0]), 'Contact overdue');
  assert.equal(await page.evaluate(() => stepDuration(3700)), '01:01:40');
  // Dashboard: work queue and chart. Queue and remove a model in Models.txt.
  await page.goto(url + '/#/dashboard');
  await page.locator('#work-queue li').first().waitFor();
  assert.equal(await page.locator('#runs-chart .day').count(), 14);
  await page.locator('#page-actions [data-action="model-queue"]').click();
  await page.fill('#model-key', '21NX');
  const queued = page.waitForResponse(r => r.url().endsWith('/api/ops/models') && r.request().method() === 'POST');
  await page.click('#model-add-form button[type="submit"]');
  assert.equal((await queued).status(), 200);
  await page.goto(url + '/#/driver-packs');
  await cell('21NX').locator('[data-g="menu"]').click();
  const removed = page.waitForResponse(r => r.url().endsWith('/api/ops/models/remove') && r.request().method() === 'POST');
  await page.locator('.pop .item', { hasText: 'Remove from Models.txt' }).click();
  assert.equal((await removed).status(), 200);
  await page.getByText('No models queued for rdt drivers sync.').waitFor();
  // Removing an application takes its steps out of the sequences; undo puts both back.
  await page.goto(url + '/#/applications');
  await cell('Alpha').locator('[data-g="menu"]').click();
  await page.locator('.pop .item', { hasText: 'Remove' }).click();
  assert.ok(await page.isDisabled('#confirm-form [type="submit"]'), 'the sequences must be confirmed first');
  await page.check('#confirm-also');
  await page.click('#confirm-form [type="submit"]');
  await toast('Alpha removed').waitFor();
  const applications = async () => (await (await fetch(url + '/api/task-sequences/new', {headers})).json()).request.applications;
  assert.deepEqual(await applications(), [b.guid]);
  await toast('Alpha removed').getByText('Undo').click();
  await cell('Alpha').waitFor();
  assert.deepEqual(await applications(), [a.guid, b.guid]);
  // Several rows become one customer profile.
  await cell('Alpha').locator('[data-g="pick"]').click();
  await cell('Beta').locator('[data-g="pick"]').click();
  await page.getByText('2 selected').waitFor();
  await page.click('[data-action="app-bundle"]');
  await page.fill('#profile-form input[name="name"]', 'Bench');
  await page.click('#profile-form [type="submit"]');
  await cell('2 applications').waitFor();
  // Settings: only the edited line of the file changes.
  const rules = async () => (await (await fetch(url + '/api/settings/customsettings', {headers})).json()).content;
  const before = await rules();
  await page.goto(url + '/#/settings');
  await page.fill('[data-ini-key="JoinDomain"] input', 'lab.example');
  await page.click('[data-ini-key="SkipSummary"] input');
  await page.locator('#save-bar', { hasText: '2 unsaved changes' }).waitFor();
  await page.click('#save-all');
  await toast('Rules saved').waitFor();
  assert.equal(await rules(), before.replace('corp.example', 'lab.example').replace('SkipSummary=NO', 'SkipSummary=YES'));
  // Somebody else saves the file, and typing goes on during the own save: nothing of either is lost.
  const domain = '[data-ini-key="JoinDomain"] input';
  const save = async (status) => {
    const answer = page.waitForResponse(r => r.url().endsWith('/api/settings/customsettings') && r.request().method() === 'PUT');
    await page.click('#save-all');
    assert.equal((await answer).status(), status);
  };
  await page.fill(domain, 'mine.example');
  const theirs = (await rules()) + '[Other]\r\nUILanguage=de-DE\r\n';
  assert.equal((await fetch(url + '/api/settings/customsettings', {method: 'PUT', headers: {...headers, 'Content-Type': 'application/json'}, body: JSON.stringify({content: theirs})})).status, 204);
  await save(409);
  await toast('Somebody else changed CustomSettings.ini').waitFor();
  assert.equal(await rules(), theirs);
  // Both changed the same key: that takes a decision, not a rebase.
  assert.deepEqual(await page.evaluate(() => [rebaseIni('[A]\nx=1\ny=1\n', '[A]\nx=2\ny=1\n', '[A]\nx=3\ny=1\n'), rebaseIni('[A]\nx=1\ny=1\n', '[A]\nx=2\ny=1\n', '[A]\nx=1\ny=3\n')]), [null, '[A]\nx=2\ny=3\n']);
  await page.locator('#save-count', { hasText: '1 unsaved change' }).waitFor();
  await page.route('**/api/settings/customsettings', async route => {
    if (route.request().method() === 'PUT') await page.fill(domain, 'later.example');
    await route.continue();
  });
  await save(204);
  await page.unroute('**/api/settings/customsettings');
  assert.equal(await rules(), theirs.replace('lab.example', 'mine.example'));
  await page.locator('#save-list', { hasText: 'mine.example → later.example' }).waitFor();
  // Raw mode, and the simulator on the unsaved draft.
  await page.click('[data-ini-toggle="customsettings"][data-mode="raw"]');
  await page.fill('#customsettings-raw', '[Settings]\nPriority=Default\n[Default]\nOSDComputerName=LAB-%SerialNumber%\nAdminPassword=TopSecret99\n');
  await page.click('[data-ini-toggle="customsettings"][data-mode="guided"]');
  await page.locator('[data-ini-key="OSDComputerName"]').waitFor();
  assert.equal(await page.getAttribute('[data-ini-key="AdminPassword"] input', 'type'), 'password');
  await page.fill('#sim-serial', 'SN42');
  await page.click('[form="sim-form"]');
  await page.getByText('LAB-SN42').first().waitFor();
  assert.ok(!(await page.textContent('#sim-result')).includes('TopSecret99'));
  await page.click('[data-action="settings-discard"]');
  // A page that is still loading must not draw itself over the next one.
  await page.route('**/api/winget/versions', async route => { await new Promise(r => setTimeout(r, 400)); await route.continue().catch(() => {}); });
  await page.click('#tree a[href="#/dashboard"]');
  await page.click('#tree a[href="#/machines"]');
  await page.waitForTimeout(700);
  assert.equal(await page.locator('#kpis').count(), 0);
  await page.unroute('**/api/winget/versions');
  // Unsaved text in a record is not dropped by a link.
  await page.goto(url + '/#/applications');
  await cell('Beta').locator('[data-g="open"]').click();
  await page.fill('#app-record [name="publisher"]', 'Typed');
  const question = page.waitForEvent('dialog');
  page.once('dialog', dialog => dialog.dismiss());
  await page.click('#tree a[href="#/machines"]');
  assert.match((await question).message(), /Discard the changes/);
  await page.waitForFunction(() => location.hash === '#/applications');
  assert.equal(await page.inputValue('#app-record [name="publisher"]'), 'Typed');
  // Something else saved on the page leaves it alone too.
  await page.click('[data-action="app-new"]');
  await page.fill('#app-form [name="name"]', 'Gamma');
  await page.click('#app-form [type="submit"]');
  await cell('Gamma').waitFor();
  assert.equal(await page.inputValue('#app-record [name="publisher"]'), 'Typed');
  page.once('dialog', dialog => dialog.accept());
  await page.click('#tree a[href="#/machines"]');
  await page.locator('#app-record').waitFor({ state: 'detached' });
  // Autopilot page and machines CSV import.
  await page.goto(url + '/#/autopilot');
  await page.getByText('SN42.csv').waitFor();
  await page.goto(url + '/#/machines');
  await page.click('[data-action="machine-import"]');
  await page.fill('#imp-csv', 'ComputerName,SerialNumber\nPC-IMP,SN-IMP-1\n');
  const imported = page.waitForResponse(r => r.url().endsWith('/api/machines/import') && r.request().method() === 'POST');
  await page.click('#machine-import-form button[type="submit"]');
  assert.equal((await imported).status(), 200);
  await page.getByText('PC-IMP').waitFor();
  // Ctrl+K finds a machine and opens its record.
  await page.keyboard.press('Control+k');
  await page.fill('#palette-input', 'pc-imp');
  await page.locator('.option', { hasText: 'PC-IMP' }).waitFor();
  await page.keyboard.press('Enter');
  await page.locator('#machine-form').waitFor();
  await page.keyboard.press('Escape');
  // The admin can look at the console as a technician does.
  await page.click('#share-menu');
  await page.locator('.pop .item', { hasText: 'echnician' }).first().click();
  await page.locator('#share-menu', { hasText: 'Technician' }).waitFor();
  assert.equal(await page.locator('#tree a', { hasText: 'Settings' }).count(), 0);
  await page.click('#share-menu');
  await page.locator('.pop .item', { hasText: 'dmin' }).first().click();
  await page.locator('#share-menu', { hasText: 'Admin' }).waitFor();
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
  // A technician reads a sequence but cannot edit it.
  const context = await browser.newContext();
  const technician = await context.newPage();
  technician.on('pageerror', e => errors.push(e.message));
  technician.setDefaultTimeout(7500);
  await signIn(technician, techToken);
  await technician.goto(url + '/#/task-sequences/new');
  await technician.waitForFunction(() => document.querySelector('#ts-name')?.disabled && document.querySelector('#ts-xml')?.disabled);
  assert.ok(await technician.isHidden('[form="sequence-form"]'));
  // Switching records asks nothing: there is nothing a technician could have changed.
  let asked = 0;
  technician.on('dialog', dialog => { asked += 1; dialog.accept(); });
  await technician.goto(url + '/#/applications');
  for (const name of ['Beta', 'Bench']) {
    await technician.locator('#view .g tbody tr', { hasText: name }).first().locator('[data-g="open"]').click();
    await technician.locator('.record h2', { hasText: name }).waitFor();
  }
  assert.equal(asked, 0);
  await context.close();
  // Escape, or a click beside a dialog, must not throw away what somebody typed there.
  const answer = async (accept, act) => {
    const question = page.waitForEvent('dialog').then(async dialog => {
      const text = dialog.message();
      await (accept ? dialog.accept() : dialog.dismiss());
      return text;
    });
    await act();
    return question;
  };
  await page.goto(url + '/#/applications');
  await page.click('[data-action="app-new"]');
  const typed = page.locator('#app-form [name="name"]');
  await typed.fill('Typed');
  assert.match(await answer(false, () => page.keyboard.press('Escape')), /discard what you entered/);
  assert.match(await answer(false, () => page.mouse.click(5, 300)), /discard what you entered/);
  assert.equal(await typed.inputValue(), 'Typed');
  // Text that is marked up to a place beside the dialog is no click there.
  const box = await typed.boundingBox();
  await page.mouse.move(box.x + 40, box.y + 8);
  await page.mouse.down();
  await page.mouse.move(5, 300);
  await page.mouse.up();
  assert.equal(await typed.inputValue(), 'Typed');
  await answer(true, () => page.keyboard.press('Escape'));
  await page.locator('#app-form').waitFor({ state: 'detached' });
  // The frame follows what somebody else changed.
  const count = () => page.locator('#tree [data-nav="applications"] .mono').textContent().then(Number);
  const known = await count();
  await post('/api/applications', {name: 'Elsewhere', commandLine: 'setup.exe'});
  await page.evaluate(() => pollStatus());
  assert.equal(await count(), known + 1);
  // The good lines of a CSV file are in the list, although another line has to be corrected.
  await page.goto(url + '/#/machines');
  await page.click('[data-action="machine-import"]');
  await page.fill('#imp-csv', 'ComputerName,SerialNumber\nPC-GOOD,SN-GOOD\nPC-BAD,\n');
  await page.click('#machine-import-form button[type="submit"]');
  await page.locator('#imp-result .banner.warn').waitFor();
  await page.locator('#machine-list tbody tr', { hasText: 'PC-GOOD' }).waitFor();
  assert.match(await page.inputValue('#imp-csv'), /PC-BAD/);
  await page.keyboard.press('Escape');
  // A redraw does not go back to the row and the filters of the address.
  await page.goto(url + '/#/monitoring/a');
  await page.locator('.record').waitFor();
  await page.click('[data-chip="errors"]');
  await page.click('.record [data-g="close"]');
  await page.evaluate(() => render());
  assert.equal(await page.getAttribute('[data-chip="errors"]', 'aria-pressed'), 'true');
  assert.equal(await page.locator('.record').count(), 0);
  // A table leaves the console with times that a spreadsheet reads.
  await page.goto(url + '/#/history');
  await cell('PC-HIST').waitFor();
  assert.match(await page.evaluate(() => plainValue(historyColumns.find((col) => col.key === 'received'), finishSummaries[0])), /^20\d\d-\d\d-\d\d \d\d:\d\d$/);
  // The build uses saved settings only, and typing goes on while a save runs.
  await page.goto(url + '/#/boot-images');
  // The first time the server asks for Docker, which can take a while.
  await page.locator('#boot-form').waitFor({ timeout: 60000 });
  await page.check('#boot-form [name="slim"]');
  await page.click('[data-action="boot-build"]');
  await toast('Save the settings first').waitFor();
  await page.route('**/api/boot', async route => {
    if (route.request().method() === 'PUT') await page.uncheck('#boot-form [name="prompt"]');
    await route.continue();
  });
  await page.click('#boot-form [type="submit"]');
  await toast('The next build uses it').waitFor();
  assert.ok(!(await page.isChecked('#boot-form [name="prompt"]')), 'typed during the save');
  await page.unroute('**/api/boot');
  assert.match(await answer(true, () => page.click('#tree a[href="#/machines"]')), /Discard the changes/);
  // A short break of the connection does not end the view of a job.
  let broken = true;
  await page.route('**/api/tools/jobs/doctor', route => {
    if (!broken) return route.continue();
    broken = false;
    return route.abort();
  });
  await page.goto(url + '/#/check');
  await page.getByText('Not checked yet').waitFor({ timeout: 15000 });
  await page.unroute('**/api/tools/jobs/doctor');
  // A PC chooses what it reports. Nothing of it may become a part of a page, or keep a page from opening.
  const evil = '<img src=x onerror=alert(1)>';
  await post('/events', { uniqueID: 'evil', computerName: evil, messageID: '41014', severity: '3', stepName: evil, message: evil, model: evil,
    taskSequence: evil, macAddress: evil, errorSource: evil, errorCode: '5' }, reporter);
  const report = (id) => post('/events/summary', {
    summary: {
      UniqueId: id, ComputerName: evil, TaskSequence: evil, OperatingSystem: evil, Site: evil, Model: evil, Result: evil, Message: evil, ExitCode: 5,
      Started: evil, TimingBreakdown: evil, Warnings: evil, Errors: evil, ActiveSeconds: 60, ErrorSource: evil, ErrorCode: evil,
      Steps: [{ Name: evil, Group: evil, Status: 'failed', Seconds: 60, ExitCode: 5 }],
      Applications: [{ Name: evil, Status: 'failed' }],
      Compliance: [{ Check: evil, Result: 'failed', Wanted: evil, Found: evil }],
      Hardware: { Manufacturer: evil, Model: evil, SerialNumber: evil, SecureBoot: evil, Disks: [{ Model: evil, SizeGB: 1 }], Network: [{ Name: evil, Mac: evil }] },
    },
    log: `2026-12-24 10:00:00 [INFO] step: ${evil}\n2026-12-24 10:00:01 [ERROR] ${evil}\n`,
  }, reporter);
  const run = (await report('evil')).id;
  await report('evil2');
  await post('/events/summary', { summary: { UniqueId: 'odd', ComputerName: 'PC-ODD', Result: 'Success', Hardware: { Model: 'Odd', Disks: 'none', Network: [null] } }, log: '' }, reporter);
  for (let tries = 0; ; tries += 1) {
    if ((await (await fetch(url + '/api/statistics', {headers})).json()).failures.length > 1) break;
    assert.ok(tries < 50, 'the failures never reached the statistics');
    await delay(100);
  }
  // Every page of the console, in both roles and languages.
  const others = [`run/${run}`, 'monitoring/verified%3Aevil', 'task-sequences/new', 'task-sequences/new/steps', `applications/${encodeURIComponent(b.guid)}`];
  for (const key of [token, techToken]) {
    for (const language of ['en', 'de']) {
      const place = await browser.newContext();
      const visitor = await place.newPage();
      visitor.on('pageerror', e => errors.push(e.message));
      visitor.setDefaultTimeout(7500);
      await visitor.addInitScript(([key, language]) => {
        sessionStorage.setItem('rdt-token', key);
        localStorage.setItem('rdt-language', language);
      }, [key, language]);
      await visitor.goto(url);
      await visitor.locator('#share-menu span').waitFor();
      const pages = await visitor.evaluate(() => [...treeItems.filter((item) => item.page && allowed(item)).map((item) => item.page), ...(isAdmin() ? ['new-task-sequence', 'mdt-import'] : [])]);
      assert.ok(pages.length > 15);
      for (const path of [...pages, ...others]) {
        const name = `${key === token ? 'admin' : 'technician'} ${language} #/${path}`;
        await visitor.evaluate((hash) => { location.hash = hash; }, `#/${path}`);
        // The address of a drawn page is noted in the same moment as the old page goes.
        await visitor.waitForFunction((hash) => renderedHash.startsWith(hash) && document.querySelector('#view:not(:has(.skeleton))')?.textContent.trim(), `#/${path}`, { timeout: 60000 })
          .catch(() => { throw Error(`${name} stays empty`); });
        const found = await visitor.evaluate(() => ({ images: document.querySelectorAll('img[src="x"]').length, failed: document.querySelector('#view [data-action="retry"]')?.parentElement.textContent || '' }));
        assert.deepEqual({ ...found, errors }, { images: 0, failed: '', errors: [] }, name);
      }
      await visitor.evaluate(() => { location.hash = '#/hardware'; });
      await visitor.locator('#hardware-list', { hasText: 'PC-ODD' }).waitFor();
      await visitor.evaluate(() => { location.hash = '#/compliance'; });
      await visitor.locator('#compliance-list [data-g="open"]').first().click();
      await visitor.locator('#modal td', { hasText: evil }).first().waitFor();
      assert.equal(await visitor.locator('img[src="x"]').count(), 0);
      await visitor.keyboard.press('Escape');
      // Two kinds of failure together show both.
      await visitor.evaluate(() => { location.hash = '#/statistics'; });
      await visitor.click('[data-chip="step"]');
      await visitor.click('[data-chip="application"]');
      await visitor.locator('#failure-list tr[data-key]').first().waitFor();
      await place.close();
    }
  }
  // Malformed URL hash must not throw URIError.
  await page.goto(url + '/#/task-sequences/%E0%A4%A');
  await page.getByText('Task sequence', { exact: false }).first().waitFor();
  // Lock button clears token and prompts for authentication.
  await page.click('#share-menu');
  await page.locator('.pop .item', { hasText: 'Lock this browser' }).click();
  await page.locator('#token-form').waitFor();
  assert.ok(!(await page.textContent('body')).includes('PC1'));
  assert.equal(await page.evaluate(() => sessionStorage.getItem('rdt-token')), null);
  assert.deepEqual(errors, []);
  console.log('Selection order, delete guards, dialogs, modal focus, TPM, nested conditions, monitoring, grids, undo, settings, roles, hostile reports, every page and authentication passed.');
} finally {
  await browser?.close();
  if (server?.pid && server.exitCode === null) {
    const exited = once(server, 'exit');
    server.kill();
    await exited;
  }
  await rm(share, { recursive: true, force: true });
  await rm(kept, { recursive: true, force: true });
}
