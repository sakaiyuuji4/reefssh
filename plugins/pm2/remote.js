'use strict';

const fs = require('fs');
const net = require('net');
const path = require('path');
const { homedir } = require('os');
const { execFileSync } = require('child_process');
const { TextDecoder } = require('util');

const utf8 = new TextDecoder('utf-8', { fatal: true });
const invalid = /[\p{Cc}\p{Cf}\p{Cs}]/u;
class Rejected extends Error {}

function check(ok, message) {
  if (!ok) throw new Rejected(message);
}

// PM2 can auto-start a daemon. Check both the PID and RPC socket before each CLI call.
async function checkDaemon() {
  const home = process.env.PM2_HOME || path.join(homedir(), '.pm2');
  const rpc = path.join(home, 'rpc.sock');
  let socket;
  try {
    check(fs.lstatSync(rpc).isSocket());
    const { O_RDONLY, O_NOFOLLOW, O_NONBLOCK } = fs.constants;
    const fd = fs.openSync(path.join(home, 'pm2.pid'), O_RDONLY | O_NOFOLLOW | O_NONBLOCK);
    try {
      const stat = fs.fstatSync(fd);
      check(stat.isFile() && stat.size <= 32);
      const buf = Buffer.alloc(32);
      const pid = buf.toString('latin1', 0, fs.readSync(fd, buf, 0, buf.length, 0));
      check(/^[1-9][0-9]{0,9}[\r\n]*$/.test(pid) && Number(pid) <= 2147483647);
      process.kill(Number(pid), 0);
    } finally {
      fs.closeSync(fd);
    }
    socket = net.createConnection(rpc);
    await new Promise((resolve, reject) => {
      socket.once('connect', resolve).once('error', reject).setTimeout(1000, reject);
    });
  } catch {
    throw new Rejected('未检测到当前账号正在运行的 PM2 守护进程');
  } finally {
    if (socket) socket.destroy();
  }
}

async function execute(...args) {
  await checkDaemon();
  try {
    return execFileSync('pm2', args, {
      stdio: ['ignore', 'pipe', 'ignore'], shell: false, killSignal: 'SIGKILL',
      timeout: args[0] === 'jlist' ? 10000 : 18000, maxBuffer: 8 * 1024 * 1024,
    });
  } catch (err) {
    if (err.code === 'ENOENT') throw new Rejected('找不到 pm2，请检查安装和非交互式 Shell 的 PATH');
    if (err.code === 'ETIMEDOUT') throw new Rejected('组件命令超时，请刷新核实目标状态');
    if (err.code === 'ENOBUFS') throw new Rejected('组件返回数据过大，已停止读取');
    throw new Rejected('组件命令执行失败，请核对账号权限与目标状态');
  }
}

function identity(id, name) {
  check(typeof id === 'string' && /^(0|[1-9][0-9]{0,9})$/.test(id) && Number(id) <= 4294967295,
    'PM2 项目 ID 无效');
  check(typeof name === 'string' && name && Buffer.byteLength(name) <= 1024 && !invalid.test(name),
    'PM2 项目名称无效');
}

function logPath(value) {
  if (typeof value !== 'string' || value.length > 4096 || !value.startsWith('/') ||
      /^\/(dev|proc|sys)(\/|$)/.test(value) || invalid.test(value) ||
      value.slice(1).split('/').some(part => !part || part === '.' || part === '..')) return null;
  return value;
}

function display(value) {
  return typeof value === 'string' ? value.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g, '?') : '';
}

function number(value) {
  return Number.isFinite(value) && value >= 0 && value < 2 ** 64 ? value : 0;
}

async function rows() {
  const list = JSON.parse(utf8.decode(await execute('jlist')));
  check(Array.isArray(list) && list.length <= 16384, 'PM2 项目列表过大或格式异常');
  const seen = new Set();
  const now = Date.now();
  return list.map(row => {
    const id = typeof row.pm_id === 'number' ? String(row.pm_id) : row.pm_id;
    const name = row.name;
    identity(id, name);
    check(!seen.has(id), '组件 ID 重复，请刷新列表');
    seen.add(id);
    const env = row.pm2_env || {};
    const metrics = row.monit || {};
    const since = number(env.pm_uptime);
    // Only send fields used by the view. jlist also contains secrets and launch arguments.
    return {
      id, name, state: display(env.status), detail: display(env.exec_mode),
      image: display(env.pm_exec_path), pid: Math.trunc(number(row.pid)),
      outLog: logPath(env.pm_out_log_path), errLog: logPath(env.pm_err_log_path),
      cpu: number(metrics.cpu), rss: Math.trunc(number(metrics.memory)),
      restarts: Math.trunc(number(env.restart_time)),
      uptime: env.status === 'online' && since ? Math.floor(Math.max(0, now - since) / 1000) : 0,
    };
  });
}

async function handle({ tool, action, target, name }) {
  check(tool === 'pm2', '未知组件');
  if (action === 'list') return rows();
  check(['start', 'stop', 'restart'].includes(action), '不支持此组件操作');
  identity(target, name);
  const current = (await rows()).find(row => row.id === target && row.name === name);
  check(current && (action !== 'start' || ['stopped', 'errored'].includes(current.state)),
    '目标已变更或不存在，请刷新后再操作');
  // A numeric restart resumes a registered app without allowing pm2 start <script>.
  await execute(action === 'stop' ? 'stop' : 'restart', target);
  try {
    return await rows();
  } catch {
    throw new Rejected('操作已执行，但刷新列表失败，请手动刷新核实状态');
  }
}

async function response(arg) {
  try {
    check(arg && arg.length <= 16384, '请求参数无效或过长');
    const data = Buffer.from(arg, 'base64');
    check(data.toString('base64') === arg, '组件请求格式无效');
    const items = await handle(JSON.parse(utf8.decode(data)));
    const reply = JSON.stringify({ ok: true, items });
    check(Buffer.byteLength(reply) + 1 < 4 * 1024 * 1024, '组件列表超过 4 MiB');
    return reply;
  } catch (err) {
    const text = err instanceof Rejected ? err.message : '无法读取组件结果，请核对当前账号、服务状态和数据格式';
    return JSON.stringify({ ok: false, text });
  }
}

response(process.argv[2]).then(line => process.stdout.write(line + '\n'));
