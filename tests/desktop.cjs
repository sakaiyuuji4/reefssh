'use strict';
// Dedicated disposable application directory. The real HarborData directory
// and any WebView running outside that directory never participate.
const { chromium } = require('../.build/node_modules/playwright-core');
const { spawn } = require('node:child_process');
const { join } = require('node:path'),
  fs = require('node:fs'),
  assert = require('node:assert/strict');
const scratch = join(__dirname, '..', '.build');
const dir = fs.mkdtempSync(join(scratch, 'desktop-')),
  data = join(dir, 'HarborData'),
  cfg = join(data, 'connections.json');
for (const name of ['ReefSSH.exe', 'WebView2Loader.dll']) {
  const from = join(__dirname, '..', 'dist', name);
  if (name === 'ReefSSH.exe' || fs.existsSync(from)) fs.copyFileSync(from, join(dir, name));
}
console.log('Test workspace:', dir);
fs.mkdirSync(data, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const errors = [];
let browser, child, page, ssh;
const click = (q, options) => page.click(q, options),
  fill = (q, v) => page.fill(q, v);
const text = (q) => page.locator(q).innerText();
const wait = (f) => page.waitForFunction(f, null, { timeout: 8000 });
const shot = async (n) => {
  await sleep(140);
  await page.screenshot({ path: join(dir, n + '.png') });
};
async function start() {
  const file = join(data, 'WebView', 'EBWebView', 'DevToolsActivePort');
  if (fs.existsSync(file)) fs.unlinkSync(file);
  child = spawn(join(dir, 'ReefSSH.exe'), [], {
    cwd: dir,
    windowsHide: true,
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:
        '--remote-debugging-port=0 --remote-debugging-address=127.0.0.1',
    },
  });
  for (let i = 0; i < 95; i++) {
    await sleep(150);
    if (!fs.existsSync(file)) continue;
    const port = Number(fs.readFileSync(file, 'utf8').split('\n')[0]);
    if (!port) continue;
    try {
      browser = await chromium.connectOverCDP('http://127.0.0.1:' + port, { timeout: 1600 });
      break;
    } catch {}
  }
  assert(browser);
  page = browser.contexts()[0].pages()[0];
  page.setDefaultTimeout(4300);
  page.on('pageerror', (e) => {
    errors.push(e.message);
    console.error(e.stack);
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await sleep(500);
  await wait(
    () => document.querySelector('#desktop.landing') && !document.querySelector('#dialog').open,
  );
  assert.equal(await page.evaluate(() => sessions.size), 0);
}
async function stop() {
  if (page) await page.evaluate(() => window.ipc.postMessage('quit')).catch(() => {});
  await browser?.close().catch(() => {});
  browser = null;
  page = null;
  await sleep(600);
  if (child?.exitCode === null) child.kill();
}
async function main() {
  const folder = 'ssh-test-' + process.pid + '-' + Date.now();
  fs.mkdirSync(join(scratch, folder));
  ssh = spawn(process.execPath, [join(__dirname, 'fixture.cjs'), folder], {
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  const ep = JSON.parse(await new Promise((r) => ssh.stdout.once('data', r)));
  fs.unlinkSync(join(scratch, folder, 'dev.key'));
  fs.rmdirSync(join(scratch, folder));
  fs.writeFileSync(cfg, '{}');
  await start();
  await shot('empty');
  await click('#quickNew');
  await fill('#host', '127.0.0.1');
  await fill('#user', 'dev');
  await fill('#port', String(ep.port));
  await fill('#alias', '开发服务器');
  await fill('#secret', 'local-test-42');
  await click('#confirm');
  await page.locator('.fingerprint').waitFor();
  assert((await text('.fingerprint')).includes(ep.fingerprint));
  await click('#confirm');
  await wait(() => active?.phase === 'ready' && active.data && active.path);
  await shot('connected');
  console.log('OK landing, login, key, shell and SFTP');
  await click('[data-pane=processes]');
  await click('#results [data-sort=state]', { button: 'right' });
  await shot('columns');
  await click('#hideColumn');
  assert.equal(await page.locator('#results [data-sort=state]').count(), 0);
  await click('#chooseColumns');
  for (const key of ['cmdline', 'nice', 'uid', 'threads', 'ppid', 'processor', 'priority'])
    await page.check('#columnMenu input[value="' + key + '"]');
  await click('#finishColumns');
  await wait(() => active.processFrame?.detailed);
  assert(
    await page.evaluate(
      () =>
        document.getElementById('results').scrollWidth > document.getElementById('results').clientWidth,
    ),
  );
  await page.evaluate(() => ($('results').scrollLeft = 9999));
  await sleep(2100);
  assert(await page.evaluate(() => $('results').scrollLeft > 150));
  assert.equal(await text('#results [data-pid="4316"] .pc-nice'), '-5');
  assert(!/fixture-only|unrelated-reused/.test(await text('#results')));
  await click('#results [data-sort=threads]');
  await click('#results [data-pid="4316"] .pc-threads');
  await wait(() => taskView?.data?.detailed);
  assert((await text('#taskLine')).includes('/srv/apps/api'));
  assert.equal((await text('#taskLine')).includes('fixture-only-token'), false);
  console.log('OK process columns, horizontal scroll, active process, redaction');
  await fill('#taskNote', '运'.repeat(49) + '🖥' + 'X');
  assert.equal(await page.inputValue('#taskNote'), '运'.repeat(49) + '🖥');
  await page.press('#taskNote', 'Enter');
  await wait(() => [...processNotes.values()].some((v) => [...v].length === 50));
  await fill('#taskNote', '订单服务 · 对外 API');
  await click('#taskSave');
  await wait(() => [...processNotes.values()].includes('订单服务 · 对外 API'));
  await click('#taskList [data-pid="7401"] .pc-note');
  await fill('#taskNote', '业务主库');
  await click('#taskList [data-pid="1442"]');
  await wait(() => [...processNotes.values()].includes('业务主库'));
  await fill('#taskNote', '定时报表');
  await page.press('#taskNote', 'Control+s');
  await click('#taskList [data-pid="4316"]');
  await click('#taskPause');
  await click('#taskList [data-sort=rss]');
  await fill('#taskSearch', '订单服务');
  assert.equal(await page.locator('#taskList [data-pid]').count(), 1);
  await fill('#taskSearch', '');
  await click('#taskPause');
  await click('#taskExpand');
  await click('#taskExpand');
  await click('#taskColumns');
  await page.check('#columnMenu input[value="uid"]');
  await click('#resetColumns');
  await click('#finishColumns');
  await page.mouse.move(120, 100);
  await sleep(3600);
  await shot('tasks');
  await page.setViewportSize({ width: 910, height: 620 });
  await shot('small');
  await click('#taskClose');
  await click('#chooseColumns');
  await click('#resetColumns');
  await click('#finishColumns');
  await wait(() => !active.collectArgs && !active.processFrame && !active.data.detailed);
  await page.setViewportSize({ width: 1440, height: 900 });
  await click('#allProcs');
  await wait(() => taskView?.data.detailed);
  await click('#taskList [data-pid="4316"]');
  assert.equal(await page.inputValue('#taskNote'), '订单服务 · 对外 API');
  await page.keyboard.press('Escape');
  await wait(() => !taskView && !active.collectArgs);
  console.log('OK note limit, save, auto save, pause, filter, restore and close');
  await fill('#cmd', 'pwd');
  await page.press('#cmd', 'Enter');
  await click('[data-pane=commands]');
  await click('.cmdRow [data-action=run]');
  await click('.cmdRow [data-action=save]');
  assert.equal(await page.inputValue('#groupCommands'), 'pwd');
  await fill('#groupName', '检查服务状态');
  await click('#useFilePath');
  assert.equal(await page.inputValue('#groupDir'), '/home/dev');
  await fill('#groupCommands', 'pwd\nls -lah');
  await click('#confirm');
  await page.locator('.cmdGroupRow').waitFor();
  await click('.cmdGroupRow [data-action=run]');
  await click('#cmdNewGroup');
  await fill('#groupName', '查看日志');
  await fill('#groupDir', 'relative');
  await fill('#groupCommands', 'ls -lah\ndf -h');
  await click('#confirm');
  assert.match(await text('#dialogError'), /目录/);
  await fill('#groupDir', '/var/log');
  await click('#confirm');
  await wait(() => groupsFor(active).length === 2);
  await click('#cmdNewGroup');
  await shot('editor');
  await click('#cancel');
  await click('.cmdGroupRow[data-index="0"] [data-action=run]');
  for (const cmd of ['clear', 'uname -a', 'whoami', 'pwd', 'ls -lah', 'cat note.txt']) {
    await fill('#cmd', cmd);
    await page.press('#cmd', 'Enter');
  }
  await page.mouse.move(120, 80);
  await sleep(3600);
  await shot('groups');
  await click('#addComponent');
  await shot('picker');
  await click('[data-add="extra-pm"]');
  await wait(() => active.toolViews?.pm2?.items?.length || active.toolViews?.pm2?.error);
  if (await page.locator('#componentAlert').isVisible()) throw Error(await text('#componentAlert'));
  await shot('pm');
  await fill('#componentQuery', 'api');
  assert.equal(await page.locator('.toolRow').count(), 1);
  await click('.toolRow [data-action=stop]');
  assert.match(await text('#dialog'), /127.0.0.1/);
  await click('#cancel');
  await click('.toolRow [data-action=stop]');
  await click('#confirm');
  await click('.toolRow [data-action=start]');
  await click('#confirm');
  await page.locator('.toolRow [data-action=stop]').waitFor();
  await fill('#componentQuery', '');
  await click('#addComponent');
  await click('[data-add="extra-docker"]');
  await wait(() => active.toolViews?.docker?.items?.length || active.toolViews?.docker?.error);
  if (await page.locator('#componentAlert').isVisible()) throw Error(await text('#componentAlert'));
  await sleep(3500);
  await shot('docker');
  await fill('#componentQuery', 'web');
  await click('.toolRow [data-action=restart]');
  await click('#confirm');
  await wait(() => active.toolViews.docker.busy === '');
  assert(!(await page.locator('#componentAlert').isVisible()));
  await click('#componentRefresh');
  await wait(() => active.toolViews.docker.busy === '');
  await click('[data-pane="extra-pm"]');
  await click('#addComponent');
  await click('[data-remove="extra-pm"]');
  assert.equal(await page.locator('[data-pane="extra-pm"]').count(), 0);
  assert.equal(await page.evaluate(() => active.pane), 'files');
  await sleep(3600);
  await shot('files');
  await page.locator('#listing [data-index]').filter({ hasText: '资料' }).first().dblclick();
  await wait(() => active.path === '/home/dev/资料');
  await page.locator('#listing [data-index]').filter({ hasText: '中文 文件.txt' }).first().dblclick();
  await fill('#editText', '中文文本通过 SFTP 编辑');
  await click('#save');
  await wait(() => $('editorInfo').textContent.includes('已保存'));
  await click('#close');
  console.log('OK SFTP Unicode folder, download and save');
  console.log('OK PM2/Docker picker, confirmation, cancel, stop/start/restart on fake SSH, remove');
  await click('[data-pane=processes]');
  await click('#chooseColumns');
  await page.check('#columnMenu input[value="nice"]');
  await click('#finishColumns');
  await page.evaluate(() => closeSession(active));
  await click('#confirm');
  await page.locator('#quickRows tr').waitFor();
  assert.match(await text('#quickRows'), /开发服务器/);
  await click('#quickRows tr');
  assert.equal(await page.inputValue('#secret'), '');
  await click('#cancel');
  console.log('OK history, command groups, path, UI validation, last tab closed, quick connect');
  await stop();
  const json = JSON.parse(fs.readFileSync(cfg, 'utf8'));
  assert(!/local-test-42|--token|fixture-only-|server.js/.test(JSON.stringify(json)));
  assert.equal(Object.keys(json.notes).length, 3);
  assert(json.options.processColumns.includes('nice'));
  json.profiles.push(
    { name: '应用测试机', user: 'deploy', port: 22, host: '192.0.2.35', keyPath: '' },
    { name: '数据服务', user: 'ops', port: 22, host: '192.0.2.48', keyPath: '' },
  );
  fs.writeFileSync(cfg, JSON.stringify(json));
  await start();
  assert.equal(await page.locator('#quickRows tr').count(), 3);
  await shot('home');
  await click('#quickRows tr:first-child');
  await fill('#secret', 'local-test-42');
  await click('#confirm');
  await wait(() => active?.phase === 'ready' && active.data);
  assert.equal(await page.locator('[data-pane="extra-docker"]').count(), 1);
  assert.equal(await page.locator('[data-pane="extra-pm"]').count(), 0);
  await click('[data-pane=commands]');
  await click('#cmdGroupsTab');
  assert.equal(await page.locator('.cmdGroupRow').count(), 2);
  await click('.cmdGroupRow[data-index="1"] [data-action=delete]');
  await click('#confirm');
  await wait(() => groupsFor(active).length === 1);
  await click('[data-pane=processes]');
  assert.equal(await page.locator('#results [data-sort=nice]').count(), 1);
  await click('#results [data-pid="4316"] .pc-note');
  assert.equal(await page.inputValue('#taskNote'), '订单服务 · 对外 API');
  await fill('#taskNote', '');
  await click('#taskSave');
  await wait(() => processNotes.size === 2);
  await page.selectOption('#taskState', 'R');
  await fill('#taskNote', '正在编辑');
  await page.evaluate(() => {
    taskView.paused = true;
    const modified = structuredClone(taskView.data);
    modified.processes = modified.processes.map((p) => ({ ...p, state: p.pid === 4316 ? 'S' : 'R' }));
    taskView.data = modified;
    taskView.render(false);
  });
  assert.equal(await page.inputValue('#taskNote'), '正在编辑');
  assert.equal(await page.evaluate(() => taskView.current.p.pid), 4316);
  await page.evaluate(() => {
    const data = taskView.data;
    data.processes = Array.from({ length: 12000 }, (_, i) => ({
      ...data.processes[0],
      pid: i + 20000,
      state: 'R',
    }));
    taskView.render(false);
    $('taskList').scrollTop = 9999999;
  });
  await page.locator('#taskList [data-pid="31999"]').waitFor();
  assert((await page.locator('#taskList [data-pid]').count()) < 80);
  console.log('OK filtered process note focus and 12,000-row virtual scrolling');
  await click('#taskClose');
  console.log('OK restart, profile storage, group and note reload/delete, persisted columns');
  assert.deepEqual(errors, []);
}
main()
  .catch(async (e) => {
    console.error(e);
    if (page) await shot('failed').catch(() => {});
    process.exitCode = 1;
  })
  .finally(async () => {
    await stop();
    ssh?.stdin.end();
  });
