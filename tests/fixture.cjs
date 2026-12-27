'use strict';
// Local SSH fixture. SSH clients may only touch this in-memory file system.
const { Server, utils } = require('../.build/node_modules/ssh2');
const { OPEN_MODE: F, STATUS_CODE: S } = utils.sftp;
const fs = require('node:fs');
const { createServer } = require('node:net');
const { createHash } = require('node:crypto');
const { createInterface } = require('node:readline');
const path = require('node:path');
const posix = path.posix;
const HOME = '/home/dev';
const resolve = (name) => posix.resolve(HOME, name || '.');
const now = () => Math.floor(Date.now() / 1000);
const files = new Map();
const put = (name, text) => {
  const entry = { dir: text === undefined, data: Buffer.from(text || ''), mtime: now() };
  files.set(resolve(name), entry);
  return entry;
};
for (const name of [
  '/',
  '/boot',
  '/boot/efi',
  '/boot/grub2',
  '/etc',
  '/home',
  '/tmp',
  '/var',
  '/var/log',
  HOME,
  'Projects',
  'Projects/demo',
  'logs',
  'scripts',
  '.config',
  '资料',
])
  put(name);
put('note.txt', 'Hello SSH!\n这里是本地测试文件。\n');
put('Projects/README.md', '# Demo\n\nLinux SSH local test\n');
put('Projects/demo/main.rs', 'fn main() {}\n');
put('资料/中文 文件.txt', '测试内容\n');
put('logs/access.log', '200 OK\n'.repeat(324));
put('app.toml', '[server]\nport = 8080\n');
put('.bashrc', 'export LANG=C.UTF-8\n');
put('data.bin', Buffer.from([0xff, 0x00, 0x07, 0x08, 0x09]));
put('/etc/hostname', 'lab\n');
put('/boot/config-6.8.0', '# Linux kernel config\n');
const attrs = (f) => ({
  size: f.dir ? 4096 : f.data.length,
  mode: f.dir ? 0o40755 : 0o100644,
  uid: 1000,
  gid: 1000,
  atime: f.mtime,
  mtime: f.mtime,
});
function resize(f, size) {
  if (!f || f.dir || size < 0 || size > 32 * 1024 * 1024 || !Number.isSafeInteger(size)) return false;
  const data = Buffer.alloc(size);
  f.data.copy(data);
  f.data = data;
  f.mtime = now();
  return true;
}
function sftpServer(s) {
  const handles = new Map();
  let seq = 0;
  const status = (id, code = S.OK) => s.status(id, code);
  const missing = (id) => status(id, S.NO_SUCH_FILE);
  const fail = (id) => status(id, S.FAILURE);
  function handle(id, name, flags) {
    const h = Buffer.alloc(4);
    h.writeUInt32BE(++seq);
    handles.set(seq, { name, flags, file: files.get(name) });
    s.handle(id, h);
  }
  const get = (h) => (h.length === 4 ? handles.get(h.readUInt32BE()) : undefined);
  const stat = (id, name) => {
    const file = files.get(resolve(name));
    if (file) s.attrs(id, attrs(file));
    else missing(id);
  };
  const set = (id, file, a) => {
    if (!file) return missing(id);
    if (a.size !== undefined && !resize(file, a.size)) return fail(id);
    if (a.mtime !== undefined) file.mtime = a.mtime;
    status(id);
  };
  s.on('REALPATH', (id, name) => {
    const filename = resolve(name),
      f = files.get(filename);
    if (!f) return missing(id);
    s.name(id, [{ filename, longname: filename, attrs: attrs(f) }]);
  });
  s.on('STAT', stat).on('LSTAT', stat);
  s.on('FSTAT', (id, h) => (get(h) ? s.attrs(id, attrs(get(h).file)) : fail(id)));
  s.on('SETSTAT', (id, name, a) => set(id, files.get(resolve(name)), a));
  s.on('FSETSTAT', (id, h, a) => set(id, get(h)?.file, a));
  s.on('OPENDIR', (id, name) => {
    const n = resolve(name);
    if (!files.get(n)?.dir) return missing(id);
    handle(id, n, 0);
  });
  s.on('READDIR', (id, h) => {
    const d = get(h);
    if (!d?.file.dir) return fail(id);
    if (d.done) return status(id, S.EOF);
    d.done = true;
    const rows = [];
    for (const [n, f] of files)
      if (n !== d.name && posix.dirname(n) === d.name) {
        const filename = posix.basename(n);
        rows.push({
          filename,
          longname:
            (f.dir ? 'drwxr-xr-x' : '-rw-r--r--') +
            ' 1 dev dev ' +
            attrs(f).size +
            ' Dec 26 13:01 ' +
            filename,
          attrs: attrs(f),
        });
      }
    if (rows.length) s.name(id, rows);
    else status(id, S.EOF);
  });
  s.on('OPEN', (id, name, flags) => {
    const n = resolve(name);
    let file = files.get(n);
    if (file?.dir || (file && flags & F.EXCL && flags & F.CREAT)) return fail(id);
    if (!file) {
      if (!(flags & F.CREAT) || !files.get(posix.dirname(n))?.dir) return missing(id);
      file = put(n, '');
    }
    if (flags & F.TRUNC && flags & F.WRITE) resize(file, 0);
    handle(id, n, flags);
  });
  s.on('READ', (id, h, off, n) => {
    const item = get(h);
    if (!item || !(item.flags & F.READ)) return fail(id);
    const { data } = item.file;
    if (off >= data.length) return status(id, S.EOF);
    s.data(id, data.subarray(off, off + n));
  });
  s.on('WRITE', (id, h, off, b) => {
    const item = get(h);
    if (!item || !(item.flags & F.WRITE)) return fail(id);
    const f = item.file;
    if (item.flags & F.APPEND) off = f.data.length;
    if (off + b.length > f.data.length && !resize(f, off + b.length)) return fail(id);
    b.copy(f.data, off);
    f.mtime = now();
    status(id);
  });
  s.on('CLOSE', (id, h) => {
    if (!get(h)) return fail(id);
    handles.delete(h.readUInt32BE());
    status(id);
  });
  s.on('MKDIR', (id, name) => {
    const n = resolve(name);
    if (files.has(n) || !files.get(posix.dirname(n))?.dir) return fail(id);
    put(n);
    status(id);
  });
  s.on('REMOVE', (id, name) => {
    const n = resolve(name);
    if (files.get(n)?.dir || !files.delete(n)) return fail(id);
    status(id);
  });
  s.on('RENAME', (id, from, to) => {
    const a = resolve(from),
      b = resolve(to);
    if (!files.has(a) || files.get(a).dir || files.has(b)) return fail(id);
    files.set(b, files.get(a));
    files.delete(a);
    status(id);
  });
  s.on('error', (err) => console.error('sftp', err.message));
}
let seq = 0;
const boot = now() - 913024;
function sample(detailed) {
  const n = ++seq,
    secs = n * 2,
    user = 116 + (n % 5) * 5;
  // Monotonic counters. A variable burst on each poll makes charts easier to verify.
  sample.cpu = (sample.cpu || 1_000_000) + user;
  sample.rx = (sample.rx || 225293944) + 128000 + (n % 9) * 58720;
  sample.tx = (sample.tx || 99946385) + 28000 + (n % 5) * 51130;
  return [
    '__RUST_SSH_METRICS_V1__',
    'time ' + (913024 + secs) + '.00 0.42 0.68 0.35 100 4096',
    'cpu ' + sample.cpu + ' 40 500000 ' + (364080000 + secs * 400 - sample.cpu) + ' 0 0 0 0 0 0',
    'cores 4',
    'btime ' + boot,
    'MemTotal: 8388608 kB',
    'MemAvailable: 4742304 kB',
    'SwapTotal: 2097152 kB',
    'SwapFree: 1846400 kB',
    '[net]',
    ' eth0: ' + sample.rx + ' 0 0 0 0 0 0 0 ' + sample.tx + ' 0 0 0 0 0 0 0',
    ' wlan0: ' +
      (1224445 + secs * 89312) +
      ' 0 0 0 0 0 0 0 ' +
      (1102300 + secs * 11111) +
      ' 0 0 0 0 0 0 0',
    ' lo: ' + (111000 + secs * 232) + ' 0 0 0 0 0 0 0 ' + (111000 + secs * 232) + ' 0 0 0 0 0 0 0',
    '[df]',
    '/dev/sda1 125829120 42385408 83443712 34% /',
    '/dev/sda2 524288 82176 442112 16% /boot',
    '/dev/sdb1 268435456 177395812 91039644 67% /data',
    'tmpfs 4096000 12328 4083672 1% /dev/shm',
    '[proc3]',
    // The last seven numbers are nice, priority, pgid, processor, minflt, majflt and effective uid.
    '1 150 1400 99 3136 root S 0 1 173015040 0 20 1 0 37829 7 0 systemd',
    '2482 50000 ' +
      (245574 + secs * 23) +
      ' 272 17128 www-data S 1 1 155189248 0 20 2480 1 41879 4 33 nginx',
    '4316 50110 ' +
      (83402 + secs * 15) +
      ' 160 143822 dev R 1 12 2864709632 -5 15 4316 2 540120 16 1000 node',
    '7401 67521 ' +
      (7889 + secs * 11) +
      ' 274 92561 postgres S 1 1 1843396608 0 20 7401 2 301984 45 113 postgres',
    '1442 36022 ' +
      (5345 + secs * 7) +
      ' 150 52139 dev S 1 3 1021313024 10 30 1442 3 120950 3 1000 python3',
    '1540 36789 ' +
      (9876 + secs * 3) +
      ' 201 71999 redis S 1 6 599785472 0 20 1540 3 129831 0 110 redis-server',
    '7982 60191 ' + (993 + secs * 2) + ' 3 2772 root S 1 1 24117248 0 20 7982 1 3918 1 0 sshd',
    '7983 60542 211 6 2025 dev S 7982 1 12582912 0 20 7983 0 2080 0 1000 bash',
    ...(detailed
      ? [
          '[cmdline]',
          '1 150 /sbin/init',
          '2482 50000 nginx: worker process',
          '4316 50110 /usr/bin/node /srv/apps/api/server.js --port 8080 --token fixture-only-token',
          '7401 67521 /usr/lib/postgresql/16/bin/postgres -D /var/lib/postgresql/16/main',
          '1442 36022 /usr/bin/python3 /srv/apps/jobs/报表生成.py --password=fixture-only-pass',
          '1540 36789 /usr/bin/redis-server 127.0.0.1:6379',
          '7982 60191 /usr/sbin/sshd -D',
          // A process disappeared between sampling and reading its arguments.
          '7983 60549 /usr/bin/unrelated-reused-pid',
        ]
      : []),
    '[end]',
    '',
  ].join('\n');
}
// Only the first row of each list is mutable. Every test has its own fixture.
const components = {
  pm2: [
    {
      id: '1',
      name: 'api',
      state: 'online',
      detail: 'fork_mode',
      image: '/srv/apps/api/server.js',
      pid: 4316,
      cpu: 0.7,
      rss: 78426112,
      restarts: 3,
      uptime: 10840,
    },
    {
      id: '2',
      name: 'worker',
      state: 'online',
      detail: 'cluster_mode',
      image: '/srv/apps/worker.js',
      pid: 4324,
      cpu: 2.1,
      rss: 99221504,
      restarts: 0,
      uptime: 86451,
    },
    {
      id: '3',
      name: 'report-job',
      state: 'stopped',
      detail: 'fork_mode',
      image: '/srv/jobs/report.js',
      pid: 0,
      cpu: 0,
      rss: 0,
      restarts: 1,
      uptime: 0,
    },
  ],
  docker: [
    {
      id: 'ca8ef003ca3e13b4d26415ac01127af7e57f80f80e625f288e0590af699620cb',
      name: 'web',
      state: 'running',
      detail: 'Up 3 hours',
      image: 'nginx:alpine',
      ports: '0.0.0.0:8080->80/tcp',
    },
    {
      id: createHash('sha256').update('postgres').digest('hex'),
      name: 'postgres',
      state: 'running',
      detail: 'Up 12 days (healthy)',
      image: 'postgres:16',
      ports: '5432/tcp',
    },
    {
      id: createHash('sha256').update('cache').digest('hex'),
      name: 'cache',
      state: 'exited',
      detail: 'Exited (0) 2 hours ago',
      image: 'redis:7-alpine',
      ports: '',
    },
  ],
};
let nextPid = 5400;
// Check the generated target and name as plain text. Never run the SSH script.
function changeComponent(cmd, tool, action, row) {
  const stop = action === 'stop';
  if (tool === 'pm2') {
    const expected = Buffer.from(row.name).toString('base64');
    const verb = stop ? 'stop' : 'restart';
    if (
      !cmd.includes('pm_rows ' + action + ' ' + row.id + " '" + expected + "' ") ||
      !cmd.includes('pm2 ' + verb + ' ' + row.id + ' ') ||
      (action === 'start' && row.state !== 'stopped')
    )
      return false;
    row.state = stop ? 'stopped' : 'online';
    row.pid = stop ? 0 : nextPid++;
    row.cpu = 0;
    row.rss = stop ? 0 : 48234496;
    row.uptime = 0;
    if (action === 'restart') row.restarts++;
  } else {
    const expected = Array.from(
      Buffer.from(row.name),
      (b) => '\\0' + b.toString(8).padStart(3, '0'),
    ).join('');
    if (
      !cmd.includes("expected=$(printf '%b' '" + expected + "')") ||
      !cmd.includes('docker ' + action + ' ' + row.id + ' ')
    )
      return false;
    row.state = stop ? 'exited' : 'running';
    row.detail = stop ? 'Exited (0) just now' : 'Up Less than a second';
  }
  return true;
}
function component(ch, cmd, tool, action) {
  const rows = components[tool];
  if (action !== 'list' && !changeComponent(cmd, tool, action, rows[0])) {
    ch.exit(71);
  } else {
    for (const row of rows) ch.write(JSON.stringify(row) + '\n');
    ch.exit(0);
  }
  ch.end();
}
function shell(ch, pty) {
  const prompt = '\x1b[1;32mdev@lab\x1b[0m:\x1b[1;34m~\x1b[0m$ ';
  ch.write(
    'Welcome to Ubuntu 24.04 LTS (GNU/Linux 6.8.0 x86_64)\r\nLocal SSH test session\r\n\r\n' + prompt,
  );
  let line = '';
  ch.setEncoding('utf8');
  ch.on('data', (text) => {
    for (const c of text) {
      if (c === '\x04') return ch.end('logout\r\n');
      if (c === '\x03') {
        line = '';
        ch.write('^C\r\n' + prompt);
        continue;
      }
      if (c === '\x7f' || c === '\b') {
        if (line.length) {
          line = line.slice(0, -1);
          ch.write('\b \b');
        }
        continue;
      }
      if (c === '\r' || c === '\n') {
        const cmd = line.trim();
        line = '';
        ch.write('\r\n');
        if (cmd === 'exit') {
          ch.exit(0);
          ch.end('logout\r\n');
          return;
        }
        let result = '';
        if (cmd === 'pwd') result = HOME;
        else if (cmd === 'whoami') result = 'dev';
        else if (cmd === 'hostname') result = 'lab';
        else if (cmd === 'uname -a') result = 'Linux lab 6.8.0 x86_64 GNU/Linux';
        else if (cmd === 'stty size') result = pty.rows + ' ' + pty.cols;
        else if (cmd.startsWith('ls'))
          result = 'Projects  logs  scripts  资料  note.txt  app.toml  data.bin';
        else if (cmd.startsWith('echo ')) result = cmd.slice(5);
        else if (cmd === 'cat note.txt')
          result = files.get(resolve('note.txt'))?.data.toString().trim() || '';
        else if (cmd === 'clear') ch.write('\x1b[2J\x1b[H');
        else if (cmd) result = 'Local test server: simulated shell';
        if (result) ch.write(result.replace(/\r?\n/g, '\r\n') + '\r\n');
        ch.write(prompt);
      } else if (c >= ' ' && line.length < 8192) {
        line += c;
        ch.write(c);
      }
    }
  });
}
// The Rust test owns the temporary folder. Host keys stay in memory.
const folder = process.argv[2];
if (!/^ssh-test-[0-9]+-[0-9]+$/.test(folder))
  throw Error('Launch via cargo test integration_tests -- --ignored');
// ssh2 1.17 can strip a leading zero from a fixed-size Ed25519 public
// key when serializing OpenSSH files. Only use pairs that round-trip.
function freshPair() {
  for (let attempt = 0; attempt < 8; ++attempt) {
    const pair = utils.generateKeyPairSync('ed25519');
    const priv = utils.parseKey(pair.private);
    const pub = utils.parseKey(pair.public);
    if (priv instanceof Error || pub instanceof Error) continue;
    if (priv.getPublicSSH().equals(pub.getPublicSSH())) return pair;
  }
  throw new Error('Unable to produce a valid OpenSSH test key pair');
}
const testKey = freshPair();
const keyFile = path.join(__dirname, '..', '.build', folder, 'dev.key');
fs.writeFileSync(keyFile, testKey.private, { flag: 'wx', mode: 0o600 });
const devKey = utils.parseKey(testKey.public);
function server(hostKey) {
  return new Server({ hostKeys: [hostKey] }, (client) => {
    client.on('authentication', (auth) => {
      if (auth.username === 'dev') {
        if (auth.method === 'password' && auth.password === 'local-test-42') return auth.accept();
        if (
          auth.method === 'publickey' &&
          auth.key.data.equals(devKey.getPublicSSH()) &&
          (!auth.signature || devKey.verify(auth.blob, auth.signature) === true)
        )
          return auth.accept();
      }
      auth.reject(['publickey', 'password']);
    });
    client.on('ready', () => {
      client.on('session', (accept) => {
        const session = accept(),
          pty = { rows: 24, cols: 80 };
        function size(ok, no, info) {
          Object.assign(pty, info);
          ok?.();
        }
        session.on('pty', size).on('window-change', size);
        session.on('env', (ok) => ok?.());
        session.on('shell', (ok) => shell(ok(), pty));
        session.on('sftp', (ok) => sftpServer(ok()));
        session.on('exec', (ok, no, info) => {
          const match = /^# REEF_COMPONENT (pm2|docker) (list|start|stop|restart)\n/.exec(info.command);
          if (match) return component(ok(), info.command, match[1], match[2]);
          if (!info.command.includes('__RUST_SSH_METRICS_V1__')) return no();
          const ch = ok();
          ch.write(sample(info.command.includes('HARBOR_DETAIL=1')));
          ch.exit(0);
          ch.end();
        });
      });
    });
    client.on('error', (e) => {
      // Rejecting the presented fingerprint aborts the peer's handshake.
      if (!['ECONNABORTED', 'ECONNRESET', 'EPIPE'].includes(e.code)) console.error('client', e.message);
    });
  });
}
// Rotation switches to a fresh key at the same endpoint. Only the test
// process can trigger it through the child's stdin, never over SSH.
let current;
const listener = createServer((socket) => current.injectSocket(socket));
function rotate() {
  const hostKey = freshPair().private;
  current = server(hostKey);
  const encoded = utils.parseKey(hostKey).getPublicSSH();
  const fingerprint =
    'SHA256:' + createHash('sha256').update(encoded).digest('base64').replace(/=+$/, '');
  console.log(JSON.stringify({ port: listener.address().port, fingerprint }));
}
listener.listen(0, '127.0.0.1', rotate);
const control = createInterface({ input: process.stdin });
control.on('line', (line) => {
  if (line === 'rotate') rotate();
});
control.on('close', () => process.exit(0));
