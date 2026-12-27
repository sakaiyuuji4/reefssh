'use strict';
const $ = (id) => document.getElementById(id);
const esc = (x) =>
  String(x ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c],
  );
function icon(name) {
  return `<svg class="ico" viewBox="0 0 24 24" stroke="currentColor" stroke-linejoin="round" stroke-linecap="round" fill="none" aria-hidden="true">${glyphs[name] || ''}</svg>`;
}
const empty = (text) => `<div class="empty">${esc(text)}</div>`;
function bytes(n, compact = false) {
  if (n == null) return '—';
  const unit = Math.max(0, Math.min(5, Math.floor(Math.log(Math.max(n, 1)) / Math.log(1024))));
  const v = n / 1024 ** unit;
  return (
    Number(v.toFixed(!unit || v >= 100 ? 0 : 1)) +
    (compact ? ['B', 'K', 'M', 'G', 'T', 'P'][unit] : ' ' + ['B', 'KB', 'MB', 'GB', 'TB', 'PB'][unit])
  );
}
function bridge(op, data = {}) {
  window.ipc.postMessage(JSON.stringify({ op, ...data }));
}
function send(s, message) {
  bridge(message.op, { id: s.id, ...message });
}
function copy(text) {
  if (text) bridge('copy', { text });
  else toast('请先选择需要复制的内容');
}
let toastTimer;
function toast(text) {
  clearTimeout(toastTimer);
  const box = $('toast');
  box.textContent = text;
  box.hidden = false;
  if ($('dialog').open) $('dialog').append(box);
  else document.body.append(box);
  toastTimer = setTimeout(() => (box.hidden = true), 3400);
}
function menu(anchor, items) {
  const box = $('popover');
  if (!items.length) return toast('暂无记录');
  const rect = anchor.getBoundingClientRect?.();
  const left = rect ? rect.left : anchor.x;
  const top = rect ? rect.bottom : anchor.y;
  box.innerHTML = items
    .map(([label, glyph], i) => `<button data-at="${i}">${icon(glyph)}${esc(label)}</button>`)
    .join('');
  box.hidden = false;
  box.style.left = Math.min(left, innerWidth - box.offsetWidth - 6) + 'px';
  box.style.top =
    Math.max(
      5,
      top + box.offsetHeight > innerHeight ? (rect ? rect.top : top) - box.offsetHeight : top,
    ) + 'px';
  box.onclick = (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    box.hidden = true;
    items[b.dataset.at][2]();
  };
}
const sessions = new Map();
let active,
  counter = 0,
  profiles = [],
  previous = {},
  persisted = {},
  options = { font: 15, interval: 2, keep: false };
let modalCancel = null,
  edit = null;
const modal = $('dialog');
const profileId = (p) => p.user + '@[' + p.host.toLowerCase() + ']:' + p.port;
function closeDialog() {
  releaseProcesses();
  modalCancel = null;
  delete modal.dataset.trust;
  if ($('toast')) document.body.append($('toast'));
  if (modal.open) modal.close();
  modal.replaceChildren();
  modal.className = '';
  queueMicrotask(nextPending);
}
function cancelDialog() {
  if (edit) return closeEditor();
  const callback = modalCancel;
  closeDialog();
  callback?.();
}
modal.oncancel = (e) => {
  e.preventDefault();
  cancelDialog();
};
function dialog(title, glyph, html, action, submit, cancel, size = '') {
  if (modal.open) closeDialog();
  modalCancel = cancel;
  modal.className = size;
  modal.innerHTML = `<form autocomplete="off"><div class="dialogTitle">${icon(glyph)}${esc(title)}
    <button type="button" id="close" class="push" title="关闭">${icon('X')}</button></div>
    <div class="content">${html}<div class="formError" id="dialogError"></div></div>
    <div class="actions"><button type="button" id="cancel">取消</button>${action ? `<button id="confirm" type="submit" class="primary">${esc(action)}</button>` : ''}</div></form>`;
  modal.querySelector('form').onsubmit = (e) => {
    e.preventDefault();
    submit?.();
  };
  $('close').onclick = $('cancel').onclick = cancelDialog;
  modal.showModal();
}
function error(text) {
  $('dialogError').textContent = text;
}
function confirmBox(title, text, action, fn) {
  dialog(title, 'CircleAlert', '<p>' + esc(text) + '</p>', action, () => {
    closeDialog();
    fn();
  });
}
function manager() {
  dialog(
    '连接管理器',
    'FolderOpen',
    `<div class="fields"><label class="filter"><span>${icon('Search')}</span><input type="search" id="filterHosts" placeholder="搜索连接" autofocus></label>
    <button type="button" class="primary push" id="newHost">${icon('Plus')}新建连接</button></div>
    <div id="hosts"></div>`,
    null,
    null,
    null,
    'wide',
  );
  $('cancel').textContent = '关闭';
  $('newHost').onclick = () => login();
  $('filterHosts').oninput = showHosts;
  showHosts();
}
function showHosts() {
  const q = $('filterHosts').value.toLowerCase();
  $('hosts').innerHTML =
    profiles
      .map((p, i) =>
        [p.name, p.host, p.user].join(' ').toLowerCase().includes(q)
          ? `<div class="hostRow" data-id="${i}">${icon('Server')}<b>${esc(p.name || p.host)}</b><span>${esc(p.host)}:${p.port}</span><span>${esc(p.user)}</span>
    <button type="button" title="连接" class="textlink">连接</button><button type="button" title="从列表移除" data-remove="1">${icon('Trash2')}</button></div>`
          : '',
      )
      .join('') || empty(profiles.length ? '没有匹配的连接' : '尚未保存连接，点击右上角新建连接');
  $('hosts').onclick = (e) => {
    const b = e.target.closest('.hostRow');
    if (!b) return;
    const p = profiles[b.dataset.id];
    if (e.target.closest('[data-remove]')) {
      confirmBox(
        '移除连接',
        '从本机移除 ' + (p.name || p.host) + ' 的连接配置和本地命令记录？',
        '移除',
        () => {
          const key = profileId(p);
          bridge('remove', { profile: p });
          delete previous[key];
          delete persisted[key];
          for (const s of sessions.values()) if (s.keyId === key) s.commands = [];
          if (active?.pane === 'commands') renderDetails(active, true);
          manager();
        },
      );
    } else login(p);
  };
}
function login(p = { host: '', port: 22, user: '', name: '', keyPath: '' }, replaceId) {
  dialog(
    p.host ? '连接服务器' : '新建 SSH 连接',
    'SquareTerminal',
    `
    <label>连接名称<input id="alias" class="entry" maxlength="70" placeholder="可选，默认使用主机地址"></label>
    <div class="fields"><label>主机地址<input id="host" class="entry" placeholder="IP 地址或域名" required maxlength="255" spellcheck="false"></label>
    <label style="flex:0 0 96px">端口<input id="port" type="number" min="1" max="65535" required class="entry"></label></div>
    <div class="fields"><label>用户名<input class="entry" id="user" required maxlength="128" spellcheck="false" placeholder="Linux 用户名"></label>
    <label>认证方式<select class="entry" id="auth"><option value="pw">密码</option><option value="key">私钥文件</option></select></label></div>
    <label id="keyBlock" hidden>私钥文件<div class="keyField"><input id="keyPath" class="entry" placeholder="选择本地私钥" spellcheck="false"><button id="pick" title="浏览" type="button">${icon('FolderOpen')}</button></div></label>
    <label><span id="passLabel"></span><input type="password" maxlength="4096" class="entry" id="secret" autocomplete="new-password"></label>
    <label class="check"><input type="checkbox" id="remember" checked> 保存连接信息<span class="dim">密码和私钥口令不会保存</span></label>`,
    '连接',
    () => {
      const profile = {
        host: $('host')
          .value.trim()
          .replace(/^\[(.*)\]$/, '$1'),
        port: Number($('port').value),
        user: $('user').value.trim(),
        name: $('alias').value.trim(),
        keyPath: $('auth').value === 'key' ? $('keyPath').value.trim() : '',
      };
      if (!profile.user || !profile.host || /[\s/@\\\[\]]/.test(profile.host))
        return error('请输入有效的主机地址和用户名，无需 http:// 或 ssh://');
      if ($('auth').value === 'key' && !profile.keyPath) return error('请选择私钥文件');
      const secret = $('secret').value;
      $('secret').value = '';
      if ($('remember').checked) bridge('profile', { profile });
      closeDialog();
      if (replaceId) removeSession(replaceId, false);
      create(profile, secret);
    },
  );
  $('alias').value = p.name;
  $('host').value = p.host;
  $('port').value = p.port;
  $('user').value = p.user;
  $('auth').value = p.keyPath ? 'key' : 'pw';
  $('keyPath').value = p.keyPath || '';
  $('pick').onclick = () => bridge('selectKey');
  $('auth').onchange = () => {
    const key = $('auth').value === 'key';
    $('secret').value = '';
    $('keyBlock').hidden = !key;
    $('passLabel').textContent = key ? '私钥口令（可选）' : '密码';
  };
  $('auth').onchange();
  $(p.host ? 'secret' : 'host').focus();
}
function settings() {
  dialog(
    '设置',
    'Settings',
    `<div class="fields"><label>终端字号<input class="entry" type="number" id="font" min="11" max="26" value="${options.font}" required></label>
   <label>监控间隔（秒）<input class="entry" id="interval" type="number" min="1" max="30" value="${options.interval}" required></label></div>
   <label class="check"><input type="checkbox" id="keep" ${options.keep ? 'checked' : ''}> 在本机保留命令栏历史</label>
   <p class="dim">只记录底部命令栏提交的命令，每个连接最多 200 条。开启后以明文保存在本机，关闭并保存后清除磁盘中的命令记录。直接在终端键入的内容交给远端 Shell 管理。</p>
   <p class="dim">Ctrl+Shift+C / V 复制与粘贴　·　Ctrl+Shift+F 查找<br>Alt+H 历史命令　·　Alt+D 编辑路径　·　F11 专注模式</p>`,
    '保存',
    () => {
      options = {
        ...options,
        font: Number($('font').value),
        interval: Number($('interval').value),
        keep: $('keep').checked,
      };
      bridge('options', { options });
      if (!options.keep) persisted = {};
      for (const s of sessions.values()) {
        s.term.options.fontSize = options.font;
        if (s.phase === 'ready') send(s, { op: 'interval', interval: options.interval });
      }
      closeDialog();
      fit();
      active?.term.focus();
    },
  );
}
function nextPending() {
  if (modal.open) return;
  for (const s of sessions.values()) {
    if (s.key) {
      activate(s);
      const m = s.key;
      s.key = null;
      const changed = Boolean(m.previous);
      dialog(
        changed ? '主机密钥已变化' : '确认服务器指纹',
        changed ? 'ShieldAlert' : 'ShieldCheck',
        `<p>${esc(m.host)}　${esc(m.algorithm)}</p>
        ${changed ? `<p class="warning">密钥与上次记录不同。请先通过可信渠道核对新指纹，再决定是否替换。</p><small>上次记录</small><div class="fingerprint">${esc(m.previous)}</div>` : '<p>首次连接此主机，请与服务器管理员核对下方指纹。</p>'}
        <div class="fingerprint">${esc(m.fingerprint)}</div>${changed ? '<label class="check"><input type="checkbox" id="verified">我已独立核对新指纹</label>' : ''}`,
        changed ? '替换并连接' : '信任并连接',
        () => {
          if (changed && !$('verified').checked) return error('请先核对新指纹');
          closeDialog();
          send(s, { op: 'trust', accept: true });
        },
        () => send(s, { op: 'trust', accept: false }),
      );
      modal.dataset.trust = String(s.id);
      $('cancel').focus();
      return;
    }
    if (s.editor) {
      activate(s);
      openEditor(s, s.editor);
      s.editor = null;
      return;
    }
  }
}
function openEditor(s, m) {
  modal.className = 'edit';
  modal.innerHTML = `<div class="dialogTitle">${icon('FileText')}<span id="editorTitle"></span><button id="close" class="push">${icon('X')}</button></div>
    <div class="codeBox"><div id="lineNumbers" aria-hidden="true"></div><textarea id="editText" spellcheck="false" wrap="off" autocomplete="off"></textarea></div>
    <div class="actions"><span id="editorInfo"></span><button id="discard" class="push" hidden>放弃修改</button><button class="push" id="cancel">关闭</button>
    <button class="primary" id="save">${icon('Save')}保存到服务器</button></div>`;
  $('editorTitle').textContent = m.path;
  const area = $('editText');
  area.value = m.text;
  edit = { s, path: m.path, token: m.token, initial: area.value, pending: false };
  let lineCount = 1;
  function renderNumbers() {
    const first = Math.floor(area.scrollTop / 22);
    const visible = Math.min(Math.ceil(area.clientHeight / 22) + 2, Math.max(0, lineCount - first));
    const rail = $('lineNumbers');
    rail.style.paddingTop = 14 - (area.scrollTop % 22) + 'px';
    rail.textContent = Array.from({ length: visible }, (_, i) => first + i + 1).join('\n');
    rail.style.width = Math.max(45, String(lineCount).length * 9 + 22) + 'px';
  }
  area.onscroll = renderNumbers;
  const observer = new ResizeObserver(() => {
    if ($('editText') === area) renderNumbers();
  });
  observer.observe(area);
  edit.observer = observer;
  function update() {
    let pos = -1;
    lineCount = 1;
    const text = area.value;
    while ((pos = text.indexOf('\n', pos + 1)) >= 0) lineCount++;
    renderNumbers();
    $('editorInfo').textContent =
      (area.value === edit.initial ? '' : '未保存 · ') + 'UTF-8  ·  Ctrl+S 保存';
    $('discard').hidden = true;
    $('save').disabled = area.value === edit.initial || s.phase !== 'ready';
  }
  area.oninput = update;
  area.onkeydown = (e) => {
    if (e.ctrlKey && e.key.toLowerCase() === 's') {
      e.preventDefault();
      $('save').click();
    }
    if (e.key === 'Tab' && !area.readOnly) {
      e.preventDefault();
      area.setRangeText('\t', area.selectionStart, area.selectionEnd, 'end');
      update();
    }
  };
  $('close').onclick = $('cancel').onclick = () => closeEditor();
  $('discard').onclick = () => closeEditor(true);
  $('save').onclick = () => {
    if (area.value.length > 2097152 || new TextEncoder().encode(area.value).length > 2097152) {
      $('editorInfo').textContent = '内容超过 2 MiB，未保存。请缩短内容或另行上传。';
      return;
    }
    edit.sent = area.value;
    area.readOnly = true;
    edit.pending = true;
    $('save').disabled = true;
    $('editorInfo').textContent = '正在保存…';
    send(s, { op: 'save', path: m.path, token: edit.token, text: edit.sent });
  };
  update();
  modal.showModal();
  area.focus();
}
function closeEditor(discard = false) {
  if (edit.pending) return;
  if (!discard && edit.initial !== $('editText').value) {
    $('editorInfo').textContent = '有未保存的修改';
    $('discard').hidden = false;
    return;
  }
  edit.observer.disconnect();
  edit = null;
  closeDialog();
}
function editResult(s, m) {
  if (edit?.s !== s) return;
  edit.pending = false;
  $('editText').readOnly = false;
  $('save').disabled = m.type === 'saved' || s.phase !== 'ready';
  $('editorInfo').textContent = m.type === 'saved' ? '已保存 · UTF-8' : m.text;
  if (m.type === 'saved') {
    edit.token = m.token;
    edit.initial = edit.sent;
    send(s, { op: 'list', path: s.path });
  }
}
function renderQuickHosts() {
  $('quickCount').textContent = profiles.length ? '已保存 ' + profiles.length + ' 个连接' : '';
  $('quickEmpty').hidden = profiles.length > 0;
  $('quickRows').innerHTML = profiles
    .map((p, i) => {
      const name = p.name || p.host;
      const host = p.host.includes(':') ? '[' + p.host + ']' : p.host;
      const address = p.port === 22 ? p.host : host + ':' + p.port;
      return `<tr tabindex="0" data-profile="${i}" title="${esc(p.user + '@' + host + ':' + p.port)}">
      <td>${icon('Server')}${esc(name)}</td>
      <td>${esc(address)}</td>
      <td>${icon('ChevronRight')}${esc(p.user)}</td>
    </tr>`;
    })
    .join('');
}
function setLanding(on) {
  $('desktop').classList.toggle('landing', on);
  $('welcome').hidden = !on;
  for (const id of ['showBottom', 'ipCopy', 'allProcs', 'iface']) $(id).disabled = on;
}
function showStart() {
  const desktop = $('desktop');
  if (desktop.dataset.full) {
    desktop.className = desktop.dataset.full.slice(1);
    delete desktop.dataset.full;
    $('full').innerHTML = icon('Maximize');
  }
  active = null;
  setLanding(true);
  $('reconnect')?.remove();
  $('popover').hidden = $('recent').hidden = $('searchBar').hidden = true;
  $('cmd').value = $('find').value = '';
  $('listing').onscroll = null;
  $('listing').replaceChildren();
  clearProcessList($('results'));
  $('componentDesk').replaceChildren();
  delete $('componentDesk').dataset.session;
  $('commandRows')?.replaceChildren();
  closeColumnMenu();
  $('tree').replaceChildren();
  $('recentItems').replaceChildren();
  renderTabs();
  renderQuickHosts();

  // Keep the familiar monitor layout without creating a terminal or a sample connection.
  $('state').innerHTML = '<span class="dot"></span>未连接';
  $('address').textContent = '主机地址　--';
  $('address').removeAttribute('title');
  $('metricError').hidden = true;
  $('metricError').textContent = $('duration').textContent = '';
  for (const id of ['uptime', 'load', 'nproc', 'ms']) $(id).textContent = '--';
  $('meters').innerHTML = ['CPU', '内存', '交换']
    .map(
      (label) =>
        `<div class="meter"><span>${label}</span><div class="rail"></div><strong>--</strong></div>`,
    )
    .join('');
  const placeholder = '<div class="startBlank">--</div>';
  $('miniTable').innerHTML =
    '<div class="miniRow miniHead"><span>进程名</span><span>CPU</span><span>内存</span></div>' +
    placeholder;
  $('iface').replaceChildren(new Option('--', ''));
  $('rates').innerHTML =
    `<span class="down">${icon('ArrowDown')}--</span><span class="up">${icon('ArrowUp')}--</span>`;
  for (const id of ['networkChart', 'pingChart']) {
    $(id).replaceChildren();
    $(id).removeAttribute('title');
  }
  $('volumes').innerHTML = placeholder;
  delete $('volumes').dataset.session;
  $('monitor').querySelector('.measurements').scrollTop = 0;
}
function create(profile, password = '') {
  const id = ++counter;
  const term = new Terminal({
    fontSize: options.font,
    fontFamily: '"Cascadia Mono",Consolas,"Microsoft YaHei UI",monospace',
    lineHeight: 1.22,
    allowTransparency: true,
    scrollback: 7000,
    cursorBlink: true,
    cursorStyle: 'block',
    cursorInactiveStyle: 'outline',
    rightClickSelectsWord: true,
    theme: {
      background: '#00000000',
      foreground: '#e5f0f8',
      cursor: '#4ce0b1',
      cursorAccent: '#142d40',
      selectionBackground: '#468bd285',
      black: '#23323e',
      red: '#ff8581',
      green: '#73dba0',
      yellow: '#efcf8a',
      blue: '#77baff',
      magenta: '#d9a1f5',
      cyan: '#69d4e7',
      white: '#edf5fc',
      brightBlack: '#91a8bc',
      brightBlue: '#85c1ff',
    },
  });
  const fitAddon = new FitAddon.FitAddon(),
    searchAddon = new SearchAddon.SearchAddon();
  term.loadAddon(fitAddon);
  term.loadAddon(searchAddon);
  const root = document.createElement('div');
  root.className = 'term';
  $('terms').append(root);
  const key = profileId(profile);
  const s = {
    id,
    term,
    fitAddon,
    searchAddon,
    root,
    profile,
    keyId: key,
    phase: 'waiting',
    pane: 'files',
    data: null,
    series: [],
    path: '',
    pos: -1,
    trail: [],
    tree: new Map(),
    expanded: new Set(['/']),
    entries: [],
    filter: '',
    selected: null,
    fileSort: { key: 'name', dir: 1 },
    procSort: { key: columnsFor(false).includes('cpu') ? 'cpu' : columnsFor(false)[0], dir: -1 },
    miniSort: { key: 'cpu', dir: -1 },
    netSort: { key: 'name', dir: 1 },
    commands: [...(previous[key] || [])],
    metricError: '',
    fileError: '',
    draft: '',
    progress: '',
  };
  sessions.set(id, s);
  // xterm measures its container while opening.
  setLanding(false);
  term.open(root);
  // Remote OSC sequences must not access the host clipboard or open external applications.
  term.parser.registerOscHandler(52, () => true);
  term.parser.registerOscHandler(8, () => true);
  term.onData((data) => {
    if (s.phase === 'ready') send(s, { op: 'input', data });
  });
  term.onResize(({ cols, rows }) => {
    if (s.phase === 'ready') send(s, { op: 'resize', cols, rows });
    if (s === active) $('cursorSize').textContent = cols + ' × ' + rows;
  });
  term.attachCustomKeyEventHandler((e) => {
    const key = e.key.toLowerCase();
    return !(
      e.key === 'F11' ||
      (e.altKey && key === 'h') ||
      (e.ctrlKey && e.shiftKey && ['c', 'f', 'v', 'o'].includes(key)) ||
      (e.ctrlKey && key === 'v') ||
      (e.ctrlKey && key === 'c' && term.hasSelection())
    );
  });
  activate(s);
  term.writeln(
    '\x1b[38;2;149;189;217m正在连接 ' + safeText(profile.host) + ':' + profile.port + ' …\x1b[0m',
  );
  bridge('connect', {
    id,
    profile,
    password,
    interval: options.interval,
    cols: term.cols,
    rows: term.rows,
  });
}
function safeText(v) {
  return String(v).replace(/[\x00-\x1f\x7f-\x9f]/g, ' ');
}
function fit() {
  if (!active || !$('terms').offsetWidth) return;
  active.fitAddon.fit();
  $('cursorSize').textContent = active.term.cols + ' × ' + active.term.rows;
}
function renderTabs() {
  if (!sessions.size) {
    $('tabs').innerHTML =
      `<div id="startTab" class="tab current">${icon('PlugZap')}<b>快速连接</b></div>`;
    return;
  }
  $('tabs').innerHTML = [...sessions.values()]
    .map(
      (s) =>
        `<div class="tab ${s === active ? 'current' : ''}" data-id="${s.id}" title="${esc(s.profile.user + '@' + s.profile.host)}"><span class="dot ${s.phase === 'ready' ? 'ok' : s.phase === 'waiting' ? 'wait' : 'off'}"></span>
       <b>${esc(s.profile.name || s.profile.host)}</b>
       <button title="关闭会话">${icon('X')}</button></div>`,
    )
    .join('');
  $('tabs').querySelector('.current')?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
}
function activate(s) {
  if (!s) return;
  const last = active;
  if (active) active.draft = $('cmd').value;
  active = s;
  if (last && last !== s) syncProcessSampling(last);
  for (const item of sessions.values()) item.root.hidden = item !== s;
  $('cmd').value = s.draft;
  $('cmd').disabled = $('execute').disabled = s.phase !== 'ready';
  $('recent').hidden = $('searchBar').hidden = true;
  $('progress').textContent = s.progress;
  $('session').innerHTML = icon('LockKeyhole') + esc(s.profile.user + '@' + s.profile.host);
  renderTabs();
  renderMonitor(s);
  showPane(s.pane, false);
  fit();
  s.term.focus();
  updateStatus(s);
  $('reconnect')?.remove();
  if (s.phase === 'closed') {
    const b = document.createElement('button');
    b.id = 'reconnect';
    b.className = 'primary';
    b.textContent = '重新连接';
    b.onclick = () => login(s.profile, s.id);
    $('terminal').append(b);
  }
}
function updateStatus(s) {
  if (s !== active) return;
  $('transport').textContent = s.phase === 'ready' && s.path ? 'SSH 2  ·  SFTP' : 'SSH 2';
  let text =
    s.pane === 'files'
      ? s.path
        ? `${s.visible?.length ?? s.entries.length} 个项目${s.selected ? '　已选中 ' + s.selected : ''}`
        : s.fileError || '等待文件服务'
      : '';
  if (s.phase === 'closed') text = '会话已结束';
  if (s.phase === 'waiting') text = '正在连接…';
  $('status').textContent = text || s.profile.name || s.profile.host;
}
function removeSession(id, fallback = true) {
  const s = sessions.get(id);
  if (!s) return;
  send(s, { op: 'close' });
  s.term.dispose();
  s.root.remove();
  sessions.delete(id);
  if (s === active) {
    active = null;
    if (sessions.size) activate([...sessions.values()].at(-1));
    else if (fallback) showStart();
  } else renderTabs();
}
function closeSession(s) {
  if (s.phase === 'ready') {
    confirmBox(
      '关闭会话',
      '断开 ' +
        (s.profile.name || s.profile.host) +
        ' 的 SSH 连接？' +
        (s.progress ? '文件传输将被中断。' : ''),
      '断开',
      () => removeSession(s.id),
    );
  } else removeSession(s.id);
}
function askQuit() {
  if (edit) {
    closeEditor();
    return;
  }
  if (modal.open) {
    cancelDialog();
    return;
  }
  const live = [...sessions.values()].filter((s) => s.phase === 'ready');
  if (live.length)
    confirmBox(
      '退出 ReefSSH',
      `仍有 ${live.length} 个 SSH 会话，退出会断开连接并中止正在进行的传输。`,
      '退出',
      () => window.ipc.postMessage('quit'),
    );
  else window.ipc.postMessage('quit');
}
function showPane(pane, unhide = true) {
  if (!active) return;
  closeColumnMenu();
  if (unhide) $('desktop').classList.remove('noBottom');
  const s = active;
  if (s.pane !== pane) s.frozen = null;
  s.pane = pane;
  document
    .querySelectorAll('[data-pane]')
    .forEach((b) => b.classList.toggle('active', b.dataset.pane === pane));
  $('files').hidden = pane !== 'files';
  $('componentDesk').hidden = !isComponent(pane);
  $('secondary').hidden = pane === 'files' || pane === 'commands' || isComponent(pane);
  $('commandDesk').hidden = pane !== 'commands';
  if (pane !== 'processes' && $('results').classList.contains('processList'))
    clearProcessList($('results'));
  syncProcessSampling(s);
  $('query').value = '';
  if (pane === 'files') renderFiles(s, true);
  else renderDetails(s, true);
  updateStatus(s);
}
function receive(m) {
  if (m.type === 'pluginDirectory') return pluginDirectoryUpdated(m);
  switch (m.type) {
    case 'init':
      for (const [k, v] of Object.entries(m.notes || {})) processNotes.set(k, v);
      receiveGroups(m);
      profiles = m.profiles || [];
      previous = m.commands || {};
      persisted = { ...previous };
      if (m.options) options = { ...options, ...m.options };
      initComponents();
      if (!sessions.size) showStart();
      return;
    case 'processNote':
    case 'noteError':
      receiveProcessNote(m);
      return;
    case 'groups':
    case 'groupsError':
      receiveGroups(m);
      return;
    case 'profiles':
      profiles = m.profiles;
      if (!active) renderQuickHosts();
      if ($('hosts')) showHosts();
      return;
    case 'key':
      if ($('keyPath')) $('keyPath').value = m.path;
      return;
  }
  const s = sessions.get(m.id);
  if (m.type === 'notice') {
    if (s) {
      s.progress = '';
      if (s === active) $('progress').textContent = '';
    }
    toast(m.text);
    return;
  }
  if (!s) return;
  switch (m.type) {
    case 'output': {
      const content = m.base64 ? Uint8Array.from(atob(m.base64), (c) => c.charCodeAt(0)) : m.text;
      s.term.write(content, m.ack ? () => send(s, { op: 'ack' }) : undefined);
      break;
    }
    case 'hostKey':
      s.key = m;
      nextPending();
      break;
    case 'component':
      receiveComponent(s, m);
      break;
    case 'ready':
      s.phase = 'ready';
      syncProcessSampling(s);
      send(s, { op: 'resize', cols: s.term.cols, rows: s.term.rows });
      if (active === s) activate(s);
      else renderTabs();
      break;
    case 'closed':
      s.phase = 'closed';
      s.collectArgs = false;
      s.key = null;
      s.progress = '';
      s.metricError = '连接已断开，采样已停止';
      if (taskView?.session === s) taskView.updateStatus();
      if (modal.open && modal.dataset.trust === String(s.id)) closeDialog();
      editResult(s, m);
      s.term.writeln('\r\n\x1b[38;2;255;183;131m' + safeText(m.text) + '\x1b[0m');
      if (s === active) activate(s);
      else renderTabs();
      break;
    case 'metrics':
      // Only retain arguments in the views that explicitly display them.
      const details = m.data;
      if (wantsCommandColumn(s) && !s.frozen) s.processFrame = details;
      if (details.detailed) {
        m.data = {
          ...details,
          detailed: false,
          processes: details.processes.map(({ cmdline, ...summary }) => summary),
        };
      }
      record(s, m.data);
      if (taskView?.session === s) taskView.onFrame(details);
      if (s === active) {
        renderMonitor(s);
        if (!s.frozen && ['interfaces', 'processes'].includes(s.pane)) renderDetails(s);
      }
      break;
    case 'metricsError':
      s.metricError = '监控暂不可用 · ' + m.text;
      if (taskView?.session === s) taskView.updateStatus();
      if (s === active) renderMonitor(s);
      break;
    case 'files':
      gotFiles(s, m);
      break;
    case 'tree':
      s.tree.set(m.path, m.names);
      if (s === active) renderTree(s);
      break;
    case 'editor':
      s.editor = m;
      nextPending();
      break;
    case 'saved':
      editResult(s, m);
      break;
    case 'fileError':
      if (m.op === 'tree') break;
      s.progress = '';
      s.pendingPos = null;
      if (m.op === 'save') editResult(s, m);
      else {
        if (!s.path) {
          s.fileError = m.text;
          if (s === active) renderFiles(s);
        }
        if (s === active) {
          $('progress').textContent = '';
          toast(m.text);
        }
      }
      break;
    case 'transfer':
      s.progress = `${m.name}　${bytes(m.done)} / ${bytes(m.total)}`;
      if (s === active) $('progress').textContent = s.progress;
      break;
    case 'paste':
      if (active === s) pasteText(s, m.text);
      break;
  }
}
function pasteText(s, text) {
  if (s.phase !== 'ready' || !text || modal.open) return;
  if (text.length > 1048576 || new TextEncoder().encode(text).length > 1048576)
    return toast('粘贴内容超过 1 MiB，请使用文件上传');
  const paste = () => {
    if (s === active && s.phase === 'ready') {
      s.term.paste(text);
      s.term.focus();
    }
  };
  if (/[\x00-\x08\x0a-\x1f\x7f-\x9f]/.test(text)) {
    confirmBox(
      '确认粘贴',
      '文本中含有换行或控制字符，粘贴可能立即执行命令。\n\n' +
        text.slice(0, 300) +
        (text.length > 300 ? '…' : ''),
      '粘贴',
      paste,
    );
    $('cancel').focus();
  } else paste();
}
function historyChanged(added) {
  const s = active;
  previous[s.keyId] = s.commands;
  for (const tab of sessions.values()) if (tab.keyId === s.keyId) tab.commands = s.commands;
  if (options.keep) {
    const old = persisted[s.keyId] || [];
    persisted[s.keyId] = added ? [added, ...old.filter((x) => x !== added)].slice(0, 200) : [];
    bridge('history', { key: s.keyId, items: persisted[s.keyId] });
  }
  if (s.pane === 'commands') renderDetails(s, true);
}
function clearCommands() {
  if (!active.commands.length) return;
  confirmBox('清空命令历史', '清空此连接的本地命令记录？', '清空', () => {
    active.commands = [];
    historyChanged();
    renderRecent();
  });
}
function execute() {
  const cmd = $('cmd').value,
    s = active;
  if (!cmd.trim() || s.phase !== 'ready') return;
  if (
    !/^\s|password|passwd|secret|token|api[_-]?key|authorization|bearer\s|--?p\S*\s|[\x00-\x1f]/i.test(
      cmd,
    )
  ) {
    s.commands = [cmd, ...s.commands.filter((x) => x !== cmd)].slice(0, 200);
    historyChanged(cmd);
  }
  $('cmd').value = '';
  s.draft = '';
  $('recent').hidden = true;
  send(s, { op: 'input', data: cmd + '\r' });
  s.term.focus();
}
function insertCommand(text) {
  $('recent').hidden = true;
  $('cmd').value = text;
  $('cmd').focus();
}
let recentIndex = 0;
function renderRecent() {
  const q = $('recentFilter').value.toLowerCase();
  $('recentItems').innerHTML =
    active.commands
      .map((x, i) =>
        x.toLowerCase().includes(q)
          ? `<button data-recent="${i}" title="${esc(x)}">${icon('Terminal')}${esc(x)}</button>`
          : '',
      )
      .join('') || empty('暂无命令，使用底部命令栏可记录历史');
  recentIndex = 0;
  $('recentItems').firstElementChild?.classList.add('selected');
}
function toggleRecent() {
  if ($('terminal').clientHeight < 245) $('desktop').classList.remove('tall');
  $('recent').hidden = !$('recent').hidden;
  if (!$('recent').hidden) {
    const h = $('terminal').getBoundingClientRect().bottom;
    $('recent').style.height = Math.min(368, Math.max(128, h - 66)) + 'px';
    $('recentFilter').value = '';
    renderRecent();
    $('recentFilter').focus();
  } else active.term.focus();
}
function hit(back = false) {
  const q = $('find').value;
  if (q) active.searchAddon[back ? 'findPrevious' : 'findNext'](q);
  else active.term.clearSelection();
}
function wire() {
  document.querySelectorAll('[data-i]').forEach((e) => (e.innerHTML = icon(e.dataset.i)));
  initExplorer();
  initMonitor();
  $('quickNew').onclick = () => login();
  $('quickRows').onclick = (e) => {
    const row = e.target.closest('tr[data-profile]');
    if (row && !modal.open) login(profiles[row.dataset.profile]);
  };
  $('quickRows').onkeydown = (e) => {
    if (e.isComposing || e.repeat || !['Enter', ' '].includes(e.key)) return;
    e.preventDefault();
    e.target.closest('tr[data-profile]')?.click();
  };
  $('new').onclick = () => login();
  $('manage').onclick = manager;
  $('plus').onclick = () => (profiles.length ? manager() : login());
  $('prefs').onclick = settings;
  $('ipCopy').onclick = () => {
    if (active) copy(active.profile.host);
  };
  $('tabs').onclick = (e) => {
    const tab = e.target.closest('.tab');
    if (!tab) return;
    const s = sessions.get(+tab.dataset.id);
    if (!s) return;
    if (e.target.closest('button')) closeSession(s);
    else activate(s);
  };
  $('tabs').onwheel = (e) => {
    $('tabs').scrollLeft += e.deltaY;
  };
  $('showMonitor').onclick = () => $('desktop').classList.toggle('noLeft');
  $('hideBottom').onclick = $('showBottom').onclick = () => {
    if (!active) return;
    $('desktop').classList.toggle('noBottom');
    syncProcessSampling(active);
    if (active.pane === 'processes') renderDetails(active);
  };
  $('grow').onclick = () => $('desktop').classList.toggle('tall');
  $('full').onclick = () => {
    const d = $('desktop');
    if (d.dataset.full) {
      d.className = d.dataset.full.slice(1);
      delete d.dataset.full;
      $('full').innerHTML = icon('Maximize');
    } else {
      d.dataset.full = '!' + d.className;
      d.classList.add('noLeft', 'noBottom');
      $('full').innerHTML = icon('Minimize');
    }
    syncProcessSampling(active);
    if (active.pane === 'processes') renderDetails(active);
    active.term.focus();
  };
  $('execute').onclick = execute;
  $('cmd').onkeydown = (e) => {
    if (e.isComposing) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      execute();
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      if ($('recent').hidden) toggleRecent();
    }
    if (e.key === 'Escape') active.term.focus();
  };
  $('copy').onclick = () => copy(active.term.getSelection());
  $('paste').onclick = () => bridge('paste', { id: active.id });
  $('search').onclick = () => {
    $('searchBar').hidden = false;
    $('find').focus();
    $('find').select();
  };
  $('endFind').onclick = () => {
    $('searchBar').hidden = true;
    active.term.clearSelection();
    active.term.focus();
  };
  $('find').onkeydown = (e) => {
    if (e.key === 'Enter') hit(e.shiftKey);
  };
  $('nextHit').onclick = () => hit();
  $('prevHit').onclick = () => hit(true);
  $('scrollEnd').onclick = () => {
    active.term.scrollToBottom();
    active.term.focus();
  };
  $('history').onclick = $('hideRecent').onclick = toggleRecent;
  $('clearRecent').onclick = clearCommands;
  $('recentFilter').oninput = renderRecent;
  $('recentFilter').onkeydown = (e) => {
    const rows = $('recentItems').querySelectorAll('button');
    if (!rows.length || e.isComposing) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      return rows[recentIndex].click();
    }
    if (!['ArrowUp', 'ArrowDown'].includes(e.key)) return;
    e.preventDefault();
    rows[recentIndex].classList.remove('selected');
    recentIndex = (recentIndex + rows.length + (e.key === 'ArrowUp' ? -1 : 1)) % rows.length;
    rows[recentIndex].classList.add('selected');
    rows[recentIndex].scrollIntoView({ block: 'nearest' });
  };
  $('recentItems').onclick = (e) => {
    const b = e.target.closest('button');
    if (b) insertCommand(active.commands[b.dataset.recent]);
  };
  document.querySelector('#bottom nav').addEventListener('click', (e) => {
    const tab = e.target.closest('[data-pane]');
    if (tab) showPane(tab.dataset.pane);
  });
  let raf;
  new ResizeObserver(() => {
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(fit);
  }).observe($('terms'));
  new ResizeObserver(() => {
    if (!active) return;
    if (active.pane === 'files') renderList(active, false, true);
    else if (active.pane !== 'commands') renderDetails(active);
  }).observe($('bottom'));
  function drag(id, variable, get) {
    const bar = $(id);
    bar.onpointerdown = (e) => {
      bar.setPointerCapture(e.pointerId);
      bar.classList.add('drag');
    };
    bar.onpointermove = (e) => {
      if (!bar.hasPointerCapture(e.pointerId)) return;
      if (id === 'split') $('desktop').classList.remove('tall');
      document.documentElement.style.setProperty(variable, get(e) + 'px');
    };
    bar.onlostpointercapture = () => bar.classList.remove('drag');
    bar.ondblclick = () => document.documentElement.style.removeProperty(variable);
  }
  drag('split', '--bottom', (e) =>
    Math.max(135, Math.min(innerHeight - 251, innerHeight - e.clientY - 27)),
  );
  drag('sidebarSizer', '--left', (e) => Math.max(235, Math.min(450, innerWidth - 625, e.clientX)));
  drag('treeSizer', '--tree', (e) =>
    Math.max(104, Math.min(430, e.clientX - $('tree').getBoundingClientRect().left)),
  );
  document.addEventListener('pointerdown', (e) => {
    if (!e.target.closest('#popover')) $('popover').hidden = true;
    if (!e.target.closest('#recent,#history')) $('recent').hidden = true;
  });
  document.addEventListener(
    'paste',
    (e) => {
      if (e.target.closest('#terms')) {
        e.preventDefault();
        e.stopPropagation();
        pasteText(active, e.clipboardData.getData('text/plain'));
      }
    },
    true,
  );
  document.addEventListener('contextmenu', (e) => {
    if (e.target.closest('#terms')) {
      e.preventDefault();
      menu({ x: e.clientX, y: e.clientY }, [
        ['复制', 'Copy', () => $('copy').click()],
        ['粘贴', 'ClipboardPaste', () => $('paste').click()],
        ['全选', 'AlignLeft', () => active.term.selectAll()],
        ['清屏', 'Eraser', () => active.term.clear()],
      ]);
    }
  });
  document.addEventListener(
    'keydown',
    (e) => {
      if (modal.open || e.isComposing) return;
      if (!active) {
        if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'o') {
          e.preventDefault();
          manager();
        }
        return;
      }
      const k = e.key.toLowerCase(),
        terminal = !!e.target.closest('#terms');
      let action;
      if (e.key === 'F11') action = () => $('full').click();
      if (e.altKey && k === 'h') action = toggleRecent;
      if (e.ctrlKey && e.shiftKey && k === 'o') action = manager;
      if ((e.ctrlKey && k === 'l' && !terminal) || (e.altKey && k === 'd'))
        action = () => {
          showPane('files');
          editPath();
        };
      if (e.ctrlKey && e.shiftKey && k === 'f') action = () => $('search').click();
      if (e.ctrlKey && terminal && k === 'c' && (e.shiftKey || active.term.hasSelection()))
        action = () => $('copy').click();
      if (e.ctrlKey && terminal && k === 'v') action = () => $('paste').click();
      if (e.key === 'Escape') {
        if (!$('popover').hidden) action = () => ($('popover').hidden = true);
        else if (!$('recent').hidden) action = toggleRecent;
        else if (!$('searchBar').hidden) action = () => $('endFind').click();
        else if ($('desktop').dataset.full) action = () => $('full').click();
      }
      if (action) {
        e.preventDefault();
        e.stopPropagation();
        action();
      }
    },
    true,
  );
}
wire();
bridge('init');
