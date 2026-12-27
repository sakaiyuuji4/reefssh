'use strict';

function fileDialog(s, op, path) {
  if (!s || modal.open || !filesVisible(s) || !path) return;
  if (s.phase !== 'ready') return toast('连接已断开');
  if (s.fileChange || s.moving) return toast('请等待上一次文件操作完成');
  if (op === 'chmod') return filePermissions(s, path);
  const rename = op === 'rename';
  const folder = op === 'mkdir';
  const id = folder ? 'folderName' : 'newName';
  const dir = rename ? parentPath(path) : path;
  dialog(
    rename ? '重命名' : folder ? '新建文件夹' : '新建文件',
    rename ? 'Pencil' : folder ? 'FolderPlus' : 'FileText',
    `<p class="mono">${esc(displayPath(dir))}</p>
     <label>${rename ? '新名称' : folder ? '文件夹名称' : '文件名'}
     <input class="entry" id="${id}" autocomplete="off" required autofocus spellcheck="false"></label>`,
    rename ? '重命名' : '创建',
    () => changeFile(s, op, path, $(id).value, $('confirm')),
  );
  const input = $(id);
  if (rename) input.value = fileNameOf(path);
  input.select();
}

function submitRename(s, path, name) {
  changeFile(s, 'rename', path, name, null);
}

function changeFile(s, op, path, name, button) {
  const warn = button ? error : toast;
  if (s !== active || s.phase !== 'ready' || options.lowLoad) return warn('当前连接不可用');
  if (s.moving || s.fileChange) return warn('请等待上一次文件操作完成');
  if (!name.trim() || name === '.' || name === '..' || /[\/\x00-\x1f\x7f]/.test(name))
    return warn('名称不能为空或包含斜杠、控制字符、单独的 . 或 ..');
  if (op === 'rename' && name === fileNameOf(path)) {
    if (button) closeDialog();
    return;
  }
  const request = op === 'rename' ? { op, path, name } : { op, path: joinPath(path, name), manualRefresh: true };
  s.fileChange = { op, button, path: request.path };
  if (button) {
    button.disabled = true;
    modal.querySelector('input').disabled = true;
    $('cancel').textContent = '关闭';
    error('');
  }
  send(s, request);
}

function fileChangeResult(s, m) {
  const req = s.fileChange;
  if (!req) return;
  s.fileChange = null;
  const visible = req.button && modal.open && $('confirm') === req.button;
  if (m.type !== 'renamed' && m.type !== 'created') {
    if (visible) {
      req.button.disabled = !!m.unconfirmed || s.phase !== 'ready';
      const input = modal.querySelector('input');
      input.disabled = req.button.disabled;
      if (!input.disabled) {
        $('cancel').textContent = '取消';
        input.focus();
      }
      error(m.text);
    } else toast(m.text);
    if (m.unconfirmed) refreshFolders(s, [], [parentPath(req.path)]);
    return;
  }
  if (visible) closeDialog();
  if (m.type === 'renamed') {
    if (parentPath(m.path) === s.path && s.fileSelection?.delete(fileNameOf(m.path))) {
      s.selected = s.fileAnchor = fileNameOf(m.destination);
      s.fileSelection.add(s.selected);
    }
    refreshFolders(s, [m]);
  } else {
    const dir = parentPath(m.path);
    refreshFolders(s, [], [dir]);
    if (dir !== s.path) toast('已创建 ' + displayPath(m.path));
  }
}
