'use strict';
// Dedicated disposable application directory. The real HarborData directory
// and any WebView running outside that directory never participate.
const { chromium } = require('../.build/node_modules/playwright-core');
const { spawn, execFile } = require('node:child_process');
const runFile = require('node:util').promisify(execFile);
const { join, toNamespacedPath } = require('node:path'),
  fs = require('node:fs'),
  assert = require('node:assert/strict');
const scratch = join(__dirname, '..', '.build');
const dir = fs.mkdtempSync(join(scratch, 'desktop-')),
  data = join(dir, 'HarborData'),
  downloads = join(dir, 'downloads'),
  cfg = join(data, 'connections.json');
for (const name of ['ReefSSH.exe', 'WebView2Loader.dll']) {
  const from = join(__dirname, '..', 'dist', name);
  if (name === 'ReefSSH.exe' || fs.existsSync(from)) fs.copyFileSync(from, join(dir, name));
}
console.log('Test workspace:', dir);
fs.mkdirSync(data, { recursive: true });
fs.mkdirSync(downloads);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const errors = [];
let browser, child, page, ssh, initialSize;
const click = (q, options) => page.click(q, options),
  fill = (q, v) => page.fill(q, v);
const text = (q) => page.locator(q).innerText();
const wait = (f) => page.waitForFunction(f, null, { timeout: 8000 });
const shot = async (n) => {
  await sleep(140);
  await page.screenshot({ path: join(dir, n + '.png') });
};
// Read the native frame of this disposable process only. The WebView's
// viewport excludes window chrome and can be emulated independently by CDP.
async function nativeSize() {
  const script = `
    $ErrorActionPreference = 'Stop'
    Add-Type -AssemblyName UIAutomationClient
    $owner = Get-Process -Id ${child.pid}
    if ($owner.Path -ne $env:REEFSSH_TEST_EXE) { throw 'Unexpected test executable' }
    # UI Automation can briefly report an empty rectangle during a redraw.
    # Retry only unavailable measurements, never a valid but changed size.
    for ($i = 0; $i -lt 40; $i++) {
      if ($i) { Start-Sleep -Milliseconds 100 }
      $owner.Refresh()
      if ($owner.HasExited) { throw 'Test process exited' }
      $handle = $owner.MainWindowHandle
      if ($handle -eq [IntPtr]::Zero) { continue }
      try {
        $window = [System.Windows.Automation.AutomationElement]::FromHandle($handle).Current
        if ($window.ProcessId -ne $owner.Id) { throw 'Unexpected window owner' }
        $bounds = $window.BoundingRectangle
      } catch [System.Windows.Automation.ElementNotAvailableException] { continue }
      if ($bounds.Width -gt 0 -and $bounds.Height -gt 0) {
        "$($bounds.Width)x$($bounds.Height)"
        return
      }
    }
    throw 'Invalid test window bounds after 40 attempts'`;
  const shell = join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const { stdout } = await runFile(shell, ['-NoProfile', '-NonInteractive', '-Command', script], {
    windowsHide: true, encoding: 'utf8', timeout: 12000,
    env: { ...process.env, REEFSSH_TEST_EXE: join(dir, 'ReefSSH.exe') },
  });
  return stdout.trim();
}
async function checkSize(step) {
  assert.equal(await nativeSize(), initialSize, 'Desktop window resized during ' + step);
  assert.deepEqual(await page.evaluate(() => window.testResizes), [], 'WebView resized during ' + step);
}
async function checkFlyout(selector) {
  await page.locator(selector).waitFor();
  assert.equal(await page.locator('#dialog[open], dialog:modal').count(), 0);
  assert.equal(await page.locator('#quickPicker:visible, #componentPanel:visible, #transferPanel:visible').count(), 1);
  await page.waitForFunction((selector) => {
    const bounds = (q) => document.querySelector(q).getBoundingClientRect();
    const panel = bounds(selector);
    if (selector === '#quickPicker') {
      const folder = bounds('#manage');
      return Math.abs(panel.left - folder.left) <= 12 && panel.top >= folder.bottom &&
        panel.top <= folder.bottom + 24 && panel.right <= innerWidth && panel.bottom <= innerHeight;
    }
    // The terminal ends above the file pane, even with the bottom pane enlarged.
    const terminal = bounds('#terminal');
    const command = bounds('#cmdBar');
    return panel.left >= terminal.left && panel.top >= terminal.top &&
      panel.right <= terminal.right && panel.right >= terminal.right - 24 &&
      panel.bottom <= terminal.bottom && panel.bottom >= terminal.bottom - 80 &&
      (panel.bottom <= command.top || panel.left >= command.right);
  }, selector);
}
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
  await sleep(500);
  await wait(
    () => document.querySelector('#desktop.landing') && !document.querySelector('#dialog').open,
  );
  assert.equal(await page.evaluate(() => sessions.size), 0);
  initialSize = await nativeSize();
  await page.evaluate(() => {
    // Also catch a temporary resize that is undone between native checks.
    const dimensions = () => [outerWidth, outerHeight, innerWidth, innerHeight].join('x');
    const initial = dimensions();
    window.testResizes = [];
    window.addEventListener('resize', () => {
      const size = dimensions();
      if (size !== initial) window.testResizes.push({ initial, size });
    });
  });
}
async function stop() {
  if (page) await page.evaluate(() => window.ipc.postMessage('quit')).catch(() => {});
  await browser?.close().catch(() => {});
  browser = null;
  page = null;
  await sleep(600);
  if (child?.exitCode === null) child.kill();
}
const quickRows = () => page.locator('#quickRows tr, #welcome .quickRow');
const tabs = () => page.locator('#tabs .tab');
const currentStart = () => page.locator('#tabs .tab.current[data-start]');
const currentIndex = () => tabs().evaluateAll((list) => list.findIndex((tab) => tab.classList.contains('current')));
// Never select by index: editing may reorder the saved servers.
const loopbackRow = () => quickRows().filter({ hasText: '127.0.0.1' });
async function renameLoopback(port, original, updated) {
  const row = loopbackRow();
  await row.filter({ hasText: original }).waitFor();
  const count = await quickRows().count();
  await row.click({ button: 'right' });
  await click('#quickEdit');
  const fields = { alias: original, host: '127.0.0.1', user: 'dev', port: String(port), auth: 'pw', keyPath: '' };
  for (const [id, value] of Object.entries(fields))
    assert.equal(await page.inputValue('#' + id), value, 'Incorrect saved field: ' + id);
  assert.equal(await page.locator('#secret, #dialog input[type=password]').count(), 0);
  assert.equal(await page.evaluate(() => sessions.size), 0);
  await fill('#alias', updated);
  await click('#confirm');
  await page.locator('#dialog').waitFor({ state: 'hidden' });
  await row.filter({ hasText: updated }).waitFor();
  assert.equal(await quickRows().count(), count, 'Editing created a duplicate server');
  assert(await page.evaluate(() => !active && sessions.size === 0), 'Editing started a session');
}
async function quickConnect(alias) {
  const count = await tabs().count();
  const existing = await page.evaluate(() => sessions.size);
  await currentStart().waitFor();
  const index = await currentIndex();
  await loopbackRow().click();
  await page.locator('#secret').waitFor();
  assert.equal(await tabs().count(), count, 'Quick connect must replace the start tab');
  assert.equal(await currentStart().count(), 0);
  assert.equal(await currentIndex(), index);
  assert.equal(await page.evaluate(() => sessions.size), existing + 1);
  assert(await page.evaluate(() => active?.phase === 'waiting'));
  assert((await text('#tabs .tab.current')).includes(alias));
  assert.equal(await page.inputValue('#secret'), '');
  assert.equal(await page.locator('#alias, #host, #user, #port, #auth, #keyPath').count(), 0);
  assert(await page.isVisible('#confirm'));
}
async function testEmptyTabs() {
  const first = await currentStart().getAttribute('data-start');
  await click('#plus');
  assert.equal(await tabs().count(), 2);
  assert.notEqual(await currentStart().getAttribute('data-start'), first);
  assert(await page.isVisible('#quickEmpty'));
  assert.equal(await page.evaluate(() => sessions.size), 0);
  await currentStart().locator('button').click();
  assert.equal(await tabs().count(), 1);
  assert.equal(await currentStart().getAttribute('data-start'), first);
}
async function closeIdleSession() {
  const id = await page.evaluate(() => active.id);
  await click('#tabs .tab.current button');
  assert.equal(await page.locator('#dialog[open]').count(), 0, 'Idle session requested confirmation');
  await page.waitForFunction((id) => !sessions.has(id), id);
}
async function cancelBusyClose() {
  const id = await page.evaluate(() => active.id);
  await click('#tabs .tab.current button');
  await page.locator('#dialog[open] #confirm').waitFor();
  await click('#cancel');
  await page.locator('#dialog').waitFor({ state: 'hidden' });
  assert(await page.evaluate((id) => active?.id === id && active.phase === 'ready', id));
}
function expectReply(marker) {
  // Match the fixture's reply as a whole xterm line, never the typed
  // command or its history entry. Include scrollback on short displays.
  return page.waitForFunction((expected) => {
    const buffer = active.term.buffer.active;
    const cursor = buffer.baseY + buffer.cursorY;
    for (let i = cursor; i >= Math.max(0, cursor - 3); i--)
      if (buffer.getLine(i)?.translateToString(true) === expected) return true;
    return false;
  }, marker, { timeout: 3000 });
}
async function testTerminalTabs() {
  const marker = 'tab-' + process.pid;
  await fill('#cmd', ' echo ' + marker);
  await page.press('#cmd', 'Enter');
  await expectReply(marker);
  const original = await page.evaluateHandle(() => ({ session: active, term: active.term }));
  try {
    const picker = page.locator('#quickPicker');
    await click('#manage');
    await checkFlyout('#quickPicker');
    assert.equal(await page.locator('#hosts [data-id]').count(), 3);
    await shot('host-picker');
    await click('#manage');
    await picker.waitFor({ state: 'hidden' });
    assert.equal(await tabs().count(), 1);
    await click('#plus');
    await loopbackRow().waitFor();
    assert.equal(await tabs().count(), 2);
    await shot('second-page');
    await quickConnect('开发服务器');
    await click('#cancel');
    await currentStart().waitFor();
    assert.equal(await tabs().count(), 2);
    assert.equal(await page.evaluate(() => sessions.size), 1);
    await quickConnect('开发服务器');
    await fill('#secret', 'local-test-42');
    await click('#confirm');
    await wait(() => sessions.size === 2 && [...sessions.values()].every((s) => s.phase === 'ready'));
    assert.equal(await tabs().count(), 2);
    assert(await page.evaluate(({ session }) => active !== session && sessions.get(session.id) === session, original));
    await closeIdleSession();
    await wait(() => sessions.size === 1 && active?.phase === 'ready');
    assert.equal(await tabs().count(), 1);
    assert(await page.evaluate(({ session, term }) => active === session && active.term === term, original));
    await expectReply(marker);
    console.log('OK non-modal quick picker, start tab replacement, cancel and second login preserve first terminal');
  } finally {
    await original.dispose();
  }
}
async function testBusyTerminal() {
  // This 512 KiB download lasts at least 8 s at 64 KiB/s. A terminal that
  // waits for the entire transfer would fail well before it can answer.
  const marker = 'pty-' + process.pid;
  const { key, done } = await page.evaluate(() => {
    const task = [...active.transferTasks.values()].find((t) => t.name === 'paced.bin');
    return { key: task.key, done: task.done };
  });
  await cancelBusyClose();
  assert.equal(await page.evaluate((key) => active.transferTasks.get(key)?.state, key), 'working');
  const frame = await page.evaluateHandle(() => active.data);
  try {
    await fill('#cmd', ' echo ' + marker);
    const start = performance.now();
    await page.press('#cmd', 'Enter');
    await expectReply(marker);
    const ms = Math.round(performance.now() - start);
    assert(ms <= 3000, 'Slow loopback terminal response during download: ' + ms + ' ms');
    await page.waitForFunction(({ previous, key, done }) => {
      const task = active.transferTasks.get(key);
      return active.data && active.data !== previous && task?.state === 'working' &&
        task.done > done && task.done < task.total;
    }, { previous: frame, key, done }, { timeout: 4500 });
    console.log('OK cancelled close kept download active, terminal replied in ' + ms + ' ms and monitor refreshed');
  } finally {
    await frame.dispose();
  }
}
const fileRow = (name) =>
  page.locator('#listing [data-index]').filter({
    has: page.getByTitle(name, { exact: true }),
  });
async function testFileMoves() {
  const tree = (name) => page.locator(`#tree button[title="/home/dev/${name}"]`);
  const source = fileRow('app.toml');
  const scripts = tree('scripts');
  await source.waitFor();
  await scripts.waitFor();
  assert(await scripts.evaluate((el) => el.classList.contains('unloaded')));
  assert.equal(await scripts.getAttribute('aria-expanded'), null);
  const labelColor = () => scripts.locator('label').evaluate((el) => getComputedStyle(el).color);
  const unloadedColor = await labelColor();

  // Observe only move requests, forwarding them through the real IPC bridge.
  const probe = await page.evaluateHandle(() => {
    const original = bridge;
    let count = 0;
    bridge = (op, data) => {
      if (op === 'move') count++;
      return original(op, data);
    };
    return { count: () => count, restore: () => { bridge = original; } };
  });
  const moves = () => probe.evaluate((p) => p.count());
  async function dragTo(target, folder) {
    const before = await moves();
    await target.evaluate((el) => el.scrollIntoView({ block: 'center', inline: 'nearest' }));
    await source.scrollIntoViewIfNeeded();
    const point = (locator) => locator.evaluate((el) => {
      const { x, y, width, height } = el.getBoundingClientRect();
      const p = { x: x + Math.min(80, width / 2), y: y + height / 2 };
      if (!el.contains(document.elementFromPoint(p.x, p.y))) throw Error('Drag target is obscured');
      return p;
    });
    const from = await point(source), to = await point(target);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    try {
      await page.mouse.move(to.x, to.y, { steps: 12 });
      // Highlighting runs on the next animation frame, after pointermove.
      await target.and(page.locator('.move-over')).waitFor();
    } finally {
      await page.mouse.up();
    }
    await page.locator('#dialog[open] #confirm').waitFor();
    assert.equal(await text('#confirm'), '移动');
    const prompt = await text('#dialog');
    assert(prompt.includes('app.toml') && prompt.includes('/home/dev/' + folder));
    assert.equal(await moves(), before, 'Move sent before confirmation');
    assert.equal(await page.locator('.move-over').count(), 0);
  }
  try {
    await dragTo(fileRow('scripts'), 'scripts');
    await click('#cancel');
    assert.equal(await moves(), 0);
    assert(await source.isVisible());

    await dragTo(tree('logs'), 'logs');
    await click('#confirm');
    await wait(() => $('dialogError')?.textContent.includes('同名'));
    assert.equal(await moves(), 1);
    await click('#cancel');
    assert(await source.isVisible());

    await dragTo(scripts, 'scripts');
    await click('#confirm');
    await page.locator('#dialog').waitFor({ state: 'hidden' });
    await wait(() => active.path === '/home/dev' && !active.entries.some((e) => e.name === 'app.toml'));
    assert.equal(await moves(), 2);
    await scripts.locator('label').click();
    await wait(() => active.path === '/home/dev/scripts');
    await source.waitFor();
    // A directory containing only files is loaded but has no disclosure arrow.
    assert.equal(await scripts.getAttribute('aria-expanded'), null);
    await click('#home');
    await wait(() => active.path === '/home/dev');
    assert(!(await scripts.evaluate((el) => el.classList.contains('unloaded'))));
    assert.notEqual(await labelColor(), unloadedColor);
  } finally {
    await probe.evaluate((p) => p.restore());
    await probe.dispose();
  }

  const projects = tree('Projects');
  await projects.locator('label').click();
  await wait(() => active.path === '/home/dev/Projects');
  const arrow = projects.locator('svg.ico:first-child');
  await tree('Projects/demo').waitFor();
  await arrow.click();
  assert.equal(await projects.getAttribute('aria-expanded'), 'false');
  assert.equal(await tree('Projects/demo').count(), 0);
  await arrow.click();
  await tree('Projects/demo').waitFor();
  assert.equal(await projects.getAttribute('aria-expanded'), 'true');
  await click('#home');
  await wait(() => active.path === '/home/dev');
  console.log('OK directory read state, tree arrows, drag confirmation, cancel, conflict and move');
}
async function testFileChanges() {
  // Only operate inside the disposable folder populated by testFileMoves.
  const folder = page.locator('#tree button[title="/home/dev/scripts"]');
  await folder.locator('label').click();
  await wait(() => active.path === '/home/dev/scripts');
  const file = fileRow('app.toml');
  const otherRead = '#permissionGrid input[data-bit="4"]';
  async function permissions(expected) {
    await file.click({ button: 'right' });
    await page.locator('#popover > button').filter({ hasText: '文件权限' }).click();
    await page.locator('#permissionMode:enabled').waitFor();
    assert.equal(await page.inputValue('#permissionMode'), expected);
    assert.equal(await page.locator('#permissionGrid input[type=checkbox]').count(), 9);
    assert(await page.isDisabled('#confirm'));
  }
  await permissions('644');
  assert(await page.isChecked(otherRead));
  await fill('#permissionMode', '888');
  assert(await page.isDisabled('#confirm'));
  await fill('#permissionMode', '644');
  await page.uncheck(otherRead);
  assert.equal(await page.inputValue('#permissionMode'), '640');
  assert.equal(await text('#permissionBits'), 'rw-r-----');
  await click('#confirm');
  await wait(() => active.entries.some((e) => e.name === 'app.toml' && e.mode === '-rw-r-----'));
  await permissions('640');
  assert(!(await page.isChecked(otherRead)));
  await click('#cancel');

  async function create(target, action, field, name) {
    await target.click({ button: 'right' });
    await click('#popover > button[aria-haspopup="true"]');
    await click(`#popover .fileSubmenu [data-create="${action}"]`);
    await fill(field, name);
    await click('#confirm');
    await page.locator('#dialog').waitFor({ state: 'hidden' });
    await fileRow(name).waitFor();
  }
  await create(folder, 'mkdir', '#folderName', '新建 目录');
  await page.locator('#tree button[title="/home/dev/scripts/新建 目录"]').waitFor();
  await create(file, 'createFile', '#newName', 'draft.txt');
  assert(await page.evaluate(() => active.entries.some((e) => e.name === 'draft.txt' && !e.dir && e.size === 0)));

  const inline = page.locator('#listing input.inlineRename');
  const label = (name) => fileRow(name).locator('.fileName');
  await label('draft.txt').click();
  await page.keyboard.press('F2');
  assert.equal(await inline.inputValue(), 'draft.txt');
  await inline.fill('cancelled.txt');
  await inline.press('Escape');
  assert(await label('draft.txt').isVisible());
  await page.keyboard.press('F2');
  await inline.fill('keyboard.txt');
  await inline.press('Enter');
  await label('keyboard.txt').waitFor();
  assert.equal(await fileRow('draft.txt').count(), 0);

  // Separate the clicks by more than the shell's 500 ms double-click guard.
  await page.press('#listing', 'Escape');
  await label('keyboard.txt').click();
  await sleep(650);
  await label('keyboard.txt').click();
  assert.equal(await inline.inputValue(), 'keyboard.txt');
  await inline.fill('慢点 改名.txt');
  await inline.press('Enter');
  await label('慢点 改名.txt').waitFor();
  assert.equal(await fileRow('keyboard.txt').count(), 0);
  await click('#home');
  await wait(() => active.path === '/home/dev');
  console.log('OK read/write permissions, context menu creation, F2, cancel and slow-click rename');
}
async function testFilePreview() {
  const lines = page.locator('#previewText .preview-line');
  const expectRange = async (first, last) => {
    const expected = Array.from({ length: last - first + 1 }, (_, i) => 'line ' + (first + i));
    await page.waitForFunction((values) => {
      const rows = document.querySelectorAll('#previewText .preview-line');
      return rows.length === values.length && values.every((value, i) => rows[i].textContent === value);
    }, expected, { timeout: 8000 });
    assert.deepEqual(await lines.allTextContents(), expected);
  };
  const scroll = async (delta) => {
    await page.locator('#previewScroll').hover();
    await page.mouse.wheel(0, delta);
  };
  // The loopback fixture denies writes to this 12,345-line file. Its final
  // newline must not turn into a phantom row at the end of the preview.
  await fill('#fileQuery', 'foo.txt');
  await fileRow('foo.txt').click({ button: 'right' });
  await page.locator('#popover > button').filter({ hasText: '预览' }).click();
  await expectRange(1, 10);
  assert(await page.locator('#previewText').evaluate((el) => !el.isContentEditable));
  await click('#previewTail');
  await expectRange(12336, 12345);
  await scroll(-600);
  await expectRange(12326, 12345);
  await click('#previewHead');
  await expectRange(1, 10);
  await scroll(600);
  await expectRange(1, 20);
  await click('#previewLive');
  await expectRange(12326, 12345);
  // Only the in-memory fixture changes the file, outside the client session.
  ssh.stdin.write('append\n');
  await expectRange(12326, 12347);
  await click('#close');
  await page.locator('#dialog').waitFor({ state: 'hidden' });
  await fill('#fileQuery', '');
  console.log('OK read-only preview, head/tail pagination and live append from last 20 lines');
}
async function testPanelSwitching() {
  const picker = page.locator('#componentPanel');
  await click('#addComponent');
  await checkFlyout('#componentPanel');
  await picker.locator('#choosePlugins').waitFor();
  assert.equal(await page.locator('.componentChoice').count(), 0);
  await shot('picker');
  await click('#addComponent');
  await picker.waitFor({ state: 'hidden' });
  await click('#addComponent');
  await click('#grow');
  await checkFlyout('#componentPanel');
  await click('#transfers');
  await checkFlyout('#transferPanel');
  await click('#grow');
  await checkFlyout('#transferPanel');
  await click('#manage');
  await checkFlyout('#quickPicker');
  await click('#showMonitor');
  await checkFlyout('#quickPicker');
  await click('#showMonitor');
  await checkFlyout('#quickPicker');
  await click('#addComponent');
  await checkFlyout('#componentPanel');
  await page.keyboard.press('Escape');
  await picker.waitFor({ state: 'hidden' });
  await click('#addComponent');
  await click('#closeComponents');
  await picker.waitFor({ state: 'hidden' });
  await click('#addComponent');
  await checkFlyout('#componentPanel');
  await click('[data-pane=files]');
  await picker.waitFor({ state: 'hidden' });
  await page.locator('#files').waitFor();
  assert.equal(await page.locator('.componentTab').count(), 0);
  console.log('OK non-modal flyout placement, switching, dismissal and empty plugin list');
}
async function testTransfers() {
  // Stop before any download if this build did not load our disposable directory.
  const target = await page.evaluate(() => downloadPath);
  assert.equal(toNamespacedPath(target).toLowerCase(), toNamespacedPath(downloads).toLowerCase());
  const panel = page.locator('#transferPanel');
  const collapsed = () => panel.waitFor({ state: 'hidden' });
  async function expand(trigger) {
    await collapsed();
    await click(trigger);
    await panel.locator('#closeTransfers').waitFor();
    await checkFlyout('#transferPanel');
  }
  const entry = (name) => page.locator('#listing [data-index]').filter({ hasText: name }).first();
  await click('#uploadMore');
  assert.match(await text('#popover'), /上传文件夹/);
  await page.keyboard.press('Escape');
  assert(await page.evaluate(() => !$('popover').onclick && !$('popover').childElementCount));
  await entry('Projects').click();
  assert(await page.isEnabled('#download'));
  await entry('note.txt').click({ modifiers: ['Shift'] });
  assert((await page.locator('#listing .chosen').count()) > 2);
  await page.keyboard.press('Control+a');
  assert(await page.evaluate(() => active.fileSelection.size === active.visible.length));
  await page.keyboard.press('Escape');
  assert(await page.isDisabled('#download'));
  await entry('Projects').click();
  await entry('note.txt').click({ modifiers: ['Control'] });
  assert.equal(await page.locator('#listing .chosen').count(), 2);
  await entry('Projects').click({ button: 'right' });
  await page.locator('#popover button').filter({ hasText: '下载 2 项' }).click();
  await expand('#transfers');
  await wait(() => {
    const tasks = [...active.transferTasks.values()];
    return !active.progress && tasks.length && tasks.every((t) => t.state === 'complete');
  });
  assert.equal(
    fs.readFileSync(join(downloads, 'Projects', 'demo', 'main.rs'), 'utf8'),
    'fn main() {}\n',
  );
  assert.match(fs.readFileSync(join(downloads, 'Projects', 'README.md'), 'utf8'), /Linux SSH/);
  assert.match(fs.readFileSync(join(downloads, 'note.txt'), 'utf8'), /Hello SSH!/);
  await click('#clearTransfers');
  await panel.locator('#transferEmpty').waitFor();
  await click('#closeTransfers');
  await expand('#transfers');
  await page.keyboard.press('Escape');
  await expand('#transfers');
  // An outside click must reach its target, not just dismiss an overlay.
  await click('#prefs');
  await collapsed();
  assert.equal(await page.inputValue('#downloadLimit'), '0');
  assert.equal(await page.inputValue('#retries'), '3');
  await fill('#downloadLimit', '64');
  await click('#confirm');
  await wait(() => options.downloadLimit === 64);
  await page.press('#listing', 'Control+l');
  await fill('#path', '/tmp');
  await page.press('#path', 'Enter');
  await wait(() => active.path === '/tmp');
  await testFilePreview();
  await entry('paced.bin').click();
  await click('#download');
  await wait(() =>
    [...active.transferTasks.values()].some(
      (t) => t.name === 'paced.bin' && t.state === 'working' && t.done > 0 && t.done < t.total && t.limit === 64,
    ),
  );
  await expand('#progress');
  await panel.locator('#transferList [data-state="working"]').waitFor();
  const running = await page.evaluate(() => {
    const task = [...active.transferTasks.values()].find((t) => t.name === 'paced.bin');
    return { key: task.key, done: task.done };
  });
  await click('#closeTransfers');
  await collapsed();
  await page.waitForFunction(({ key, done }) => {
    const task = active.transferTasks.get(key);
    return task?.state === 'working' && task.done > done && task.limit === 64;
  }, running);
  assert(await panel.isHidden(), 'Progress updates reopened the collapsed transfer panel');
  await testBusyTerminal();
  await expand('#transfers');
  const speed = '#transferList .transferLimit input';
  const control = (action) => click('#transferList [data-action="' + action + '"]');
  assert(await page.locator(speed).isHidden());
  await control('toggleLimit');
  await fill(speed, '32');
  await control('toggleLimit');
  assert(await page.locator(speed).isHidden());
  await control('toggleLimit');
  assert.equal(await page.inputValue(speed), '64');
  await page.selectOption('#transferList .transferLimit select', 'MiB');
  await fill(speed, '0.125');
  const before = await page.evaluate(() => [...active.transferTasks.values()][0].done);
  await page.waitForFunction((n) => [...active.transferTasks.values()][0].done > n, before);
  assert.equal(await page.inputValue(speed), '0.125');
  assert(
    await page.evaluate(() => document.activeElement === document.querySelector('.transferLimit input')),
  );
  await control('limit');
  assert(await page.locator(speed).isHidden());
  await wait(() => [...active.transferTasks.values()].some((t) => t.limit === 128));
  await control('pause');
  await page.locator('#transferList [data-state="paused"]').waitFor();
  await shot('transfers');
  await click('#closeTransfers');
  await collapsed();
  await click('#showMonitor');
  await click('#full');
  await click('#lowLoad');
  await page.keyboard.press('F11');
  assert(await page.locator('#desktop.lowLoad.noLeft:not(.noBottom)').count());
  for (const id of ['monitor', 'bottom', 'showMonitor', 'showBottom'])
    assert(await page.locator('#' + id).isHidden());
  await wait(() => active.light?.load && $('status').textContent.includes(active.light.load));
  assert(await page.evaluate(() => !active.data && !active.processFrame && !active.series.length));
  await page.press('#cmd', 'Alt+d');
  assert(await page.locator('#path').isHidden());
  await fill('#cmd', 'pwd');
  await page.press('#cmd', 'Enter');
  await click('#history');
  assert.match(await text('#recentItems'), /pwd/);
  await page.keyboard.press('Escape');
  await shot('low-load');
  await expand('#lowTransfers');
  await panel.locator('#transferList [data-state="paused"]').waitFor();
  await click('#lowTransfers');
  await expand('#lowTransfers');
  await panel.locator('#transferList [data-state="paused"]').waitFor();
  await control('resume');
  await wait(
    () => active.progress && [...active.transferTasks.values()].some((t) => t.state === 'working'),
  );
  await control('toggleLimit');
  assert.equal(await page.inputValue(speed), '128');
  await fill(speed, '0');
  await page.press(speed, 'Enter');
  assert(await page.locator(speed).isHidden());
  await wait(
    () =>
      !active.progress &&
      [...active.transferTasks.values()].some((t) => t.state === 'complete' && t.limit === 0),
  );
  const binary = fs.readFileSync(join(downloads, 'paced.bin'));
  assert.equal(binary.length, 512 * 1024);
  assert(binary.every((byte, i) => byte === i % 251));
  await click('#closeTransfers');
  await collapsed();
  await click('#lowLoad');
  assert(await page.locator('#monitor').isHidden());
  assert(await page.locator('#bottom').isVisible());
  assert(!(await text('#status')).includes('SSH 延迟'));
  await click('#showMonitor');
  await wait(() => active.data && !active.light);
  await click('#prefs');
  assert.equal(await page.inputValue('#downloadLimit'), '64');
  await fill('#downloadLimit', '0');
  await click('#confirm');
  await click('#home');
  await wait(() => active.path === '/home/dev' && options.downloadLimit === 0);
  console.log('OK non-modal bottom-right transfer panel, toggle, Escape, outside click and background progress');
  console.log('OK isolated file + directory downloads, pause/resume, default and per-task rate limits');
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
  fs.writeFileSync(cfg, JSON.stringify({ download_dir: downloads }));
  await start();
  assert.equal(await page.getAttribute('#lowLoad', 'aria-pressed'), 'false');
  await page.locator('#quickEmpty').waitFor();
  assert.equal(await text('#greeting'), '欢迎来到 ReefSSH');
  assert(await page.locator('.quickList').isHidden());
  await shot('empty');
  await testEmptyTabs();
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
  await click('#prefs');
  await page.locator('#downloadLimit').waitFor();
  await checkSize('settings dialog');
  await shot('settings');
  assert.equal(await page.isChecked('#blink'), false);
  assert.equal(await page.inputValue('#scrollback'), '3000');
  await click('#cancel');
  await click('#showBottom');
  await click('#showMonitor');
  assert(await page.locator('#bottom').isHidden());
  assert(await page.evaluate(() => !$('listing').onscroll && !$('listing').childElementCount));
  assert(await page.locator('#monitor').isHidden());
  await checkSize('panel collapse');
  await click('#showMonitor');
  await click('#showBottom');
  await checkSize('panel restore');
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
  const frame = await page.evaluateHandle(() => active.processFrame);
  await page.waitForFunction(
    (old) => active.processFrame?.detailed && active.processFrame !== old, frame, { timeout: 8000 },
  );
  await frame.dispose();
  await checkSize('monitor refresh');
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
  await checkSize('expanded process manager');
  await click('#taskExpand');
  await click('#taskColumns');
  await page.check('#columnMenu input[value="uid"]');
  await click('#resetColumns');
  await click('#finishColumns');
  await page.mouse.move(120, 100);
  await sleep(3600);
  await shot('tasks');
  await click('#taskClose');
  await checkSize('process manager close');
  console.log('OK stable native window and WebView size throughout settings, panels, refresh and process manager:', initialSize);
  await click('#chooseColumns');
  await click('#resetColumns');
  await click('#finishColumns');
  await wait(() => !active.collectArgs && !active.processFrame && !active.data.detailed);
  await click('#allProcs');
  await wait(() => taskView?.data.detailed);
  await click('#taskList [data-pid="4316"]');
  assert.equal(await page.inputValue('#taskNote'), '订单服务 · 对外 API');
  await page.keyboard.press('Escape');
  await wait(() => !taskView && !active.collectArgs);
  console.log('OK note limit, save, auto save, pause, filter, restore and close');
  // Simulate a full-screen terminal program without running a remote editor.
  await page.evaluate(() => new Promise((done) => active.term.write('\x1b[?1049h', done)));
  await cancelBusyClose();
  assert.equal(await page.evaluate(() => active.term.buffer.active.type), 'alternate');
  await fill('#cmd', 'echo blocked-in-full-screen');
  await page.press('#cmd', 'Enter');
  assert.equal(await page.inputValue('#cmd'), 'echo blocked-in-full-screen');
  assert(await page.evaluate(() => !active.commands.includes('echo blocked-in-full-screen')));
  await page.evaluate(() => new Promise((done) => active.term.write('\x1b[?1049l', done)));
  for (const line of ['curl -u user:fake localhost', 'mysql -uroot -pfake', 'echo https://u:fake@example.invalid', ' echo fake']) {
    await fill('#cmd', line);
    await page.press('#cmd', 'Enter');
  }
  await fill('#cmd', 'echo history-ok');
  await page.press('#cmd', 'Enter');
  await wait(() => active.commands[0] === 'echo history-ok');
  assert(await page.evaluate(() => !active.commands.some((s) => s.includes('fake'))));
  await click('#history');
  await click('#clearRecent');
  await click('#confirm');
  await wait(() => active.commands.length === 0);
  if (await page.locator('#recent').isVisible()) await page.keyboard.press('Escape');
  console.log('OK full-screen close cancellation, command guard, server-side history filter and acknowledged clear');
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
  await testPanelSwitching();
  await sleep(3600);
  await shot('files');
  await testTransfers();
  await testFileMoves();
  await testFileChanges();
  await page.locator('#listing [data-index]').filter({ hasText: '资料' }).first().dblclick();
  await wait(() => active.path === '/home/dev/资料');
  await page.locator('#listing [data-index]').filter({ hasText: '中文 文件.txt' }).first().dblclick();
  await fill('#editText', '中文文本通过 SFTP 编辑');
  await click('#save');
  await wait(() => $('editorInfo').textContent.includes('已保存'));
  await click('#close');
  console.log('OK SFTP Unicode folder, download and save');
  await page.evaluate(() => send(active, { op: 'open', path: '/tmp/editor-replaced' }));
  await fill('#editText', '第一次保存');
  await click('#save');
  await wait(() => $('editorInfo').textContent.includes('保存结果未知'));
  assert.equal(await page.inputValue('#editText'), '第一次保存');
  await fill('#editText', '保留这份草稿');
  assert(await page.isDisabled('#save'));
  assert(await page.isEnabled('#copyDraft'));
  await click('#close');
  await click('#discard');
  console.log('OK unconfirmed write keeps editor draft, prevents blind retry, allows exit');
  await click('[data-pane=processes]');
  await click('#chooseColumns');
  await page.check('#columnMenu input[value="nice"]');
  await click('#finishColumns');
  await click('#lowLoad');
  await closeIdleSession();
  await loopbackRow().waitFor();
  assert.equal(await quickRows().count(), 1);
  assert.equal(await page.locator('#quickCount').count(), 0);
  await renameLoopback(ep.port, '开发服务器', '回环开发机');
  await quickConnect('回环开发机');
  await click('#cancel');
  await loopbackRow().waitFor();
  assert.equal(await page.evaluate(() => sessions.size), 0);
  console.log('OK last tab closed, profile edit without login, password-only quick connect and cancel');
  await checkSize('transfers, low-load mode and editor');
  await stop();
  const json = JSON.parse(fs.readFileSync(cfg, 'utf8'));
  assert(!/local-test-42|--token|fixture-only-|server.js/.test(JSON.stringify(json)));
  assert.equal(Object.keys(json.notes).length, 3);
  assert(json.options.processColumns.includes('nice'));
  assert.equal(json.options.lowLoad, true);
  assert.equal(json.profiles.length, 1);
  assert.equal(json.profiles[0].name, '回环开发机');
  json.profiles.push(
    { name: '应用测试机', user: 'deploy', port: 22, host: '192.0.2.35', keyPath: '' },
    { name: '数据服务', user: 'ops', port: 22, host: '192.0.2.48', keyPath: '' },
  );
  fs.writeFileSync(cfg, JSON.stringify(json));
  await start();
  assert.equal(await quickRows().count(), 3);
  assert.equal(await page.getAttribute('#lowLoad', 'aria-pressed'), 'true');
  await click('#lowLoad');
  await renameLoopback(ep.port, '回环开发机', '开发服务器');
  await shot('home');
  await click('#lowLoad');
  await quickConnect('开发服务器');
  await fill('#secret', 'local-test-42');
  await click('#confirm');
  await wait(() => active?.phase === 'ready' && active.light?.load);
  assert.equal(await page.evaluate(() => sessions.size), 1);
  assert(await page.evaluate(() => !active.path && !active.data && !active.collectArgs));
  await click('#lowLoad');
  await wait(() => active.data && active.path && !active.light);
  console.log('OK low-load toggle, F11, transfer controls, persisted mode and SFTP on exit');
  await testTerminalTabs();
  assert.equal(await page.locator('.componentTab').count(), 0);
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
  await checkSize('interactions after restart');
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
