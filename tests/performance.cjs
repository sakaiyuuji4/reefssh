'use strict';

// Run just the local Rust sampler and IPC encoder. No SSH or UI is opened.
// Use one child per case so each reported peak working set is independent.
const { spawnSync } = require('node:child_process');
const path = require('node:path');
const root = path.resolve(__dirname, '..');
const env = { ...process.env };
if (process.platform === 'win32') {
  const key = Object.keys(env).find((k) => k.toLowerCase() === 'path') || 'Path';
  env[key] = path.join(root, 'dist') + path.delimiter + env[key];
}

function run(file, args, extra = {}) {
  const child = spawnSync(file, args, {
    cwd: root,
    windowsHide: true,
    maxBuffer: 32 * 1024 * 1024,
    encoding: 'utf8',
    env: { ...env, ...extra },
  });
  if (child.error) throw child.error;
  if (child.status !== 0) throw Error(child.stderr + child.stdout.slice(-2000));
  return child.stdout;
}

const build = run('cargo', [
  'test',
  '--bin',
  'ReefSSH',
  '--release',
  '--locked',
  '--no-run',
  '--message-format=json-render-diagnostics',
]);
const test = build
  .trim()
  .split(/\r?\n/)
  .map((line) => JSON.parse(line))
  .find(
    (event) =>
      event.reason === 'compiler-artifact' &&
      event.profile.test &&
      event.target.name === 'ReefSSH' &&
      event.executable,
  );
if (!test) throw Error('Missing ReefSSH test executable');
const cases = ['background:0', 'low:0', 'network:0'];
for (const n of [1000, 5000, 10000]) {
  for (const name of ['summary', 'full', 'detail']) cases.push(name + ':' + n);
}
for (const name of cases) {
  const output = run(test.executable, ['--exact', 'perf_tests::monitor_payloads', '--nocapture'], {
    REEF_MONITOR_BENCH: name,
  });
  const match = output.match(/REEF_BENCH (\{[^\r\n]+\})/);
  if (!match) throw Error('Missing results for ' + name + '\n' + output);
  const result = JSON.parse(match[1]);
  console.log(JSON.stringify(result));
}
