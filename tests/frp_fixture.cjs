'use strict';
// Optional loopback FRP integration. Never execute the incoming shell command.
// Reconstruct only the fixed, loopback-only test configuration from its ports.
const fs = require('node:fs');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');
const addr = '127.0.0.1';
const pipe = (ch, socket) => {
  ch.on('error', () => socket.destroy()).on('close', () => socket.destroy());
  socket.on('error', () => ch.close()).on('close', () => ch.close());
  ch.pipe(socket).pipe(ch);
};
module.exports = (client, folder) => {
  let listener, control, child;
  const ports = path.resolve(__dirname, '../.build', folder, 'direct.json');
  const direct = fs.existsSync(ports) ? JSON.parse(fs.readFileSync(ports, 'utf8')) : {};
  client.on('tcpip', (accept, reject, info) => {
    if (info.destIP !== addr || (info.destPort !== control && info.destPort !== direct.service)) return reject();
    pipe(accept(), net.connect(info.destPort, addr));
  });
  client.on('request', (accept, reject, name, info) => {
    if (info?.bindAddr !== addr) return reject?.();
    if (name === 'tcpip-forward' && (info.bindPort === 0 || info.bindPort === direct.listener) && !listener) {
      listener = net.createServer((socket) => {
        client.forwardOut(addr, listener.address().port, addr, socket.remotePort,
          (err, ch) => err ? socket.destroy() : pipe(ch, socket));
      });
      listener.once('error', () => { listener = undefined; reject(); });
      listener.listen(info.bindPort, addr, () => accept(listener.address().port));
    } else if (name === 'cancel-tcpip-forward' && info.bindPort === listener?.address()?.port) {
      listener.close();
      listener = undefined;
      accept();
    } else reject?.();
  });
  client.once('close', () => { listener?.close(); child?.kill(); });
  return (channel, command) => {
    if (command.startsWith('# REEFSSH_FRP_FIND_V1\n')) {
      channel.write('REEF_frpc=/test/frpc\nREEF_frps=/test/frps\nREEF_FRP_DONE\n');
      channel.exit(0);
      return channel.end();
    }
    let input = '';
    if (command.startsWith('# REEFSSH_FRP_VERIFY_V1\n')) {
      channel.on('data', (chunk) => { input += chunk; });
      channel.on('end', () => {
        const lines = input.split('\n');
        for (const [i, role] of ['frpc', 'frps'].entries()) {
          if (!lines[i] || lines[i] === '/manual tools/' + role) {
            channel.write('REEF_OK_' + role + '\n');
          }
        }
        channel.exit(0);
        channel.end();
      });
      return;
    }
    if (!process.env.REEFSSH_TEST_FRP_DIR || !command.startsWith('# REEFSSH_FRP_RUN_V1\n')) {
      return channel.close();
    }
    // Emulate the remote script's loopback-only control connection.
    const env = { ...process.env };
    for (const key of Object.keys(env)) {
      if (/^(http|https|all)_proxy$/i.test(key)) delete env[key];
    }
    channel.on('data', (chunk) => {
      input += chunk;
      if (!input.endsWith('REEF_END\n') || child) return;
      // Require the persisted override for frps and automatic discovery for frpc.
      const role = input.startsWith('/manual tools/frps\n') ? 'frps'
        : input.startsWith('/test/frpc\n') ? 'frpc' : null;
      const token = /auth.token = "([0-9a-f]{64})"/.exec(input)?.[1];
      if (!role || !token) return channel.close();
      const port = key => {
        const p = Number(new RegExp('^' + key + ' = (\\d+)$','m').exec(input)?.[1]);
        if (!p || p > 65535) throw Error('bad test port');
        return p;
      };
      let config = 'auth.token = "' + token + '"\nlog.disablePrintColor = true\n';
      if (role === 'frps') {
        control = port('bindPort');
        config += 'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = ' + control + '\n';
      } else {
        const server = port('serverPort');
        if (server !== listener?.address()?.port) throw Error('wrong SSH listener');
        config += 'serverAddr = "127.0.0.1"\nserverPort = ' + server + '\n[[proxies]]\nname="test"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort=' + port('localPort') + '\nremotePort=' + port('remotePort') + '\n';
      }
      const file = path.resolve(__dirname, '../.build', folder, 'test-' + role + '.toml');
      fs.writeFileSync(file, config, {mode:0o600});
      const exe = path.join(process.env.REEFSSH_TEST_FRP_DIR, role + (process.platform === 'win32' ? '.exe' : ''));
      const proc = child = spawn(exe, ['-c',file], {env, windowsHide:true, stdio:['ignore','pipe','pipe']});
      for (const stream of [proc.stdout,proc.stderr]) stream.on('data', (buf) => channel.write(buf));
      channel.once('end', () => proc.kill());
      channel.once('close', () => proc.kill());
      proc.once('close', () => {
        child = control = undefined;
        channel.exit(0);
        channel.end();
      });
    });
  };
};
