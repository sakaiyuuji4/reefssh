'use strict';
const byName = new Intl.Collator('zh-CN', { numeric: true, sensitivity: 'base' });
const fcols = [
  ['name', '文件名', 'minmax(178px,2fr)'],
  ['size', '大小', '96px'],
  ['kind', '类型', 'minmax(92px,1fr)'],
  ['mtime', '修改时间', '153px'],
  ['mode', '权限', '114px'],
  ['owner', '用户 / 组', '115px'],
];
const compare =
  ({ key, dir }) =>
  (a, b) =>
    dir * (typeof a[key] === 'number' ? a[key] - b[key] : byName.compare(a[key], b[key]));
function sortButton([key, title], sort) {
  const on = key === sort.key;
  return `<button class="${on ? 'sorted' : ''}" data-sort="${key}">${title}${on ? icon(sort.dir > 0 ? 'ArrowUp' : 'ArrowDown') : ''}</button>`;
}
function changeSort(sort, key) {
  sort.dir =
    sort.key === key
      ? -sort.dir
      : ['name', 'kind', 'owner', 'command', 'user', 'mode', 'state'].includes(key)
        ? 1
        : -1;
  sort.key = key;
}
function grid(el, cols, sort, items, min, values, { reset = false, kind }) {
  const top = reset ? 0 : el.scrollTop,
    left = reset ? 0 : el.scrollLeft;
  el.style.setProperty('--cols', cols.map((c) => c[2]).join(' '));
  el.style.setProperty('--min', min + 'px');
  const head = '<div class="grid head">' + cols.map((col) => sortButton(col, sort)).join('') + '</div>';
  const rowHeight = parseInt(getComputedStyle(el).getPropertyValue('--row'));
  const rows = document.createElement('div');
  rows.style.height = items.length * rowHeight + 'px';
  rows.style.minWidth = 'var(--min)';
  let previous = -1;
  const render = () => {
    const index = Math.max(0, Math.floor((el.scrollTop - 28) / rowHeight) - 8);
    if (index === previous) return;
    previous = index;
    const count = Math.ceil(el.clientHeight / rowHeight) + 20;
    rows.style.paddingTop = index * rowHeight + 'px';
    const html = items
      .slice(index, index + count)
      .map((r, j) => {
        const chosen = kind === 'file' && r.name === active.selected;
        const cells = values(r)
          .map((text, k) => {
            let prefix = '',
              style = '';
            if (kind === 'file' && k === 0) prefix = fileIcon(r);
            if (kind === 'file' && k === 4) style = 'mono';
            if (kind === 'net' && k === 1) style = 'down';
            if (kind === 'net' && k === 2) style = 'up';
            return `<span class="${style}" title="${esc(text)}">${prefix}<span>${esc(text)}</span></span>`;
          })
          .join('');
        return `<div class="grid ${chosen ? 'chosen' : ''}" data-index="${j + index}">${cells}</div>`;
      })
      .join('');
    rows.innerHTML = html;
  };
  el.onscroll = null;
  el.innerHTML = head;
  if (items.length) {
    el.append(rows);
    el.scrollTop = top;
    el.scrollLeft = left;
    render();
    el.onscroll = render;
  } else
    el.insertAdjacentHTML(
      'beforeend',
      empty(
        kind === 'file'
          ? active.fileError ||
              (!active.path ? '等待文件服务' : $('fileQuery').value ? '没有匹配的文件' : '此文件夹为空')
          : '暂无数据',
      ),
    );
}
const parentPath = (p) => p.slice(0, p.lastIndexOf('/')) || '/';
const joinPath = (p, n) => (p === '/' ? '' : p) + '/' + n;
const folderIcon = (open = false) =>
  `<svg class="folderIcon" viewBox="0 0 22 18" aria-hidden="true"><path fill="#e7a433" d="M1 3Q1 1 3 1H8L10 3H19Q21 3 21 5V15Q21 17 19 17H3Q1 17 1 15Z"/><path fill="#ffdf84" d="M2 5h18v9H2z"/><path fill="#fac253" d="M${open ? '4 7L22 7L20' : '1 6L21 6L21'} 15Q20 17 19 17H2Q1 17 1 15Z"/><path stroke="#ffd16c" d="M3 7H20"/></svg>`;
function fileIcon(r) {
  if (r.dir) return folderIcon();
  const color = r.link
    ? '#168abb'
    : /json|conf|yml/i.test(r.name)
      ? '#a58147'
      : /sh|py|html/i.test(r.name)
        ? '#169574'
        : '#5785b4';
  return `<span style="color:${color}">${icon(r.link ? 'FileSymlink' : r.kind === '文本文件' ? 'FileText' : /配置|脚本/.test(r.kind) ? 'FileCode' : 'File')}</span>`;
}
function kind(f) {
  if (f.dir) return '文件夹';
  if (f.link) return '符号链接';
  const ext = f.name.split('.').pop().toLowerCase();
  if (['zip', 'rar', 'gz', 'tar', 'xz'].includes(ext)) return '压缩文件';
  if (['txt', 'md', 'log'].includes(ext)) return '文本文件';
  if (['json', 'xml', 'yml', 'yaml', 'toml', 'ini', 'conf'].includes(ext)) return '配置文件';
  if (['sh', 'js', 'py'].includes(ext)) return '脚本文件';
  return ext.length < 8 && f.name.includes('.') ? ext.toUpperCase() + ' 文件' : '文件';
}
function stamp(sec) {
  if (!sec) return '—';
  const d = new Date(sec * 1000);
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}/${pad(d.getMonth() + 1)}/${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
function gotFiles(s, m) {
  const changed = m.path !== s.path;
  s.fileError = '';
  s.path = m.path;
  s.entries = m.entries.map((f) => ({
    ...f,
    kind: kind(f),
    owner: `${f.uid ?? '—'} / ${f.gid ?? '—'}`,
  }));
  if (changed) {
    s.selected = null;
    s.filter = '';
    if (s.pendingPos != null && s.trail[s.pendingPos] === m.path) s.pos = s.pendingPos;
    else {
      s.trail = s.trail
        .slice(0, s.pos + 1)
        .concat(m.path)
        .slice(-100);
      s.pos = s.trail.length - 1;
    }
  }
  s.pendingPos = null;
  s.tree.set(
    m.path,
    s.entries.filter((e) => e.dir).map((e) => e.name),
  );
  let cur = m.path;
  while (true) {
    s.expanded.add(cur);
    if (cur === '/') break;
    cur = parentPath(cur);
    if (!s.tree.has(cur) && s.tree.size < 100) {
      s.tree.set(cur, []);
      send(s, { op: 'tree', path: cur });
    }
  }
  if (s === active) renderFiles(s, changed);
}
function renderTree(s) {
  const box = $('tree');
  const html = [];
  s.nodes = [];
  function item(path, name, level) {
    const open = s.expanded.has(path),
      idx = s.nodes.push(path) - 1;
    html.push(
      `<button data-node="${idx}" title="${esc(path)}" class="${path === s.path ? 'active' : ''}" style="padding-left:${7 + level * 14}px">${icon(open ? 'ChevronDown' : 'ChevronRight')}${path === '/' ? icon('HardDrive') : folderIcon(open)}<label>${esc(name)}</label></button>`,
    );
    if (!open || level > 36 || html.length > 1600) return;
    const names = new Set(s.tree.get(path) || []);
    const base = path === '/' ? '/' : path + '/';
    if (s.path.startsWith(base) && s.path !== path) names.add(s.path.slice(base.length).split('/')[0]);
    for (const n of [...names].sort(byName.compare)) {
      if (html.length > 1600) break;
      item(joinPath(path, n), n, level + 1);
    }
  }
  item('/', '根目录', 0);
  box.innerHTML = html.join('');
  const btn = box.querySelector('.active');
  if (
    btn &&
    (btn.offsetTop - box.offsetTop < box.scrollTop ||
      btn.offsetTop - box.offsetTop + btn.clientHeight > box.scrollTop + box.clientHeight)
  )
    box.scrollTop = btn.offsetTop - box.offsetTop - 54;
}
function renderFiles(s, reset = false) {
  $('fileQuery').value = s.filter;
  $('back').disabled = s.pos <= 0;
  $('forward').disabled = s.pos >= s.trail.length - 1;
  $('up').disabled = !s.path || s.path === '/';
  $('upload').disabled = $('mkdir').disabled = !s.path || s.phase !== 'ready';
  if (!document.activeElement.isSameNode($('path'))) {
    $('path').value = s.path;
    $('path').hidden = true;
    $('crumbs').hidden = false;
  }
  const pieces = s.path.split('/').filter(Boolean);
  s.paths = ['/'];
  $('crumbs').innerHTML =
    '<button data-crumb="0" title="根目录">' +
    icon('HardDrive') +
    ' &nbsp;/</button>' +
    pieces
      .map((n) => {
        s.paths.push(joinPath(s.paths.at(-1), n));
        return (
          icon('ChevronRight') +
          `<button data-crumb="${s.paths.length - 1}" title="${esc(n)}">${esc(n)}</button>`
        );
      })
      .join('');
  $('crumbs').scrollLeft = $('crumbs').scrollWidth;
  renderTree(s);
  renderList(s, reset);
}
function renderList(s, reset = false, layoutOnly = false) {
  if (!layoutOnly || !s.visible) {
    const order = compare(s.fileSort),
      filter = s.filter.toLowerCase();
    s.visible = s.entries
      .filter((f) => !filter || f.name.toLowerCase().includes(filter))
      .sort((a, b) => Number(b.dir) - Number(a.dir) || order(a, b));
  }
  if (!s.visible.some((e) => e.name === s.selected)) s.selected = null;
  grid(
    $('listing'),
    fcols,
    s.fileSort,
    s.visible,
    748,
    (f) => [f.name, f.dir ? '' : bytes(f.size), f.kind, stamp(f.mtime), f.mode || '—', f.owner],
    { kind: 'file', reset },
  );
  selectFile(s, s.selected);
}
function selectFile(s, name) {
  const item = s.visible.find((x) => x.name === name);
  s.selected = item?.name ?? null;
  $('download').disabled = !item || item.dir || s.phase !== 'ready';
  $('listing')
    .querySelectorAll('[data-index]')
    .forEach((div) => div.classList.toggle('chosen', s.visible[div.dataset.index] === item));
  updateStatus(s);
}
function navigate(path, position = null) {
  if (active.phase !== 'ready') return toast('请先连接到服务器');
  active.pendingPos = position;
  send(active, { op: 'list', path });
}
function fileAction(op) {
  const s = active;
  if (!s.selected) return;
  const path = joinPath(s.path, s.selected);
  if (op === 'copy') return copy(path);
  if (op === 'open' && s.entries.find((e) => e.name === s.selected)?.dir) return navigate(path);
  if (s.phase === 'ready') send(s, { op, path });
}
function initExplorer() {
  $('back').onclick = () => navigate(active.trail[active.pos - 1], active.pos - 1);
  $('forward').onclick = () => navigate(active.trail[active.pos + 1], active.pos + 1);
  $('up').onclick = () => navigate(parentPath(active.path));
  $('home').onclick = () => navigate('.');
  $('refresh').onclick = () => navigate(active.path || '.');
  $('download').onclick = () => fileAction('download');
  $('upload').onclick = () => send(active, { op: 'upload', path: active.path });
  $('fileQuery').oninput = (e) => {
    active.filter = e.target.value;
    renderList(active, true);
  };
  $('pathHistory').onclick = (e) => {
    const paths = [...new Set(active.trail.slice().reverse())];
    menu(
      e.currentTarget,
      paths.map((p) => [p, 'Folder', () => navigate(p)]),
    );
  };
  $('mkdir').onclick = () => {
    dialog(
      '新建文件夹',
      'FolderPlus',
      '<label>文件夹名称<input class="entry" id="folderName" required autofocus autocomplete="off"></label>',
      '创建',
      () => {
        const name = $('folderName').value;
        if (!name.trim() || name === '.' || name === '..' || /[\/\x00-\x1f]/.test(name))
          return error('请输入有效的文件夹名称');
        closeDialog();
        send(active, { op: 'mkdir', path: joinPath(active.path, name) });
      },
    );
  };
  $('tree').onclick = (e) => {
    const btn = e.target.closest('[data-node]');
    if (!btn) return;
    const p = active.nodes[btn.dataset.node];
    if (e.target.closest('svg.ico:first-child')) {
      if (active.expanded.has(p)) active.expanded.delete(p);
      else {
        active.expanded.add(p);
        if (!active.tree.has(p)) send(active, { op: 'tree', path: p });
      }
      renderTree(active);
    } else navigate(p);
  };
  $('crumbs').onclick = (e) => {
    const b = e.target.closest('[data-crumb]');
    if (b) return navigate(active.paths[b.dataset.crumb]);
    editPath();
  };
  $('path').onblur = () => {
    $('path').hidden = true;
    $('crumbs').hidden = false;
  };
  $('path').onkeydown = (e) => {
    if (e.key === 'Enter') {
      navigate(e.target.value || '.');
      e.target.blur();
    }
    if (e.key === 'Escape') e.target.blur();
  };
  const list = $('listing');
  const entry = (e) => active.visible[e.target.closest('[data-index]')?.dataset.index];
  list.onclick = (e) => {
    const sort = e.target.closest('[data-sort]');
    if (sort) {
      changeSort(active.fileSort, sort.dataset.sort);
      renderList(active, true);
      return;
    }
    selectFile(active, entry(e)?.name);
  };
  list.ondblclick = (e) => {
    const item = entry(e);
    if (item) {
      selectFile(active, item.name);
      fileAction('open');
    }
  };
  list.oncontextmenu = (e) => {
    e.preventDefault();
    const item = entry(e);
    if (!item) return;
    selectFile(active, item.name);
    const actions = [
      [
        item.dir ? '打开文件夹' : '打开编辑器',
        item.dir ? 'FolderOpen' : 'Pencil',
        () => fileAction('open'),
      ],
      ['复制路径', 'Copy', () => fileAction('copy')],
    ];
    if (!item.dir) actions.push(['下载到本机', 'Download', () => fileAction('download')]);
    menu({ x: e.clientX, y: e.clientY }, actions);
  };
  list.onkeydown = (e) => {
    if (e.key === 'Enter') fileAction('open');
    if (e.key === 'Backspace' && active.path !== '/') $('up').click();
    if (['ArrowUp', 'ArrowDown'].includes(e.key) && active.visible.length) {
      e.preventDefault();
      const idx = Math.max(
        0,
        Math.min(
          active.visible.length - 1,
          active.visible.findIndex((x) => x.name === active.selected) + (e.key === 'ArrowUp' ? -1 : 1),
        ),
      );
      selectFile(active, active.visible[idx].name);
      const row = parseInt(getComputedStyle(list).getPropertyValue('--row')),
        y = idx * row;
      if (y < list.scrollTop) list.scrollTop = y;
      if (y + row + 28 > list.clientHeight + list.scrollTop)
        list.scrollTop = y + row + 28 - list.clientHeight;
    }
  };
}
function editPath() {
  $('crumbs').hidden = true;
  $('path').hidden = false;
  $('path').value = active.path;
  $('path').select();
  $('path').focus();
}
