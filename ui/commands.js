'use strict';

const commandGroups = new Map();
const groupWrites = new Map();
const commandKey = (s) => s.keyId;
const groupsFor = (s) => commandGroups.get(commandKey(s)) || [];
const commandBytes = (text) => new TextEncoder().encode(text).length;
const commandControls = /[\x00-\x1f\x7f-\x9f\u2028\u2029]/;

function receiveGroups(m) {
  if (m.type === 'init') {
    commandGroups.clear();
    for (const [key, groups] of Object.entries(m.groups || {})) commandGroups.set(key, groups);
    return;
  }
  const pending = groupWrites.get(m.key);
  groupWrites.delete(m.key);
  const editing = pending?.form?.isConnected;
  if (m.type === 'groupsError') {
    if (editing) {
      $('confirm').disabled = false;
      error(m.text);
    } else toast(m.text);
    return;
  }
  commandGroups.set(m.key, m.groups);
  if (editing) closeDialog();
  if (active?.pane === 'commands' && commandKey(active) === m.key) {
    if (pending?.form && pending.session === active) {
      active.groupTab = true;
      active.commandFilter = '';
    }
    renderCommands(active, true);
  }
  if (pending) toast(pending.form ? '命令组已保存' : '命令组已删除');
}

function saveCommandGroups(s, groups, form) {
  const key = commandKey(s);
  if (groupWrites.has(key)) return toast('正在保存，请稍候');
  groupWrites.set(key, { form, session: s });
  if (form) $('confirm').disabled = true;
  bridge('saveGroups', { key, groups });
}

function groupError({ name, dir, commands }) {
  if (!name.trim() || [...name].length > 60 || commandControls.test(name))
    return '请输入 1 至 60 个字符的名称';
  if (dir && (!dir.startsWith('/') || [...dir].length > 1024 || commandControls.test(dir)))
    return '执行目录应以 / 开头，最多 1024 个字符，不能含控制字符';
  if (!commands.trim()) return '请输入要执行的命令';
  if (commandBytes(commands) > 8192) return '命令内容超过 8192 字节，请缩短后保存';
  if (/[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(commands)) return '命令中只能包含换行和制表符两种控制字符';
}

function editGroup(s, index = -1, seed = '') {
  const groups = groupsFor(s);
  if (groupWrites.has(commandKey(s))) return toast('正在保存，请稍候');
  if (index < 0 && groups.length >= 100) return toast('此连接已保存 100 个命令组');
  const item = groups[index] || { name: '', dir: '', commands: seed };
  dialog(
    index < 0 ? '新建命令组' : '编辑命令组',
    'SquareTerminal',
    `<label>名称<input id="groupName" class="entry" required placeholder="例如，查看服务状态" autofocus></label>
     <div class="groupLocation"><label>执行目录（可选）<input id="groupDir" class="entry" spellcheck="false" placeholder="留空使用终端当前目录，例如 /var/log"></label>
       <button type="button" id="useFilePath">${icon('FolderOpen')}使用文件面板路径</button></div>
     <label><span class="groupLabel">命令内容<small class="push" id="groupSize"></small></span>
       <textarea class="entry" id="groupCommands" spellcheck="false" placeholder="每行一条命令，例如&#10;pwd&#10;ls -lah"></textarea></label>
     <p class="dim">在独立的 sh 中按顺序执行，进入目录失败时停止。执行后终端目录保持不变。<br>命令组按连接保存在本机，请勿写入密码或密钥。</p>`,
    '保存',
    () => {
      const value = {
        name: $('groupName').value.trim(),
        dir: $('groupDir').value,
        commands: $('groupCommands').value,
      };
      const issue = groupError(value);
      if (issue) return error(issue);
      const updated = groups.slice();
      if (index < 0) updated.unshift(value);
      else updated[index] = value;
      saveCommandGroups(s, updated, $('groupCommands').form);
    },
    null,
    'groupEditor',
  );
  $('groupName').value = item.name;
  $('groupDir').value = item.dir;
  $('useFilePath').disabled = !s.path || commandControls.test(s.path);
  $('useFilePath').title = s.path || '文件面板尚未打开目录';
  $('useFilePath').onclick = () => {
    if (!s.path || commandControls.test(s.path)) return;
    $('groupDir').value = s.path;
    $('groupDir').focus();
  };
  const script = $('groupCommands');
  script.value = item.commands;
  script.oninput = () => {
    const size = commandBytes(script.value);
    $('groupSize').textContent = script.value.split('\n').length + ' 行 · ' + size + ' / 8192 字节';
    $('groupSize').classList.toggle('overLimit', size > 8192);
  };
  script.oninput();
}

function groupShellLine({ dir, commands }) {
  const quote = (text) => "'" + text.replaceAll("'", "'\\''") + "'";
  const script = (dir ? 'cd ' + quote(dir) + ' || exit 1; ' : '') + commands;
  if (!/[\n\t!]/.test(script)) return 'sh -c ' + quote(script);
  // Send a single PTY line. POSIX printf %b decodes inside sh, and the
  // sentinel preserves trailing newlines across command substitution.
  const escapes = { '\\': '\\0134', '\n': '\\n', '\t': '\\t', '!': '\\0041', "'": '\\0047' };
  const payload = script.replace(/[\\\n\t!']/g, (c) => escapes[c]);
  return 'sh -c \'code=$(printf "%b." "$1"); exec sh -c "${code%.}"\' sh ' + quote(payload);
}

function runDeskCommand(s, item) {
  if (active !== s || s.phase !== 'ready') return toast('请先连接服务器');
  if (s.term.buffer.active.type === 'alternate')
    return toast('请先退出全屏程序，确认终端处于命令提示符');
  if (typeof item === 'string') {
    if (commandControls.test(item)) return toast('历史命令含控制字符，请检查后手动输入');
    send(s, { op: 'input', data: item + '\r' });
  } else {
    const issue = groupError(item);
    if (issue) return toast(issue);
    send(s, { op: 'input', data: groupShellLine(item) + '\r' });
  }
  s.term.focus();
}

function renderCommands(s, reset = false) {
  const desk = $('commandDesk');
  if (!desk.firstElementChild) {
    desk.innerHTML = `<div class="tools">
      <div class="commandTabs"><button id="cmdHistoryTab">${icon('History')}历史命令</button>
        <button id="cmdGroupsTab">${icon('Layers')}保存的命令组</button></div>
      <label class="filter">${icon('Search')}<input id="cmdFilter" type="search" autocomplete="off"></label>
      <span class="dim" id="cmdHint">请在终端空闲时执行</span>
      <button class="push" id="cmdClear">${icon('Trash2')}清空</button>
      <button id="cmdNewGroup" class="primary">${icon('Plus')}新建命令组</button>
    </div><div id="commandRows"></div>`;
    const changeTab = (groups) => {
      active.groupTab = groups;
      active.commandFilter = '';
      renderCommands(active, true);
    };
    $('cmdHistoryTab').onclick = () => changeTab(false);
    $('cmdGroupsTab').onclick = () => changeTab(true);
    $('cmdFilter').oninput = (e) => {
      active.commandFilter = e.target.value;
      renderCommands(active, true);
    };
    $('cmdClear').onclick = clearCommands;
    $('cmdNewGroup').onclick = () => editGroup(active);
    $('commandRows').onclick = deskAction;
  }
  const grouped = !!s.groupTab;
  $('cmdHistoryTab').setAttribute('aria-pressed', !grouped);
  $('cmdGroupsTab').setAttribute('aria-pressed', grouped);
  $('cmdFilter').placeholder = grouped ? '名称、目录或命令' : '搜索历史命令';
  $('cmdFilter').value = s.commandFilter || '';
  $('cmdClear').hidden = grouped;
  $('cmdClear').disabled = !s.commands.length;
  const q = $('cmdFilter').value.trim().toLowerCase();
  const items = grouped ? groupsFor(s) : s.commands;
  const rows = $('commandRows');
  const run = `<button data-action="run" title="在空闲的终端执行" ${s.phase !== 'ready' ? 'disabled' : ''}>${icon('Play')}执行</button>`;
  rows.innerHTML =
    items
      .map((item, i) => {
        if (!grouped) {
          if (!item.toLowerCase().includes(q)) return '';
          return `<div class="cmdRow" data-index="${i}">
        <button class="cmdBody" data-action="fill" title="${esc(item)}">${icon('Terminal')}<code>${esc(item)}</code></button>
        <button data-action="fill">填入</button>
        <button data-action="save" title="保存为命令组">${icon('Save')}保存为组</button>${run}</div>`;
        }
        const { name, dir, commands } = item;
        if (![name, dir, commands].some((x) => x.toLowerCase().includes(q))) return '';
        return `<div class="cmdRow cmdGroupRow" data-index="${i}">
      <button class="cmdBody" data-action="edit" title="${esc([name, dir || '终端当前目录', commands].join('\n'))}">
        ${icon('Layers')}<span class="cmdLabel"><b>${esc(name)}</b>
        <small>${icon('Folder')}${esc(dir || '终端当前目录')}</small></span>
        <code>${esc(commands.trim().replaceAll('\n', ' ↵ '))}</code><small>${commands.split('\n').length} 行</small>
      </button>
      <button data-action="edit">${icon('Pencil')}编辑</button>
      <button data-action="delete" title="删除命令组">${icon('Trash2')}</button>${run}</div>`;
      })
      .join('') ||
    empty(
      q
        ? '没有匹配的命令'
        : grouped
          ? '点击「新建命令组」，保存常用命令和执行目录'
          : '在终端下方的命令栏执行命令后，历史会显示在这里',
    );
  if (reset) rows.scrollTop = 0;
}

function deskAction(e) {
  const button = e.target.closest('[data-action]');
  if (!button) return;
  const s = active;
  const index = Number(button.closest('.cmdRow').dataset.index);
  const items = s.groupTab ? groupsFor(s) : s.commands;
  const item = items[index];
  switch (button.dataset.action) {
    case 'run':
      return runDeskCommand(s, item);
    case 'fill':
      return insertCommand(item);
    case 'save':
      return editGroup(s, -1, item);
    case 'edit':
      return editGroup(s, index);
    case 'delete':
      confirmBox('删除命令组', '从本机删除命令组「' + item.name + '」？', '删除', () =>
        saveCommandGroups(
          s,
          items.filter((_, i) => i !== index),
        ),
      );
  }
}
