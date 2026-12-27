'use strict';

// Run with node tests/pm2_test.cjs. Only the plugin source is read from disk.
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');
const { Script } = require('node:vm');

const file = path.join(__dirname, '../pm2/remote.js');
const script = new Script(readFileSync(file, 'utf8'), { filename: file });
const env = {
  status: 'stopped', restart_time: 4, exec_mode: 'fork', pm_exec_path: '/srv/site.js',
  pm_out_log_path: '/logs/site out.log', pm_err_log_path: '/logs/site-error.log',
  env: { API_TOKEN: 'private' }, args: ['private'],
};
const app = { name: "站点 '$main'", pm_id: 5, pid: 92, monit: { cpu: 1.4, memory: 512 }, pm2_env: env };
const start = { action: 'start', target: '5', name: app.name };

async function request(cmd = {}, replies = [[app]], fault = {}) {
  const arg = typeof cmd === 'string' ? cmd :
    Buffer.from(JSON.stringify({ tool: 'pm2', action: 'list', ...cmd })).toString('base64');
  const calls = [], probes = [], pids = [];
  let output = '';
  const modules = {
    path: path.posix, os: { homedir: () => '/home/user' }, util: require('node:util'),
    fs: {
      constants: { O_RDONLY: 0, O_NOFOLLOW: 1, O_NONBLOCK: 2 },
      lstatSync: () => ({ isSocket: () => !fault.noSocket }),
      openSync: (name, flags) => name === '/pm/pm2.pid' && flags === 3 ? 99 : -1,
      fstatSync: fd => ({ isFile: () => fd === 99 && !fault.notFile, size: 3 }),
      readSync: (_, buf) => buf.write(fault.pid || '42\n'), closeSync() {},
    },
    net: {
      createConnection(name) {
        const socket = new EventEmitter();
        socket.destroy = () => {};
        socket.setTimeout = (ms, expire) => {
          probes.push([name, ms, calls.length]);
          if (fault.timeout) expire();
          else if (fault.failAt === probes.length) socket.emit('error', Error('private'));
          else socket.emit('connect');
        };
        return socket;
      },
    },
    child_process: {
      execFileSync(bin, args, opts) {
        const reply = replies[calls.length];
        calls.push({ argv: [bin, ...args], opts });
        if (reply instanceof Error) throw reply;
        return Buffer.from(typeof reply === 'string' ? reply : JSON.stringify(reply));
      },
    },
  };
  await script.runInNewContext({
    require: id => modules[id], Buffer, Date: { now: () => 61000 },
    process: {
      argv: ['node', '-', arg], env: { PM2_HOME: '/pm' },
      kill: (pid, signal) => pids.push([pid, signal]),
      stdout: { write: line => { output += line; } },
    },
  });
  assert.match(output, /^[^\r\n]+\n$/);
  assert.doesNotMatch(output, /private/);
  return { result: JSON.parse(output), calls, probes, pids };
}

test('list returns only view fields and computes uptime for online apps', async () => {
  const { result, calls } = await request();
  assert.deepEqual(calls[0].argv, ['pm2', 'jlist']);
  assert.deepEqual(result, { ok: true, items: [{
    id: '5', name: app.name, pid: 92, state: 'stopped', detail: 'fork', image: '/srv/site.js',
    outLog: '/logs/site out.log', errLog: '/logs/site-error.log',
    cpu: 1.4, rss: 512, restarts: 4, uptime: 0,
  }] });
  const online = { ...app, pm2_env: { ...env, status: 'online', pm_uptime: 1000 } };
  assert.equal((await request({}, [[online]])).result.items[0].uptime, 60);
});

test('invalid log paths are omitted', async () => {
  const paths = [null, '/dev/null', '/proc/self/mem', '/sys/fs', 'local.log', '/tmp/../a',
    '/tmp/./a', '/tmp//a', '/tmp/a\n', '/tmp/\u202efile', '/' + 'x'.repeat(4096)];
  const rows = paths.map((value, pm_id) => ({ ...app, pm_id, pm2_env: { pm_out_log_path: value } }));
  const { result } = await request({}, [rows]);
  for (const item of result.items) assert.equal(item.outLog, null);
});

test('invalid requests never invoke PM2', async () => {
  const ids = ['', '+1', '-1', '00', 'all', '2;3', '4294967296', '5\n', 5, true];
  const names = ['', 'a\n', 'a\u2066', '名'.repeat(342), null];
  for (const cmd of [
    'bad!', 'A'.repeat(16385), { tool: 'shell' }, { action: 'logs' },
    ...ids.map(target => ({ ...start, target })), ...names.map(name => ({ ...start, name })),
  ]) {
    const { result, calls } = await request(cmd);
    assert.equal(result.ok, false);
    assert.equal(calls.length, 0);
  }
});

test('only registered IDs reach the CLI and every call has limits and a daemon check', async () => {
  for (const action of ['start', 'stop', 'restart']) {
    const { result, calls, probes, pids } = await request({ ...start, action }, [[app], 'private', []]);
    assert.deepEqual(result, { ok: true, items: [] });
    assert.deepEqual(calls.map(c => c.argv), [
      ['pm2', 'jlist'], ['pm2', action === 'stop' ? 'stop' : 'restart', '5'], ['pm2', 'jlist'],
    ]);
    assert.deepEqual(probes, [0, 1, 2].map(i => ['/pm/rpc.sock', 1000, i]));
    assert.deepEqual(pids, [[42, 0], [42, 0], [42, 0]]);
    assert.deepEqual(calls.map(c => c.opts.timeout), [10000, 18000, 10000]);
    for (const { opts } of calls) {
      assert.equal(opts.shell, false);
      assert.deepEqual([...opts.stdio], ['ignore', 'pipe', 'ignore']);
      assert.equal(opts.maxBuffer, 8 * 1024 * 1024);
      assert.equal(opts.killSignal, 'SIGKILL');
    }
  }
});

test('start rejects changed, missing, duplicate, malformed or online targets', async () => {
  for (const rows of [[], [app, app], [{ ...app, name: 'changed' }], [{ ...app, pm_id: [5] }],
    [{ ...app, pm2_env: { status: 'online' } }]]) {
    const { result, calls } = await request(start, [rows]);
    assert.equal(result.ok, false);
    assert.equal(calls.length, 1);
  }
});

test('missing daemon, bad PID and failed RPC stop execution at any stage', async () => {
  for (const fault of [{ noSocket: true }, { notFile: true }, { pid: '0' }, { pid: '2147483648' },
    { timeout: true }, { failAt: 1 }, { failAt: 2 }, { failAt: 3 }]) {
    const { result, calls } = await request(start, [[app], '', []], fault);
    assert.equal(result.ok, false);
    assert.match(result.text, fault.failAt === 3 ? /操作已执行/ : /PM2/);
    assert.equal(calls.length, (fault.failAt || 1) - 1);
  }
});

test('raw CLI errors, invalid JSON and oversized replies are never forwarded', async () => {
  const large = [{ ...app, pm2_env: { pm_exec_path: '"'.repeat(2 ** 21) } }];
  for (const reply of ['private', Error('private'), large]) {
    assert.equal((await request({}, [reply])).result.ok, false);
  }
});
