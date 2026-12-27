'use strict';

function filePermissions(s, path) {
  if (!s || s !== active || s.phase !== 'ready' || options.lowLoad || modal.open) return;
  if (s.permissionRequest?.op) return toast('上次权限操作仍在等待服务器响应');
  const req = { path, directory: s.path, op: 'permissions' };
  const columns = ['读取', '写入', '执行'];
  const rows = ['所有者', '用户组', '其他用户'].map((role, i) =>
    `<tr><th scope="row">${role}</th>${columns.map((label, j) =>
      `<td><label><input type="checkbox" aria-label="${role}${label}" data-bit="${1 << (8 - i * 3 - j)}"></label></td>`
    ).join('')}</tr>`
  ).join('');
  dialog(
    '文件权限',
    'LockKeyhole',
    `<div class="permissionPath">${esc(path)}</div>
     <div id="permissionOwner" class="dim">正在读取权限…</div>
     <fieldset id="permissionValues" disabled>
       <table id="permissionGrid" aria-label="访问权限">
         <thead><tr><th scope="col">身份</th><th scope="col">读取 r</th>
           <th scope="col">写入 w</th><th scope="col">执行 x</th></tr></thead>
         <tbody>${rows}</tbody>
       </table>
       <div class="permissionModeRow">
         <label for="permissionMode">八进制</label>
         <input id="permissionMode" class="entry mono" inputmode="numeric" spellcheck="false"
           aria-describedby="permissionHint" placeholder="644">
         <output id="permissionBits" class="mono"></output>
       </div>
       <small id="permissionHint">仅应用到当前项目，不修改子项。</small>
     </fieldset>`,
    '应用',
    null,
    () => {
      if (!req.op) s.permissionRequest = null;
    },
    'permissions',
  );
  req.panel = $('permissionValues');
  req.apply = $('confirm');
  // Typing Enter in the octal field must not submit a permission change.
  req.apply.type = 'button';
  req.apply.disabled = true;
  s.permissionRequest = req;
  send(s, { op: 'permissions', path });
}

function editPermissions(s, req, m) {
  const previous = m.mode;
  const { kind, uid, gid } = m;
  const identified = (kind === 'file' || kind === 'directory') &&
    [uid, gid].every((value) => Number.isInteger(value) && value >= 0 && value <= 0xffffffff);
  const special = previous & 0o7000;
  const input = $('permissionMode');
  const bits = $('permissionBits');
  const boxes = [...req.panel.querySelectorAll('[data-bit]')];
  $('permissionOwner').textContent = `所有者 UID  ${m.uid ?? '—'}　　用户组 GID  ${m.gid ?? '—'}`;
  if (special) $('permissionHint').textContent = `保留特殊位 ${special.toString(8)}，不修改子项。`;
  const parse = () => {
    if (!/^[0-7]{3,4}$/.test(input.value)) return null;
    const value = parseInt(input.value, 8);
    if (input.value.length === 4 && (value & 0o7000) !== special) return null;
    return special | value;
  };
  const render = (mode) => {
    req.apply.disabled = !identified || mode === null || mode === previous;
    input.setAttribute('aria-invalid', mode === null);
    if (mode === null) {
      bits.textContent = '—';
      return error('请输入 3 位八进制数（0–7），如 644。输入 4 位时请保留原特殊位。');
    }
    error('');
    const symbolic = boxes.map((box, i) => {
      box.checked = !!(mode & Number(box.dataset.bit));
      const flag = 'rwx'[i % 3];
      if (flag === 'x' && (special & (0o4000 >> Math.floor(i / 3)))) {
        const letter = i === 8 ? 't' : 's';
        return box.checked ? letter : letter.toUpperCase();
      }
      return box.checked ? flag : '-';
    });
    bits.textContent = symbolic.join('');
  };
  const setMode = (mode) => {
    input.value = mode.toString(8).padStart(3, '0');
    render(mode);
  };
  input.oninput = () => render(parse());
  for (const box of boxes)
    box.onchange = () => setMode(boxes.reduce(
      (value, b) => b.checked ? value | Number(b.dataset.bit) : value, special,
    ));
  req.apply.onclick = () => {
    const mode = parse();
    if (!identified || mode === null || mode === previous || req.op || s.permissionRequest !== req) return;
    if (!modal.open || $('permissionValues') !== req.panel) return;
    if (s !== active || s.phase !== 'ready' || options.lowLoad) return error('会话不可用，请重新打开权限窗口。');
    req.op = 'chmod';
    req.mode = mode;
    req.panel.disabled = req.apply.disabled = true;
    req.apply.textContent = '应用中…';
    $('cancel').textContent = '关闭';
    send(s, { op: 'chmod', path: req.path, mode, previous, kind, uid, gid });
  };
  req.panel.disabled = !identified;
  setMode(previous);
  if (!identified) error('服务器未提供完整的文件类型或归属信息，仅支持查看权限。');
}

function receivePermissions(s, m) {
  const req = s.permissionRequest;
  if (!req) return false;
  const op = m.type === 'fileError' ? m.op : m.type;
  if (m.type !== 'closed' && (op !== req.op || m.path !== req.path)) return false;
  const visible = modal.open && $('permissionValues') === req.panel;
  s.permissionRequest = null;
  if (m.type === 'closed' || m.type === 'fileError' || !Number.isInteger(m.mode) || m.mode < 0 || m.mode > 0o7777) {
    const reason = m.type === 'closed' ? '连接已断开，请重新连接后核对权限。' : m.text || '无法确认文件权限。';
    if (visible) {
      req.panel.disabled = req.apply.disabled = true;
      req.apply.textContent = '应用';
      $('cancel').textContent = '关闭';
      if (req.op === 'permissions') $('permissionOwner').textContent = '';
      error(reason);
    } else if (req.op === 'chmod') toast(displayPath(req.path) + ' · ' + reason);
    if (m.unconfirmed && s.phase === 'ready' && s.path === req.directory)
      send(s, { op: 'list', path: s.path });
    return true;
  }
  if (op === 'chmod') {
    if (visible) {
      closeDialog();
      toast(m.mode === req.mode ? '权限已更新' : '服务器返回的权限与申请值不同，请重新核对');
    }
    if (s.phase === 'ready' && s.path === req.directory) send(s, { op: 'list', path: s.path });
  } else if (visible) {
    req.op = null;
    s.permissionRequest = req;
    editPermissions(s, req, m);
  }
  return true;
}
