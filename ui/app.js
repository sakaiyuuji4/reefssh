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
const panelRequests = new Set([
  'list', 'tree', 'open', 'mkdir', 'move', 'rename', 'createFile', 'permissions', 'chmod', 'preview',
  'upload', 'download', 'component', 'processView',
]);
function send(s, message) {
  if (options.lowLoad && panelRequests.has(message.op)) return;
  if (message.op === 'input') activityInput(s, message.data);
  if (message.op === 'command') activityInput(s, message.command + '\r');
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
function closePopover() {
  const box = $('popover');
  if (box.hidden && !box.onclick) return;
  box.hidden = true;
  box.onclick = null;
  box.replaceChildren();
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
    const run = items[b.dataset.at][2];
    closePopover();
    run();
  };
}
const sessions = new Map();
let active,
  counter = 0,
  profiles = [],
  savedPasswords = new Set(),
  previous = {},
  options = { font: 15, scrollback: 3000, interval: 2, keep: false, blink: false, downloadLimit: 0, retries: 3, lowLoad: false };
let downloadPath = '', customDownload = false;
let modalCancel = null,
  edit = null;
const modal = $('dialog');
let terminalPanel = null;
function openTerminalPanel(id, label, trigger, controls) {
  closeTerminalPanel();
  closeQuickPicker();
  closePopover();
  $('recent').hidden = true;
  const panel = document.createElement('section');
  panel.id = id;
  panel.className = 'terminalPanel';
  panel.setAttribute('aria-label', label);
  panel.trigger = trigger;
  panel.controls = controls;
  for (const button of controls) button.setAttribute('aria-expanded', 'true');
  $('terminal').append(panel);
  terminalPanel = panel;
  return panel;
}
function closeTerminalPanel(restoreFocus = false) {
  if (!terminalPanel) return;
  const { trigger, controls } = terminalPanel;
  for (const button of controls) button.setAttribute('aria-expanded', 'false');
  terminalPanel.remove();
  terminalPanel = null;
  if (restoreFocus) {
    const target = trigger === $('progress') && !trigger.textContent ? $('transfers') : trigger;
    target.focus({ preventScroll: true });
  }
}
const profileId = (p) => p.user + '@[' + p.host.toLowerCase() + ']:' + p.port;
function closeDialog() {
  closePreview();
  releaseProcesses();
  if ($('secret')) $('secret').value = '';
  modalCancel = null;
  delete modal.dataset.trust;
  delete modal.dataset.credential;
  delete modal.dataset.editingProfile;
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
  closeTerminalPanel();
  closeQuickPicker();
  closePopover();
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
function quickConnect(p, replaceId) {
  if (!p || modal.open) return;
  if (replaceId) removeSession(replaceId, false);
  create(p, '', true);
}
function profileMenu(p, anchor) {
  if (!p || modal.open) return;
  const key = profileId(p);
  const items = [['编辑', 'Pencil', () => login(p, true)]];
  if (savedPasswords.has(key))
    items.push(['忘记密码', 'LockKeyhole', () => bridge('forgetPassword', { profile: p })]);
  items.push(['移除', 'Trash2', () => confirmBox('移除连接', '移除 ' + (p.name || p.host) + ' 和本地命令记录？', '移除', () => {
    bridge('remove', { profile: p });
    delete previous[key];
    for (const s of sessions.values()) if (s.keyId === key) s.commands = [];
    if (active?.pane === 'commands') renderDetails(active, true);
  })]);
  menu(anchor, items);
  $('popover').firstElementChild.id = 'quickEdit';
}
function rememberPasswordField(saveConnection = false) {
  return `<label class="check"><input type="checkbox" id="rememberPassword"> 记住密码${saveConnection ? '（同时保存连接）' : ''}</label>`;
}
function login(p = { host: '', port: 22, user: '', name: '', keyPath: '' }, editing = false) {
  dialog(
    editing ? '编辑连接' : p.host ? '连接服务器' : '新建 SSH 连接',
    'SquareTerminal',
    `
    <label>连接名称<input id="alias" class="entry" maxlength="70" placeholder="可选，默认使用主机地址"></label>
    <div class="fields"><label>主机地址<input id="host" class="entry" placeholder="IP 地址或域名" required maxlength="255" spellcheck="false"></label>
    <label style="flex:0 0 96px">端口<input id="port" type="number" min="1" max="65535" required class="entry"></label></div>
    <div class="fields"><label>用户名<input class="entry" id="user" required maxlength="128" spellcheck="false" placeholder="Linux 用户名"></label>
    <label>认证方式<select class="entry" id="auth"><option value="pw">密码</option><option value="key">私钥文件</option></select></label></div>
    <label id="keyBlock" hidden>私钥文件<div class="keyField"><input id="keyPath" class="entry" placeholder="选择本地私钥" spellcheck="false"><button id="pick" title="浏览" type="button">${icon('FolderOpen')}</button></div></label>
    ${editing ? '' : `<label><span id="passLabel"></span><input type="password" maxlength="4096" class="entry" id="secret" autocomplete="new-password"></label>
    <div class="fields"><label class="check"><input type="checkbox" id="remember" checked> 保存连接</label>
    ${rememberPasswordField()}</div>`}`,
    editing ? '保存' : '连接',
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
      if (editing) {
        $('confirm').disabled = true;
        bridge('editProfile', { previous: p, profile });
        return;
      }
      const secret = $('secret').value;
      const rememberPassword = !profile.keyPath && $('remember').checked && $('rememberPassword').checked;
      if ($('remember').checked) bridge('profile', { profile });
      closeDialog();
      create(profile, secret, false, rememberPassword);
    },
  );
  $('alias').value = p.name;
  if (editing) modal.dataset.editingProfile = 'true';
  $('host').value = p.host;
  $('port').value = p.port;
  $('user').value = p.user;
  $('auth').value = p.keyPath ? 'key' : 'pw';
  $('keyPath').value = p.keyPath || '';
  $('pick').onclick = () => bridge('selectKey');
  if (!editing) {
    $('remember').onchange = () => {
      if (!$('remember').checked) $('rememberPassword').checked = false;
    };
    $('rememberPassword').onchange = () => {
      if ($('rememberPassword').checked) $('remember').checked = true;
    };
  }
  $('auth').onchange = () => {
    const key = $('auth').value === 'key';
    $('keyBlock').hidden = !key;
    if (editing) return;
    $('secret').value = '';
    $('rememberPassword').checked = false;
    $('rememberPassword').parentElement.hidden = key;
    $('passLabel').textContent = key ? '私钥口令（可选）' : '密码';
  };
  $('auth').onchange();
  $(editing ? 'alias' : p.host ? 'secret' : 'host').focus();
}
function openDownloads() {
  bridge('openDownloads');
}
function showDownloadPath() {
  updateDownloadTitle();
  if (!$('downloadPath')) return;
  $('downloadPath').value = $('downloadPath').title = downloadPath;
  $('resetDownloads').disabled = !customDownload;
}
function settings() {
  dialog(
    '设置',
    'Settings',
    `<div class="fields"><label>终端字号<input class="entry" type="number" id="font" min="11" max="26" value="${options.font}" required></label>
   <label title="仅对新连接生效">终端回滚（行）<input class="entry" id="scrollback" type="number" min="100" max="10000" value="${options.scrollback}" required></label>
   <label>监控间隔（秒）<input class="entry" id="interval" type="number" min="1" max="30" value="${options.interval}" required></label></div>
   <label>下载目录<span class="fields"><input class="entry" id="downloadPath" readonly>
    <button type="button" id="chooseDownloads">选择目录</button>
    <button type="button" id="resetDownloads">恢复默认</button></span></label>
   <div class="fields"><label>下载限速（KiB/s）<input class="entry" type="number" id="downloadLimit" title="按任务限速，0 不限速" min="0" max="1048576" required value="${Number(options.downloadLimit)}"></label>
    <label>自动重试（次）<input class="entry" id="retries" type="number" min="0" max="6" required value="${Number(options.retries)}"></label></div>
   <div class="fields"><label class="check" title="关闭后清除本机历史"><input type="checkbox" id="keep" ${options.keep ? 'checked' : ''}> 本地历史（明文）</label>
    <label class="check"><input type="checkbox" id="blink" ${options.blink ? 'checked' : ''}> 光标闪烁</label></div>
   <div class="shortcuts"><span><kbd>Ctrl+Shift+C</kbd>复制</span><span><kbd>Ctrl+Shift+V</kbd>粘贴</span><span><kbd>Ctrl+Shift+F</kbd>查找</span>
   <span><kbd>Alt+H</kbd>历史</span><span><kbd>Alt+D</kbd>路径</span><span><kbd>F11</kbd>专注</span></div>`,
    '保存',
    () => {
      const intervalChanged = Number($('interval').value) !== options.interval;
      options = {
        ...options,
        font: Number($('font').value),
        scrollback: Number($('scrollback').value),
        interval: Number($('interval').value),
        downloadLimit: Number($('downloadLimit').value),
        retries: Number($('retries').value),
        keep: $('keep').checked,
        blink: $('blink').checked,
      };
      bridge('options', { options });
      for (const s of sessions.values()) {
        s.term.options.fontSize = options.font;
        syncCursorBlink(s);
        if (intervalChanged && s.phase === 'ready')
          send(s, { op: 'interval', interval: options.interval });
      }
      closeDialog();
      fit();
      active?.term.focus();
    },
  );
  $('chooseDownloads').onclick = () => bridge('chooseDownloads');
  $('resetDownloads').onclick = () => bridge('resetDownloads');
  showDownloadPath();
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
    if (s.needSecret) {
      const reason = s.needSecret.reason;
      s.needSecret = false;
      activate(s);
      const p = s.profile;
      const saved = profiles.some((profile) => profileId(profile) === s.keyId && !profile.keyPath);
      dialog(
        p.user + '@' + p.host + (p.port === 22 ? '' : ':' + p.port),
        'LockKeyhole',
        `<label>${p.keyPath ? '私钥口令' : '密码'}<input type="password" maxlength="4096" class="entry" id="secret" autocomplete="new-password"></label>
        ${p.keyPath ? '' : rememberPasswordField(!saved)}`,
        '连接',
        () => {
          const password = $('secret').value;
          const rememberPassword = !p.keyPath && $('rememberPassword').checked;
          if (rememberPassword && !saved) bridge('profile', { profile: p });
          closeDialog();
          send(s, { op: 'provideSecret', password, rememberPassword });
        },
        () => removeSession(s.id, true, true),
      );
      modal.dataset.credential = String(s.id);
      if (reason) error(reason);
      $('secret').focus();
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
  closeTerminalPanel();
  closeQuickPicker();
  modal.className = 'edit';
  modal.innerHTML = `<div class="dialogTitle">${icon('FileText')}<span id="editorTitle"></span><button id="close" class="push">${icon('X')}</button></div>
    <div class="codeBox"><div id="lineNumbers" aria-hidden="true"></div><textarea id="editText" spellcheck="false" wrap="off" autocomplete="off"></textarea></div>
    <div class="actions"><span id="editorInfo" role="status"></span>
    <button id="copyDraft" class="push" title="复制编辑器中的全部内容">${icon('Copy')}复制草稿</button>
    <button id="discard" hidden>放弃修改</button><button id="cancel">关闭</button>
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
    $('editorInfo').textContent = edit.blocked ||
      (area.value === edit.initial ? '' : '未保存 · ') + 'UTF-8  ·  Ctrl+S 保存';
    $('discard').hidden = true;
    $('save').disabled = !!edit.blocked || edit.pending || area.value === edit.initial || s.phase !== 'ready';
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
  $('copyDraft').onclick = () => copy(area.value);
  $('discard').onclick = () => closeEditor(true);
  $('save').onclick = () => {
    if (edit.blocked || edit.pending || s.phase !== 'ready') return;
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
  if (!discard && (edit.pending || edit.initial !== $('editText').value)) {
    $('editorInfo').textContent = edit.pending
      ? '尚未确认写入结果。关闭不会撤销远程写入，请先复制草稿。'
      : edit.blocked || '有未保存的修改';
    $('discard').hidden = false;
    return;
  }
  edit.observer.disconnect();
  edit = null;
  closeDialog();
}
function editResult(s, m) {
  if (edit?.s !== s || (m.path && edit.path !== m.path)) return;
  if (!edit.pending && m.type !== 'closed') return;
  if (m.unconfirmed || (m.type === 'closed' && edit.pending)) {
    edit.blocked = '保存结果未知，请复制草稿，重新打开远程文件后核对。';
  } else if (m.type === 'closed' && !edit.blocked) {
    edit.blocked = '连接已断开。请复制草稿，重连后再编辑。';
  }
  edit.pending = false;
  $('editText').readOnly = false;
  $('save').disabled = !!edit.blocked || m.type === 'saved' || s.phase !== 'ready';
  $('editorInfo').textContent = edit.blocked || (m.type === 'saved' ? '已保存 · UTF-8' : m.text);
  $('editorInfo').title = m.text || '';
  if (m.type === 'saved') {
    $('discard').hidden = true;
    edit.token = m.token;
    edit.initial = edit.sent;
    send(s, { op: 'list', path: s.path });
  }
}
function renderQuickHosts() {
  $('desktop').classList.toggle('firstVisit', profiles.length === 0);
  $('welcome').setAttribute('aria-labelledby', profiles.length ? 'quickTitle' : 'greeting');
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
  $('showMonitor').disabled = options.lowLoad;
  for (const id of ['showBottom', 'ipCopy', 'allProcs', 'iface']) $(id).disabled = on || options.lowLoad;
}
function restoreLayout() {
  const desktop = $('desktop');
  if (desktop.dataset.full) {
    desktop.className = desktop.dataset.full.slice(1);
    desktop.classList.toggle('lowLoad', options.lowLoad);
    delete desktop.dataset.full;
    $('full').innerHTML = icon('Maximize');
  }
}
function syncCursorBlink(s) {
  if (!s) return;
  const blink =
    options.blink === true && s === active && s.phase === 'ready' && !options.lowLoad && !document.hidden && document.hasFocus();
  s.root.classList.toggle('steadyCursor', !blink);
  if (s.term.options.cursorBlink !== blink) s.term.options.cursorBlink = blink;
}
function displayLowLoad() {
  $('desktop').classList.toggle('lowLoad', options.lowLoad);
  $('lowLoad').setAttribute('aria-pressed', options.lowLoad);
  syncCursorBlink(active);
  setLanding(!active);
}
function releaseSessionView() {
  closeTerminalPanel();
  closePopover();
  releaseFileView();
}
function toggleLowLoad() {
  releaseSessionView();
  options.lowLoad = !options.lowLoad;
  bridge('options', { options });
  displayLowLoad();
  closeColumnMenu();
  if (options.lowLoad) clearProcessList($('results'));
  for (const s of sessions.values()) {
    s.light = null;
    if (options.lowLoad) {
      s.data = s.processFrame = s.frozen = null;
      s.collectArgs = false;
      s.monitor = 'background';
      s.metricError = '';
      s.series = [];
    } else {
      // New low-load sessions get their initial directory from the SFTP worker.
      const path = s.refreshPath || s.path;
      if (path && s.phase === 'ready') send(s, { op: 'list', path });
      s.refreshPath = null;
    }
  }
  if (!active) return;
  if (!options.lowLoad) {
    renderMonitor(active);
    showPane(active.pane, false);
  }
  updateStatus(active);
  active.term.focus();
}
function showStart(page = addPage()) {
  releaseSessionView();
  currentPage = page;
  const last = active;
  if (last) last.draft = $('cmd').value;
  restoreLayout();
  clearTimeout(lightExpiry);
  active = null;
  if (last) {
    last.root.hidden = true;
    syncProcessSampling(last);
    syncCursorBlink(last);
  }
  setLanding(true);
  $('reconnect')?.remove();
  $('recent').hidden = $('searchBar').hidden = true;
  $('cmd').value = $('find').value = '';
  clearProcessList($('results'));
  $('componentDesk').replaceChildren();
  delete $('componentDesk').dataset.session;
  $('commandRows')?.replaceChildren();
  closeColumnMenu();
  $('recentItems').replaceChildren();
  renderTabs();
  renderQuickHosts();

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
function create(profile, password = '', quick = false, rememberPassword = false) {
  const id = ++counter;
  const term = new Terminal({
    fontSize: options.font,
    fontFamily: '"Cascadia Mono",Consolas,"Microsoft YaHei UI",monospace',
    lineHeight: 1.22,
    allowTransparency: true,
    scrollback: options.scrollback,
    cursorBlink: false,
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
  s.fromStart = !!currentPage && !currentPage.session;
  s.page = s.fromStart ? currentPage : addPage();
  s.page.session = s;
  sessions.set(id, s);
  // xterm measures its container while opening.
  setLanding(false);
  term.open(root);
  initActivity(s);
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
  s.monitor = monitorMode(s);
  bridge('connect', {
    id,
    quick,
    profile,
    password,
    rememberPassword,
    monitor: s.monitor,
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
// A page keeps its position when an empty tab becomes a terminal.
const pages = [];
let pageSequence = 0, currentPage;
function addPage() {
  const page = { id: ++pageSequence, session: null };
  pages.push(page);
  return page;
}
function focusPage(page) {
  if (page?.session) activate(page.session);
  else showStart(page || addPage());
}
function dropPage(page) {
  const i = pages.indexOf(page);
  if (i < 0) return;
  pages.splice(i, 1);
  if (page === currentPage) focusPage(pages[i] || pages[i - 1]);
  else renderTabs();
}
function renderTabs() {
  $('tabs').innerHTML = pages.map((page) => {
    const s = page.session;
    const cls = page === currentPage ? 'tab current' : 'tab';
    if (!s) return `<div class="${cls}" data-start="${page.id}">${icon('PlugZap')}<b>快速连接</b>${
      pages.length > 1 ? '<button title="关闭标签">' + icon('X') + '</button>' : ''
    }</div>`;
    return `<div class="${cls}" data-id="${s.id}" title="${esc(s.profile.user + '@' + s.profile.host)}"><span class="dot ${s.phase === 'ready' ? 'ok' : s.phase === 'waiting' ? 'wait' : 'off'}"></span>
       <b>${esc(s.profile.name || s.profile.host)}</b>
       <button title="关闭会话">${icon('X')}</button></div>`;
  }).join('');
  $('tabs').querySelector('.current')?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
}
function activate(s) {
  if (!s) return;
  if (active !== s) releaseSessionView();
  currentPage = s.page;
  setLanding(false);
  const last = active;
  if (active) active.draft = $('cmd').value;
  active = s;
  if (last && last !== s) {
    syncProcessSampling(last);
    syncCursorBlink(last);
  }
  for (const item of sessions.values()) item.root.hidden = item !== s;
  $('cmd').value = s.draft;
  $('cmd').disabled = $('execute').disabled = s.phase !== 'ready';
  $('recent').hidden = $('searchBar').hidden = true;
  syncTransfers(s);
  $('session').innerHTML = icon('LockKeyhole') + esc(s.profile.user + '@' + s.profile.host);
  renderTabs();
  if (!options.lowLoad) {
    renderMonitor(s);
    showPane(s.pane, false);
  }
  fit();
  s.term.focus();
  syncCursorBlink(s);
  updateStatus(s);
  $('reconnect')?.remove();
  if (s.phase === 'closed') {
    const b = document.createElement('button');
    b.id = 'reconnect';
    b.className = 'primary';
    b.textContent = '重新连接';
    b.onclick = () => quickConnect(s.profile, s.id);
    $('terminal').append(b);
  }
}
let lightExpiry;
function updateStatus(s) {
  if (s !== active) return;
  clearTimeout(lightExpiry);
  $('transport').textContent = !options.lowLoad && s.phase === 'ready' && s.path ? 'SSH 2  ·  SFTP' : 'SSH 2';
  let text =
    s.pane === 'files'
      ? s.path
        ? `${s.visible?.length ?? s.entries.length} 个项目${s.fileSelection?.size > 1 ? '　已选中 ' + s.fileSelection.size + ' 项' : s.selected ? '　已选中 ' + s.selected : ''}`
        : s.fileError || '等待文件服务'
      : '';
  if (s.pane === 'files' && s.fileBatch) text = `已读取 ${s.fileBatch.entries.length} 个项目…`;
  else if (s.pane === 'files' && s.partialFiles) text += '　仅显示部分项目';
  if (options.lowLoad && s.phase === 'ready') {
    const left = s.light ? s.light.time + 45000 - Date.now() : 0;
    text = '低负载 · 等待采样';
    if (left > 0) {
      const { load, latency } = s.light;
      text = `负载 ${load}　·　SSH 延迟 ${latency < 1 ? '< 1' : latency} ms`;
      lightExpiry = setTimeout(() => updateStatus(s), left);
    }
  }
  if (s.phase === 'closed') text = '会话已结束';
  if (s.phase === 'waiting') text = '正在连接…';
  $('status').textContent = text || s.profile.name || s.profile.host;
}
function removeSession(id, fallback = true, restoreStart = false) {
  const s = sessions.get(id);
  if (!s) return;
  if (active === s) {
    releaseSessionView();
    clearTimeout(lightExpiry);
  }
  send(s, { op: 'close' });
  s.term.dispose();
  s.root.remove();
  sessions.delete(id);
  const page = s.page;
  if (s === active) active = null;
  page.session = null;
  if (!fallback) return;
  if (restoreStart && s.fromStart) focusPage(page);
  else dropPage(page);
}
function showPane(pane, unhide = true) {
  if (!active || options.lowLoad) return;
  closeColumnMenu();
  if (active.pane !== pane) {
    closePopover();
    releaseFileView();
  }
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
  if (pane === 'files') {
    if (filesVisible(s)) renderFiles(s);
  } else renderDetails(s, true);
  updateStatus(s);
}
function terminalBytes(encoded) {
  if (Uint8Array.fromBase64) return Uint8Array.fromBase64(encoded);
  // Older WebViews can skip the per-byte iterator and intermediate array.
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}
function receive(m) {
  if (m.type === 'init' || m.type === 'profiles' || m.type === 'savedPasswords') {
    savedPasswords = new Set(m.savedPasswords || []);
    if (m.type === 'savedPasswords') return;
  }
  if (m.type === 'pluginDirectory') return pluginDirectoryUpdated(m);
  if (m.type === 'init' || m.type === 'downloads') {
    downloadPath = m.downloadPath || '';
    customDownload = !!m.customDownload;
    showDownloadPath();
    if (m.type === 'downloads') return toast('下载目录已更新');
  }
  switch (m.type) {
    case 'init':
      for (const [k, v] of Object.entries(m.notes || {})) processNotes.set(k, v);
      receiveGroups(m);
      profiles = m.profiles || [];
      previous = m.commands || {};
      if (m.options) options = { ...options, ...m.options };
      options.scrollback = Number.isInteger(options.scrollback)
        ? Math.max(100, Math.min(10000, options.scrollback)) : 3000;
      options.lowLoad = options.lowLoad === true;
      displayLowLoad();
      initComponents();
      if (!sessions.size) showStart();
      return;
    case 'historyEntry':
    case 'historyCleared':
      historyChanged(m.key, m.command);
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
      if (m.edited && modal.dataset.editingProfile) closeDialog();
      if (!active) renderQuickHosts();
      if ($('hosts')) showHosts();
      return;
    case 'key':
      if ($('keyPath')) $('keyPath').value = m.path;
      return;
  }
  const s = sessions.get(m.id);
  if (m.type === 'notice') {
    if (m.op === 'editProfile' && modal.dataset.editingProfile) {
      $('confirm').disabled = false;
      error(m.text);
      return;
    }
    toast(m.text);
    return;
  }
  if (!s) return;
  // Ignore full snapshots still in flight when the mode changed. In particular,
  // a late directory listing must not trigger any parent-directory requests.
  if (options.lowLoad && (m.type === 'files' || m.type === 'fileBatch')) {
    s.fileBatch = null;
    s.refreshPath = m.path;
    return;
  }
  if (options.lowLoad && ['tree', 'editor'].includes(m.type)) return;
  switch (m.type) {
    case 'output': {
      const content = m.base64 ? terminalBytes(m.base64) : m.text;
      s.term.write(content, () => {
        if (m.ack) send(s, { op: 'ack' });
        if (sessions.has(s.id)) activityOutput(s);
      });
      break;
    }
    case 'foreground':
      receiveForeground(s, m);
      break;
    case 'needSecret':
      s.needSecret = { reason: String(m.reason || '').split(/[\r\n]/, 1)[0].slice(0, 160) };
      nextPending();
      break;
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
      if (s.moving) moveResult(s, { text: '连接已断开，移动结果未确认。请重新连接后检查两处目录。' });
      if (s.fileChange) fileChangeResult(s, { text: '连接已断开，请重新连接后核对结果。' });
      receivePreview(s, m);
      receivePermissions(s, m);
      s.needSecret = false;
      if (modal.dataset.credential === String(s.id)) closeDialog();
      s.fileBatch = null;
      s.light = null;
      s.collectArgs = false;
      s.key = null;
      syncTransfers(s);
      s.metricError = '连接已断开，采样已停止';
      if (taskView?.session === s) taskView.updateStatus();
      if (modal.open && modal.dataset.trust === String(s.id)) closeDialog();
      editResult(s, m);
      s.term.writeln('\r\n\x1b[38;2;255;183;131m' + safeText(m.text) + '\x1b[0m');
      if (s === active) activate(s);
      else renderTabs();
      break;
    case 'lightMetrics':
    case 'metrics':
    case 'metricsError':
      receiveMonitor(s, m);
      break;
    case 'fileBatch':
    case 'files':
      gotFiles(s, m);
      break;
    case 'tree':
      if (s.refreshTree === m.path) s.refreshTree = null;
      cacheTree(s, m.path, m.names, !m.partial);
      if (filesVisible(s)) renderTree(s);
      break;
    case 'editor':
      s.editor = m;
      nextPending();
      break;
    case 'saved':
      editResult(s, m);
      break;
    case 'moved':
      moveResult(s, m);
      break;
    case 'preview':
      receivePreview(s, m);
      break;
    case 'permissions':
    case 'chmod':
      receivePermissions(s, m);
      break;
    case 'created':
    case 'renamed':
      fileChangeResult(s, m);
      break;
    case 'fileError':
      if (m.op === 'preview') {
        receivePreview(s, m);
        break;
      }
      if (m.op === 'permissions' || m.op === 'chmod') {
        receivePermissions(s, m);
        break;
      }
      if (s.fileChange && s.fileChange.op === m.op) {
        fileChangeResult(s, m);
        break;
      }
      if (m.op === 'move') {
        moveResult(s, m);
        break;
      }
      if (m.op === 'tree') {
        if (s.refreshTree === m.path) {
          s.refreshTree = null;
          if (active === s) toast(m.text);
        }
        forgetTree(s, m.path);
        s.expanded.delete(m.path);
        if (filesVisible(s)) renderTree(s);
        break;
      }
      if (s.fileBatch && ['list', 'open', 'mkdir'].includes(m.op)) {
        s.fileBatch = null;
        s.partialFiles = true;
        if (filesVisible(s)) updateStatus(s);
      }
      s.pendingPos = null;
      if (m.op === 'save') editResult(s, m);
      else {
        if (!s.path) {
          s.fileError = m.text;
          if (filesVisible(s)) renderFiles(s);
        }
        if (s === active) {
          toast(m.text);
        }
      }
      break;
    case 'transferTask':
      receiveTransfer(s, m);
      if (!options.lowLoad && m.state === 'complete' && m.direction === 'upload' && s.path === m.destination)
        send(s, { op: 'list', path: s.path });
      if (s === active && ['complete','failed','waiting'].includes(m.state)) toast(m.text);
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
function historyChanged(key, added) {
  const commands = added ? [added, ...(previous[key] || []).filter((x) => x !== added)].slice(0, 200) : [];
  previous[key] = commands;
  for (const tab of sessions.values()) if (tab.keyId === key) tab.commands = commands;
  if (active?.keyId !== key) return;
  if (active.pane === 'commands') renderDetails(active, true);
  if (!$('recent').hidden) renderRecent();
}
function clearCommands() {
  if (!active.commands.length) return;
  const key = active.keyId;
  confirmBox('清空命令历史', '清空此连接的本地命令记录？', '清空', () => bridge('clearHistory', { key }));
}
function execute() {
  const cmd = $('cmd').value,
    s = active;
  if (!cmd.trim() || !canRunCommand(s, cmd)) return;
  send(s, { op: 'command', command: cmd });
  $('cmd').value = '';
  s.draft = '';
  $('recent').hidden = true;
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
  const syncCursor = () => syncCursorBlink(active);
  document.addEventListener('visibilitychange', syncCursor);
  window.addEventListener('blur', syncCursor);
  window.addEventListener('focus', syncCursor);
  initTransfers();
  document.querySelectorAll('[data-i]').forEach((e) => (e.innerHTML = icon(e.dataset.i)));
  initExplorer();
  initFileMoves();
  initMonitor();
  $('quickNew').onclick = () => login();
  $('quickRows').onclick = (e) => {
    const row = e.target.closest('tr[data-profile]');
    if (row) quickConnect(profiles[row.dataset.profile]);
  };
  $('quickRows').oncontextmenu = (e) => {
    const row = e.target.closest('tr[data-profile]');
    if (!row) return;
    e.preventDefault();
    profileMenu(profiles[row.dataset.profile], { x: e.clientX, y: e.clientY });
  };
  $('quickRows').onkeydown = (e) => {
    if (e.isComposing || e.repeat) return;
    const row = e.target.closest('tr[data-profile]');
    if (row && (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10'))) {
      e.preventDefault();
      profileMenu(profiles[row.dataset.profile], row);
      $('quickEdit')?.focus();
    } else if (row && ['Enter', ' '].includes(e.key)) {
      e.preventDefault();
      row.click();
    }
  };
  $('new').onclick = () => login();
  $('manage').onclick = manager;
  $('plus').onclick = () => {
    closeQuickPicker();
    showStart(addPage());
  };
  $('prefs').onclick = settings;
  $('lowLoad').onclick = toggleLowLoad;
  $('ipCopy').onclick = () => {
    if (active) copy(active.profile.host);
  };
  $('tabs').onclick = (e) => {
    const tab = e.target.closest('.tab');
    if (!tab) return;
    if (tab.hasAttribute('data-start')) {
      const page = pages.find((item) => item.id === Number(tab.dataset.start));
      if (page) e.target.closest('button') ? dropPage(page) : focusPage(page);
      return;
    }
    const s = sessions.get(+tab.dataset.id);
    if (!s) return;
    if (e.target.closest('button')) closeSession(s);
    else activate(s);
  };
  $('tabs').onwheel = (e) => {
    $('tabs').scrollLeft += e.deltaY;
  };
  $('showMonitor').onclick = () => {
    $('desktop').classList.toggle('noLeft');
    syncProcessSampling(active);
    if (active) renderMonitor(active);
  };
  $('hideBottom').onclick = $('showBottom').onclick = () => {
    if (!active) return;
    closePopover();
    releaseFileView();
    $('desktop').classList.toggle('noBottom');
    if (filesVisible(active)) renderFiles(active);
    syncProcessSampling(active);
    if (['processes', 'interfaces'].includes(active.pane)) renderDetails(active);
  };
  $('grow').onclick = () => $('desktop').classList.toggle('tall');
  $('full').onclick = () => {
    releaseSessionView();
    const d = $('desktop');
    if (d.dataset.full) restoreLayout();
    else {
      d.dataset.full = '!' + d.className;
      d.classList.add('noLeft', 'noBottom');
      $('full').innerHTML = icon('Minimize');
    }
    if (filesVisible(active)) renderFiles(active);
    syncProcessSampling(active);
    redrawMonitor(active);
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
    if (!active || options.lowLoad) return;
    if (active.pane === 'files') {
      if (filesVisible(active)) renderList(active);
    } else if (active.pane !== 'commands') renderDetails(active);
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
    if (terminalPanel && !terminalPanel.contains(e.target) &&
        !terminalPanel.controls.some((button) => button.contains(e.target)) &&
        !e.target.closest('#split, #sidebarSizer, #grow, #showMonitor')) closeTerminalPanel();
    if (!e.target.closest('#popover')) closePopover();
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
      if (terminalPanel && e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        closeTerminalPanel(true);
        return;
      }
      if (!active) {
        if (e.key === 'Escape') closePopover();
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
          if (options.lowLoad) return;
          showPane('files');
          editPath();
        };
      if (e.ctrlKey && e.shiftKey && k === 'f') action = () => $('search').click();
      if (e.ctrlKey && terminal && k === 'c' && (e.shiftKey || active.term.hasSelection()))
        action = () => $('copy').click();
      if (e.ctrlKey && terminal && k === 'v') action = () => $('paste').click();
      if (e.key === 'Escape') {
        if (!$('popover').hidden) action = closePopover;
        else if (!$('recent').hidden) action = toggleRecent;
        else if (!$('searchBar').hidden) action = () => $('endFind').click();
        else if ($('desktop').dataset.full) action = () => $('full').click();
      }
      if (action) {
        e.preventDefault();
        e.stopPropagation();
        closeTerminalPanel();
        action();
      }
    },
    true,
  );
}
wire();
bridge('init');
