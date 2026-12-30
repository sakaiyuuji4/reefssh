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
put('logs/app.toml', '[server]\nport = 9000\n');
put('app.toml', '[server]\nport = 8080\n');
put('.config/readonly.txt', 'protected\n');
put('.bashrc', 'export LANG=C.UTF-8\n');
put('data.bin', Buffer.from([0xff, 0x00, 0x07, 0x08, 0x09]));
put('/etc/hostname', 'lab\n');
put('/boot/config-6.8.0', '# Linux kernel config\n');
put('/tmp/mixed');
for (const width of [1,4,16]) {
  put('/tmp/parallel-' + width);
  for (let i=0; i<16; i++) put('/tmp/parallel-' + width + '/' + i, 'file-' + i);
}
put('/tmp/mixed/empty');
put('/tmp/mixed/NUL.txt', 'reserved name');
put('/tmp/mixed/..\\outside.txt', 'one component');
put('/tmp/mixed/link', '../secret').mode = 0o120777;
put('/tmp/mixed/pipe', '').mode = 0o10644;
put('/tmp/upload');
put('/tmp/colored.log', '\x1b[32m服务已启动\x1b[0m\n普通日志\n');
put('/tmp/edit');
const editPath = '/tmp/edit/config.yaml';
const editWrites = [];
let rejectEditPublish = false;
let saveFault = '';
const emptyTraffic = () => ({ read: 0, write: 0, readRequests: 0, writeRequests: 0 });
let saveTraffic = emptyTraffic();
const nativeSave = () => saveFault.startsWith('sftp-only') || saveFault === 'bare-linux';
// Keep the BOM, CRLF, multibyte offsets and unterminated last line visible to
// the test independently of any normalization performed by the text editor.
put(editPath, '\uFEFF' + Array.from({ length: 24 }, (_, i) => '行 ' + (i + 1)).join('\r\n')).mode = 0o100640;
put('/tmp/move');
put('/tmp/move/other-volume');
put('/tmp/move/alias', '/home/dev/scripts').mode = 0o120777;
put('/tmp/move/timeout.txt', 'moved once\n');
const lostMode = put('/tmp/move/mode-timeout.txt', 'unchanged\n');
// Keep open handles valid while another writer changes the path or link.
const replacedFile = put('/tmp/editor-replaced', 'base\n');
const lostWrite = put('/tmp/editor-timeout', 'base\n');
const linkSource = put('/tmp/editor-source', 'base\n');
put('/tmp/editor-other', 'draft contents\n');
put('/tmp/editor-link', 'editor-source').mode = 0o120777;
let linkTarget = '/tmp/editor-source';
const follow = (name) => {
  const path = resolve(name);
  if (path === '/tmp/move/alias') return '/home/dev/scripts';
  return path === '/tmp/editor-link' ? linkTarget : path;
};
const binary = Buffer.alloc(512 * 1024);
for (let i = 0; i < binary.length; i++) binary[i] = i % 251;
put('/tmp/paced.bin', binary);
const retryFile = put('/tmp/retry.bin', binary);
let lostOnce = false;
let replayBytes = 0;
// The SSH client can only read the log. The fixture's private stdin pipe
// controls when its writer appends, truncates or replaces the file.
const previewPath = '/tmp/foo.txt';
const logLines = (start, count, tag = 'line') =>
  Buffer.from(Array.from({ length: count }, (_, i) => tag + ' ' + (start + i) + '\n').join(''));
let logCount = 12345;
const previewIO = { bytes: 0, stats: 0, opens: 0, reads: 0 };
let missingPreviewOnce = false;
let liveTail, rejectTail = false;
let tailStarts = 0, tailStops = 0;
function startTail(ch) {
  let input = '';
  ch.on('data', (buf) => {
    input += buf;
    const [offset, path, end] = input.split('\n');
    if (end === undefined) return;
    if (path !== previewPath || !/^[1-9]\d*$/.test(offset) || liveTail) return ch.end();
    liveTail = ch;
    ch.write('REEF_');
    ch.write('TAIL_V1\n');
    const data = files.get(path).data.subarray(Number(offset) - 1);
    ch.write(data.subarray(0, 1));
    ch.write(data.subarray(1));
  });
  ch.once('close', () => {
    if (liveTail === ch) liveTail = undefined;
    tailStops++;
  });
}
put(previewPath, logLines(1, logCount)).mode = 0o100444;
put('/tmp/denied.txt', 'not readable\n').mode = 0o100000;
function updateLog(action) {
  const file = files.get(previewPath);
  let appended;
  if (action === 'append' || action === 'append-burst') {
    const count = action === 'append' ? 2 : 20000;
    appended = logLines(logCount + 1, count);
    file.data = Buffer.concat([file.data, appended]);
    logCount += count;
  } else if (action === 'truncate-preview') {
    logCount = 25;
    file.data = logLines(1, logCount);
  } else {
    if (action === 'clear-preview') logCount = 0;
    put(previewPath, logLines(1, logCount, 'roll')).mode = file.mode;
  }
  files.get(previewPath).mtime = action === 'rotate-same-stamp' ? file.mtime : file.mtime + 1;
  if (liveTail) {
    if (appended) {
      liveTail.write(appended);
    } else {
      liveTail.stderr.write('file replaced\n');
      if (logCount) liveTail.write(files.get(previewPath).data);
    }
  }
  console.log(JSON.stringify({ lines: logCount }));
}
const attrs = (f) => ({
  size: f.dir ? 4096 : f.data.length,
  mode: f.mode ?? (f.dir ? 0o40755 : 0o100644),
  uid: 1000,
  gid: f.gid ?? 1000,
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
function changeEditInPlace(file = files.get(editPath)) {
  // Same size and mtime: metadata alone cannot detect this conflict.
  file.data = Buffer.from(file.data.toString().replace('行 4\r\n', '行 9\r\n'));
}
function openSshSaveExtensions(s) {
  const rename = 'posix-rename@openssh.com';
  const link = 'hardlink@openssh.com';
  const extensions = saveFault === 'sftp-only-no-hardlink' ? [rename] : [rename, link];
  // ssh2 1.17 handles EXTENDED but hardcodes an empty SFTP v3 VERSION.
  // Extend only the first packet on this channel, never the shared protocol.
  const protocol = s._protocol;
  s._protocol = Object.create(protocol);
  s._protocol.channelData = (id, version) => {
    s._protocol = protocol;
    if (version.length !== 9 || version[4] !== 2 || version.readUInt32BE(5) !== 3)
      throw new Error('Unexpected ssh2 VERSION packet');
    const strings = extensions.flatMap((name) => [name, '1']).map((value) => {
      const buf = Buffer.alloc(4 + Buffer.byteLength(value));
      buf.writeUInt32BE(buf.length - 4);
      buf.write(value, 4);
      return buf;
    });
    const packet = Buffer.concat([version, ...strings]);
    packet.writeUInt32BE(packet.length - 4);
    s.outgoing.window -= packet.length - version.length;
    protocol.channelData(id, packet);
  };
  // Even advertised hard links and POSIX rename are not conditional replacement.
  s.on('EXTENDED', (id, name) => {
    editWrites.push(name);
    s.status(id, S.OP_UNSUPPORTED);
  });
}
function sftpServer(s) {
  if (saveFault.startsWith('sftp-only')) openSshSaveExtensions(s);
  // Generate these listings one reply at a time. The server deliberately
  // rejects looking past the client's budget or leaking a directory handle.
  if (!files.has('/tmp/opaque')) put('/tmp/opaque', 'unchanged\n');
  for (const dir of ['/tmp/pages', '/tmp/large-tree', '/tmp/limit']) put(dir);
  const handles = new Map();
  let seq = 0;
  const status = (id, code = S.OK) => s.status(id, code);
  const missing = (id) => status(id, S.NO_SUCH_FILE);
  const fail = (id) => status(id, S.FAILURE);
  const denied = (id) => s.status(id, S.PERMISSION_DENIED, 'Permission denied');
  const readOnly = (name) => name === previewPath || name === '/home/dev/.config' || name.startsWith('/home/dev/.config/');
  function handle(id, name, flags) {
    // Preserve the original four-byte rollover at 128, then exercise
    // variable-length handles containing NULs and non-UTF-8 octets.
    const serial = Buffer.alloc(4);
    serial.writeUInt32BE(++seq);
    const h = seq <= 132 ? serial : Buffer.concat([Buffer.from([0xff, 0, 0x80, 0xf8]), serial, Buffer.alloc(seq % 17)]);
    handles.set(h.toString('hex'), { name, flags, file: files.get(name) });
    s.handle(id, h);
  }
  const get = (h) => handles.get(h.toString('hex'));
  const stat = (id, name) => {
    const n = resolve(name);
    if (n === previewPath) {
      previewIO.stats++;
      if (missingPreviewOnce) {
        missingPreviewOnce = false;
        return missing(id);
      }
    }
    const file = files.get(n);
    if (file) s.attrs(id, attrs(file));
    else missing(id);
  };
  const set = (id, file, a) => {
    if (!file) return missing(id);
    if (nativeSave() && file === files.get(editPath)) editWrites.push('setstat');
    if (a.mode !== undefined) {
      // A chmod request should send permission bits only, not file type,
      // size, timestamps or owner information copied from an earlier stat.
      if (a.mode > 0o7777 || [a.size, a.mtime, a.atime, a.uid, a.gid].some((v) => v !== undefined))
        return fail(id);
      file.mode = (attrs(file).mode & 0o170000) | a.mode;
      if (file === lostMode && !file.dropped) {
        file.dropped = true;
        return; // Apply the mode but lose the SETSTAT reply.
      }
    }
    if (a.size !== undefined && !resize(file, a.size)) return fail(id);
    if (a.mtime !== undefined) file.mtime = a.mtime;
    status(id);
  };
  s.on('REALPATH', (id, name) => {
    const filename = follow(name),
      f = files.get(filename);
    if (!f) return missing(id);
    s.name(id, [{ filename, longname: filename, attrs: attrs(f) }]);
  });
  s.on('STAT', (id, name) => stat(id, follow(name))).on('LSTAT', stat);
  s.on('FSTAT', (id, h) => (get(h) ? s.attrs(id, attrs(get(h).file)) : fail(id)));
  s.on('SETSTAT', (id, name, a) => {
    const n = follow(name);
    if (readOnly(n)) return denied(id);
    set(id, files.get(n), a);
  });
  s.on('FSETSTAT', (id, h, a) => {
    const item = get(h);
    if (nativeSave() && a.uid !== undefined) {
      // dev belongs to both groups, but may not change the owner.
      const { uid, gid, ...rest } = a;
      if (!item || !(item.flags & F.WRITE) || uid !== 1000 || gid !== 1001) return denied(id);
      item.file.gid = gid;
      return set(id, item.file, rest);
    }
    set(id, item?.file, a);
  });
  s.on('OPENDIR', (id, name) => {
    const n = resolve(name);
    if ([...handles.values()].some(({ name }) => name === '/tmp/large-tree' || name === '/tmp/limit'))
      return fail(id);
    if (!files.get(n)?.dir) return missing(id);
    handle(id, n, 0);
  });
  s.on('READDIR', (id, h) => {
    const d = get(h);
    if (!d?.file.dir) return fail(id);
    if (['/tmp/pages', '/tmp/large-tree', '/tmp/limit'].includes(d.name)) {
      d.offset ??= 0;
      if (d.name === '/tmp/pages' && d.offset >= 605) return status(id, S.EOF);
      if (d.offset >= (d.name === '/tmp/large-tree' ? 1800 : 50200)) return fail(id);
      const page = [];
      const size = d.name === '/tmp/pages' ? Math.min(121, 605 - d.offset) : 200;
      for (let i = 0; i < size; i++) {
        const filename = 'folder-' + d.offset++;
        page.push({ filename, longname: filename, attrs: attrs(d.file) });
      }
      return s.name(id, page);
    }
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
  s.on('OPEN', (id, name, flags, requested) => {
    const n = follow(name);
    if (n === previewPath) previewIO.opens++;
    if (n === '/tmp/denied.txt') return denied(id);
    if (readOnly(n) && flags & (F.WRITE | F.CREAT | F.TRUNC | F.APPEND)) return denied(id);
    let file = files.get(n);
    if (nativeSave() && n === editPath && flags & F.TRUNC) editWrites.push('truncate');
    // A competing writer creates this file between the client's stat and OPEN.
    if (!file && n === '/tmp/move/create-race.txt' && flags & F.CREAT) file = put(n, 'other writer\n');
    if (file && flags & F.EXCL && flags & F.CREAT) return s.status(id, S.FAILURE, 'File exists');
    if (file?.dir) return fail(id);
    if (!file) {
      if (!(flags & F.CREAT) || !files.get(posix.dirname(n))?.dir) return missing(id);
      file = put(n, '');
      file.mode = 0o100000 | ((requested?.mode ?? 0o644) & 0o777);
    }
    if (flags & F.TRUNC && flags & F.WRITE) resize(file, 0);
    handle(id, n, flags);
  });
  const waiting = new Map();
  s.on('READ', (id, h, off, n) => {
    const item = get(h);
    if (!item || !(item.flags & F.READ)) return fail(id);
    if (item.name === previewPath) previewIO.reads++;
    const { data } = item.file;
    if (off >= data.length) return status(id, S.EOF);
    const parallel = /^\/tmp\/parallel-(1|4|16)\//.exec(item.name);
    if (parallel && !off && !item.released) {
      item.released = true;
      waiting.set(item.name, [id, data]);
      if (waiting.size === Number(parallel[1])) {
        for (const [request, bytes] of waiting.values()) s.data(request, bytes);
        waiting.clear();
      }
      return;
    }
    // No timers: four requests must arrive before any reply can unblock
    // the first read. Reply backwards, including a short first block.
    if (item.name === '/var/log/window.bin' && !item.ready) {
      item.reads ??= [];
      item.reads.push([id, data.subarray(off, off + (off ? n : Math.min(n, 201)))]);
      if (item.reads.length === 4) {
        item.ready = true;
        for (const [request, bytes] of item.reads.reverse()) s.data(request, bytes);
      }
      return;
    }
    if (item.file === retryFile) {
      // Inject one synthetic transport error halfway through the first copy.
      // Keep the SSH session alive and retain this state across SFTP channels.
      const halfway = data.length / 2;
      if (!lostOnce && off >= halfway) {
        lostOnce = true;
        return status(id, S.CONNECTION_LOST);
      }
      // Allow verification reads after the retry but reject a full restart.
      if (lostOnce && off < halfway) {
        replayBytes += n;
        if (replayBytes > 64 * 1024) return fail(id);
      }
    }
    const chunk = data.subarray(off, off + n);
    if (item.name === editPath || item.name.endsWith('.copy')) saveTraffic.readRequests++;
    if (!item.ready && ((item.name.endsWith('.copy') && saveFault === 'sftp-only-window') ||
          (item.name === editPath && saveFault === 'editor-window'))) {
      item.reads ??= [];
      const sent = off ? chunk : chunk.subarray(0, 153);
      saveTraffic.read += sent.length;
      item.reads.push([id, sent]);
      if (item.reads.length === 4) {
        item.ready = true;
        for (const [request, bytes] of item.reads.reverse()) s.data(request, bytes);
      }
      return;
    }
    if (item.name === editPath || item.name.endsWith('.copy')) saveTraffic.read += chunk.length;
    if (item.name === previewPath) previewIO.bytes += chunk.length;
    s.data(id, chunk);
  });
  s.on('WRITE', (id, h, off, b) => {
    const item = get(h);
    if (!item || !(item.flags & F.WRITE)) return fail(id);
    const f = item.file;
    if (/\.(part|copy)$/.test(item.name) && item.name.startsWith('/tmp/edit/')) {
      saveTraffic.write += b.length;
      saveTraffic.writeRequests++;
      if (saveFault === 'write-error' || saveFault === 'sftp-only-write-error') {
        resize(f, Math.min(8192, b.length));
        b.copy(f.data);
        return fail(id);
      }
    }
    const gapTest = item.name.startsWith('/boot/grub2/.reefssh-');
    if ((gapTest || item.name.startsWith('/var/log/.reefssh-')) &&
        off < 4 * 32768 && !(item.flags & F.APPEND)) {
      if (off + b.length > f.data.length && !resize(f, off + b.length)) return fail(id);
      // Leave a hole inside block 2 but preserve the start, middle and end
      // samples. A resume based on size plus those probes would publish it.
      const gap = gapTest && off === 32768;
      b.copy(f.data, off + (gap ? 8192 : 0), gap ? 8192 : 0);
      item.writes ??= [];
      item.writes.push([id, gap ? S.CONNECTION_LOST : S.OK]);
      if (item.writes.length === 4) {
        for (const [request, code] of item.writes.reverse()) status(request, code);
      }
      return;
    }
    if (f === replacedFile && off === 0) put(item.name, 'other contents\n');
    if (f === linkSource && off === 0) linkTarget = '/tmp/editor-other';
    if (item.flags & F.APPEND) off = f.data.length;
    // Simulate a lost upload channel. Reject all its outstanding writes
    // together so that only a contiguous prefix survives on the server.
    if (item.name.startsWith('/tmp/upload/') && off >= 256 * 1024 && !(item.flags & F.APPEND))
      return s.status(id, S.CONNECTION_LOST, 'Connection lost: upload interrupted');
    if (off + b.length > f.data.length && !resize(f, off + b.length)) return fail(id);
    if (item.name === editPath || (nativeSave() && f === files.get(editPath)))
      editWrites.push([off, b.length]);
    b.copy(f.data, off);
    f.mtime = now();
    if (f === lostWrite && !f.dropped) {
      f.dropped = true;
      return; // The bytes arrived, but the client's write acknowledgement never will.
    }
    status(id);
  });
  s.on('CLOSE', (id, h) => {
    if (!get(h)) return fail(id);
    handles.delete(h.toString('hex'));
    status(id);
  });
  s.on('MKDIR', (id, name) => {
    const n = resolve(name);
    if (readOnly(n)) return denied(id);
    if (files.has(n) || !files.get(posix.dirname(n))?.dir) return fail(id);
    put(n);
    status(id);
  });
  s.on('REMOVE', (id, name) => {
    const n = resolve(name);
    if (nativeSave() && n === editPath) editWrites.push('remove');
    if (readOnly(n)) return denied(id);
    if (files.get(n)?.dir || !files.delete(n)) return fail(id);
    status(id);
  });
  s.on('RENAME', (id, from, to) => {
    const a = resolve(from),
      b = resolve(to),
      parent = posix.dirname(b);
    if (!files.has(a) || !files.get(parent)?.dir) return missing(id);
    if (a === '/' || files.has(b) || b.startsWith(a + '/')) return fail(id);
    if (readOnly(a) || readOnly(b)) return denied(id);
    if (a === editPath || b === editPath) return fail(id);
    if (parent === '/tmp/move/other-volume') return s.status(id, S.FAILURE, 'Invalid cross-device link');
    // SFTP v3 RENAME preserves the source object and any directory descendants.
    for (const [name, file] of [...files]) {
      if (name !== a && !name.startsWith(a + '/')) continue;
      files.set(b + name.slice(a.length), file);
      files.delete(name);
    }
    if (a === '/tmp/move/timeout.txt') return; // Successful rename, missing acknowledgement.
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
function shell(ch, pty, state) {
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
        if (cmd === 'pwd') result = state.cwd;
        else if (cmd.startsWith('cd ')) {
          const target = posix.resolve(state.cwd, cmd.slice(3));
          if (files.get(target)?.dir) state.cwd = target;
          else result = 'cd: no such directory';
        }
        else if (cmd === 'whoami') result = 'dev';
        else if (cmd === 'hostname') result = 'lab';
        else if (cmd === 'uname -a') result = 'Linux lab 6.8.0 x86_64 GNU/Linux';
        else if (cmd === 'stty size') result = pty.rows + ' ' + pty.cols;
        // Report via the fixture pipe, independent of the blocked PTY output.
        else if (cmd === 'probe-input') console.log(JSON.stringify([pty.rows, pty.cols]));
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
// Emulate the fixed splice protocol. Never run client-supplied shell code.
function editServer(ch) {
  const hash = data => createHash('sha256').update(data).digest('hex');
  let spec, old, proposed, backup, before;
  const finish = code => { ch.write(code); ch.exit(0); ch.end(); };
  if (saveFault === 'unsupported' || saveFault === 'bare-linux') return finish('U');
  ch.write('R');
  let path;
  const input = createInterface({input: ch});
  input.on('line', line => {
    if (!spec) {
      if (path === undefined) { path = line; return; }
      const [stem,size,uid,gid,mode,mtime,offset,remove,length,expected,digest] = line.split(' ');
      if (!/^\.reefssh-[a-f0-9]{32}$/.test(stem)) return finish('C');
      spec = { path, stem, size:+size, offset:+offset, remove:+remove, length:+length, expected, digest };
      const base = posix.join(posix.dirname(spec.path), spec.stem);
      const delta = files.get(base + '.part');
      backup = base + '.bak';
      old = files.get(spec.path);
      if (!old || !delta || delta.data.length !== spec.length || hash(delta.data) !== spec.digest) return finish('E');
      before = hash(old.data);
      const end = spec.offset + spec.remove;
      if (old.data.length !== spec.size || hash(old.data.subarray(spec.offset, end)) !== spec.expected) return finish('C');
      const data = Buffer.concat([old.data.subarray(0,spec.offset), delta.data, old.data.subarray(end)]);
      proposed = { ...old, data, mtime: now() };
      if (saveFault === 'heartbeat' || saveFault === 'hold-prepare') {
        const timer = setInterval(() => ch.write('.'), 250);
        if (saveFault === 'heartbeat') setTimeout(() => { clearInterval(timer); ch.write('P'); }, 2100);
        ch.once('close', () => clearInterval(timer));
      } else if (saveFault === 'slow') setTimeout(() => ch.write('P'), 220);
      else ch.write('P');
    } else if (line === 'commit') {
      if (rejectEditPublish) { rejectEditPublish = false; return finish('E'); }
      if (old === replacedFile) put(spec.path, 'other contents\n');
      if (old === linkSource) linkTarget = '/tmp/editor-other';
      if (saveFault === 'concurrent') old.data = Buffer.concat([old.data, Buffer.from('concurrent append\n')]);
      if (saveFault === 'lost-before') { ch.end(); return; }
      if (files.get(spec.path) !== old || before !== hash(old.data) || old === linkSource) return finish('C');
      if (saveFault === 'exchange-unavailable') return finish('U');
      if (saveFault === 'exchange-race') {
        const other = { ...old, data:Buffer.from(old.data) };
        changeEditInPlace(other);
        files.set(spec.path, other);
      }
      files.set(backup, files.get(spec.path));
      files.set(spec.path, proposed);
      if (files.get(backup) !== old) return finish('C');
      if (old === lostWrite) return; // Lost exchange acknowledgement.
      if (saveFault === 'lost-after') { ch.end(); return; }
      ch.write('X');
    } else if (line === 'finish') {
      if (files.get(backup) !== old || files.get(spec.path) !== proposed || before !== hash(old.data)) return finish('C');
      files.delete(backup);
      finish('S');
    }
  });
}

const requests = { light: 0, full: 0, sftp: 0 };
let rejectSftpOnce = false;
let rejectCwdOnce = false;

// This account accepts only keyboard-interactive. Each round needs exactly
// one response packet, even when the client asks its user one question at a time.
function interactiveLogin(auth) {
  const reject = () => auth.reject(['keyboard-interactive']);
  if (auth.method !== 'keyboard-interactive') return reject();
  const prompts = [
    { prompt: 'Password: ', echo: false },
    { prompt: '验证码: ', echo: true },
  ];
  auth.prompt(prompts, 'Loopback', 'Two factors', (answers) => {
    if (answers instanceof Error) return; // The client canceled the prompt.
    if (answers.length !== 2 || answers[0] !== 'local-test-42' || answers[1] !== '00127635')
      return reject();
    auth.prompt({ prompt: 'Confirmation code: ', echo: false }, (confirmation) => {
      if (confirmation instanceof Error) return;
      if (confirmation.length !== 1 || confirmation[0] !== 'fixture-confirm') return reject();
      auth.accept();
    });
  });
}

function server(hostKey) {
  return new Server({ hostKeys: [hostKey] }, (client) => {
    client.on('authentication', (auth) => {
      if (auth.username === 'mfa') return interactiveLogin(auth);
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
      const state = { cwd: HOME };
      const frp = require('./frp_fixture.cjs')(client, folder);
      client.on('session', (accept) => {
        const session = accept(),
          pty = { rows: 24, cols: 80 };
        function size(ok, no, info) {
          Object.assign(pty, info);
          ok?.();
        }
        session.on('pty', size).on('window-change', size);
        session.on('env', (ok) => ok?.());
        session.on('shell', (ok) => shell(ok(), pty, state));
        session.on('sftp', (ok, reject) => {
          requests.sftp++;
          if (rejectSftpOnce) {
            rejectSftpOnce = false;
            return reject();
          }
          sftpServer(ok());
        });
        session.on('exec', (ok, no, info) => {
          if (info.command.startsWith('# REEFSSH_FRP_')) {
            if (holdFrpDetection && info.command.startsWith('# REEFSSH_FRP_FIND_V1')) {
              const ch = ok();
              console.log('{"detecting":true}');
              releaseFrpDetection = () => frp(ch, info.command);
              return;
            }
            return frp(ok(), info.command);
          }
          if (info.command.startsWith('# REEFSSH_FILE_TAIL_V1\n')) {
            tailStarts++;
            if (rejectTail || info.command.includes(previewPath) ||
                !info.command.includes('tail -F -c "+$offset" -- "$file"')) return no();
            return startTail(ok());
          }
          if (info.command.startsWith("sh -c '# unitlogs fixture\n' -- terminal ")) {
            if (!info.command.endsWith("target=" + "a".repeat(64) + " name=api shell=sh root=0"))
              return no();
            const ch = ok();
            ch.write('容器 ' + pty.rows + ' ' + pty.cols);
            ch.on('data', (buf) => {
              if (buf.toString() === 'fail\r') {
                ch.exit(19);
                return ch.end('最后一行诊断\r\n');
              }
              if (buf.toString() === 'eof\r') return ch.eof(); // wait for the client to close
              console.log(JSON.stringify([pty.rows, pty.cols, buf.toString()]));
              ch.write(Buffer.from([0xff, 0]));
            });
            ch.once('close', () => console.log('terminal-closed'));
            return;
          }
          if (info.command.startsWith('# REEFSSH_USAGE\n')) {
            const ch = ok();
            const denied = info.command.includes("p='/restricted'");
            if (denied) ch.stderr.write('du: Permission denied\n');
            ch.write('1536\t/tmp\n');
            ch.exit(denied ? 1 : 0);
            ch.end();
            return;
          }
          if (info.command.startsWith('# REEF_COMPONENT unitlogs logs\n')) {
            if (!info.command.includes('\nsh -s -- logs follow=1 ') ||
                !info.command.includes(' lines=200 name=api target=abc')) return no();
            const ch = ok();
            let source = '';
            ch.on('data', (buf) => { source += buf; });
            ch.once('end', () => {
              if (source !== '# unitlogs fixture\n') return ch.end();
              const data = Buffer.from('REEF_TEXT\n容器启动 🐳\r\n');
              ch.write(data.subarray(0, 11)); // Split the first UTF-8 character.
              ch.write(data.subarray(11));
              ch.once('close', () => console.log('stream-closed'));
            });
            return;
          }
          if (info.command.startsWith('# REEFSSH_CWD\n')) {
            if (rejectCwdOnce) {
              rejectCwdOnce = false;
              return no();
            }
            const ch = ok();
            ch.write(`REEFSSH_CWD 123 ${state.cwd}\n`);
            ch.exit(0);
            return ch.end();
          }
          if (info.command.startsWith('# REEFSSH_SAFE_SAVE_V2\n')) {
            if (saveFault.startsWith('sftp-only') || !info.command.includes('sha256sum') ||
                info.command.includes('python3')) return no();
            return editServer(ok());
          }
          if (info.command.includes('__REEFSSH_LOAD__')) {
            requests.light++;
            if (
              !info.command.includes('read -r l1 l5 l15 unused < /proc/loadavg') ||
              info.command.includes('__RUST_SSH_METRICS_V1__')
            ) return no();
            const ch = ok();
            ch.write('__REEFSSH_LOAD__ 0.12 0.34 0.56\n');
            ch.exit(0);
            ch.end();
            return;
          }
          if (info.command.startsWith('# REEFSSH_STOP_V1\n')) {
            // Simulate the identity check and result. No real process is touched.
            requests.stop = (requests.stop || 0) + 1;
            const stop = /^# REEFSSH_STOP_V1\npid=(\d+) start=(\d+)\n/.exec(info.command);
            if (!stop || !info.command.includes('/proc/$pid/stat') ||
                !info.command.includes('kill -TERM "$pid"')) return no();
            const [, pid, start] = stop;
            let result = 'GONE';
            if (pid === '4316') result = start === '50110' ? 'SENT' : 'CHANGED';
            if (pid === '7401') result = 'DENIED';
            if (pid === '2482') result = 'UNAVAILABLE';
            const ch = ok();
            ch.write('__REEFSSH_STOP__ ' + result + '\n');
            ch.exit(0);
            return ch.end();
          }
          if (!info.command.includes('__RUST_SSH_METRICS_V1__')) return no();
          requests.full++;
          const ch = ok();
          let raw = sample(info.command.includes('HARBOR_DETAIL=1'));
          if (!info.command.includes('/proc/[0-9]*/stat')) {
            raw = raw.split('[df]\n')[0] + '[df]\n[proc]\n[end]\n';
          } else if (!info.command.includes('[proc3]')) {
            const [base, rows] = raw.split('[proc3]\n');
            const compact = rows.split('[end]')[0].trim().split('\n').map((row) => {
              const f = row.split(' ');
              return [...f.slice(0, 5), '?', f[6], ...f.slice(17)].join(' ');
            });
            raw = base + '[proc]\n' + compact.join('\n') + '\n[end]\n';
          }
          ch.write(raw);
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
let holdFrpDetection = false, releaseFrpDetection;
control.on('line', (line) => {
  if (line === 'frp-hold') { holdFrpDetection = true; console.log('{}'); }
  if (line === 'frp-release') {
    holdFrpDetection = false;
    releaseFrpDetection();
    releaseFrpDetection = undefined;
    console.log('{}');
  }
  if (line === 'rotate') rotate();
  if (line === 'requests') console.log(JSON.stringify(requests));
  if (line === 'reject-cwd-once') {
    rejectCwdOnce = true;
    console.log(JSON.stringify({armed: true}));
  }
  if (line === 'reject-sftp-once') {
    rejectSftpOnce = true;
    console.log(JSON.stringify({armed: true}));
  }
  if (line === 'preview-reads') console.log(JSON.stringify(previewIO));
  if (line === 'preview-missing-once') { missingPreviewOnce = true; console.log('{}'); }
  if (line === 'tail-state') console.log(JSON.stringify({ active: !!liveTail, starts: tailStarts, stops: tailStops }));
  if (line === 'tail-reject') { rejectTail = true; console.log('{}'); }
  if (line === 'tail-drop') { liveTail.end(); console.log('{}'); }
  if (line === 'tail-prefix' || line === 'tail-suffix') {
    const message = Buffer.from('中文日志 🐳\r\n');
    const part = line === 'tail-prefix' ? message.subarray(0, 5) : message.subarray(5);
    const log = files.get(previewPath);
    log.data = Buffer.concat([log.data, part]);
    if (liveTail) liveTail.write(part);
    console.log('{}');
  }
  if (line === 'edit-reject') rejectEditPublish = true;
  if (line.startsWith('fault:')) {
    saveFault = line.slice(6);
    if (nativeSave()) files.get(editPath).gid = 1001;
    if (saveFault === 'large' || saveFault === 'sftp-only-window') files.get(editPath).data = Buffer.from('a\n'.repeat(524288));
    if (saveFault === 'editor-window') files.get(editPath).data = Buffer.from('0123456789abcdef\n'.repeat(16384));
    if (saveFault === 'write-error') files.get(editPath).data = Buffer.from('a'.repeat(24575) + '\n');
    console.log(JSON.stringify({ armed: true }));
  }
  if (line === 'edit-reset') { saveTraffic = emptyTraffic(); console.log('{}'); }
  if (line === 'edit-traffic') console.log(JSON.stringify({ ...saveTraffic, length: files.get(editPath).data.length }));
  if (line === 'edit-backup') console.log(JSON.stringify({ text: [...files].find(([k])=>k.endsWith('.bak'))?.[1].data.toString() }));
  if (line === 'edit-copy') {
    const [path, file] = [...files].find(([k]) => k.endsWith('.copy')) || [];
    console.log(JSON.stringify(file ? { path, mode: file.mode, size: file.data.length,
      text: file.data.toString('utf8', 0, 4096) } : {}));
  }
  if (line === 'edit-reject' || line === 'edit-armed') console.log(JSON.stringify({ armed: rejectEditPublish }));
  if (line === 'edit-snapshot' || line === 'edit-concurrent') {
    const file = files.get(editPath);
    if (line === 'edit-concurrent') changeEditInPlace();
    const names = [...files.keys()].filter((name) => name.startsWith('/tmp/edit/'));
    const { mode, uid, gid } = attrs(file);
    console.log(JSON.stringify({ text: file.data.toString(), mode, uid, gid, names, writes: editWrites }));
  }
  if (['append', 'append-burst', 'truncate-preview', 'rotate-preview', 'rotate-same-stamp', 'clear-preview'].includes(line)) updateLog(line);
});
control.on('close', () => process.exit(0));
