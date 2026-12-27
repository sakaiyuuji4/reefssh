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
function grid(el, cols, sort, items, min, values, { reset = false, kind, session }) {
  const top = reset ? 0 : session?.fileViewport?.top ?? el.scrollTop,
    left = reset ? 0 : session?.fileViewport?.left ?? el.scrollLeft;
  el.style.setProperty('--cols', cols.map((c) => c[2]).join(' '));
  el.style.setProperty('--min', min + 'px');
  const head = '<div class="grid head">' + cols.map((col) => sortButton(col, sort)).join('') + '</div>';
  const rowHeight = parseInt(getComputedStyle(el).getPropertyValue('--row'));
  const rows = document.createElement('div');
  rows.style.height = items.length * rowHeight + 'px';
  rows.style.minWidth = 'var(--min)';
  let previous = -1;
  const render = () => {
    const first = Math.max(0, Math.floor((el.scrollTop - 28) / rowHeight));
    // Keep the existing overscan rows while the viewport still fits inside them.
    if (previous >= 0 && first >= previous && first <= previous + 15) return;
    const index = Math.max(0, first - 8);
    previous = index;
    const count = Math.ceil(el.clientHeight / rowHeight) + 20;
    rows.style.paddingTop = index * rowHeight + 'px';
    const html = items
      .slice(index, index + count)
      .map((r, j) => {
        const chosen = session?.fileSelection.has(r.name);
        const current = chosen && r.name === session.selected;
        const cells = values(r)
          .map((text, k) => {
            let prefix = '',
              style = '';
            if (kind === 'file' && k === 0) prefix = fileIcon(r);
            if (kind === 'file' && k === 4) style = 'mono';
            if (kind === 'net' && k === 1) style = 'down';
            if (kind === 'net' && k === 2) style = 'up';
            const filename = kind === 'file' && k === 0 ? ' class="fileName"' : '';
            return `<span class="${style}" title="${esc(text)}">${prefix}<span${filename}>${esc(text)}</span></span>`;
          })
          .join('');
        return `<div class="grid${chosen ? ' chosen' : ''}${current ? ' current' : ''}" data-index="${j + index}">${cells}</div>`;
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
// Bound both many small folders and a handful of large ones. Map iteration
// order tracks visits and explicit expansions, not background repaints.
const treeRowLimit = 1600;
const treeDepthLimit = 36;
function touchTree(s, path) {
  if (!s.tree.has(path)) return false;
  const names = s.tree.get(path);
  s.tree.delete(path);
  s.tree.set(path, names);
  return true;
}
function forgetTree(s, path) {
  s.treePartial?.delete(path);
  if (!s.tree.has(path)) return;
  s.treeNames -= s.tree.get(path).length;
  s.treeUnits -= s.treeCosts.get(path) || 0;
  s.treeCosts.delete(path);
  s.tree.delete(path);
}
function cacheTree(s, path, names, complete = true) {
  s.treeCosts ??= new Map();
  s.treeNames ??= 0;
  s.treeUnits ??= 0;
  // A late parent response may arrive after its placeholder was evicted.
  // Keep the current route open, but respect explicitly collapsed entries.
  if (!s.tree.has(path) && s.path?.startsWith(path === '/' ? '/' : path + '/')) {
    s.expanded.add(path);
  }
  forgetTree(s, path);
  let units = path.length;
  const kept = [];
  for (const name of names) {
    if (kept.length >= treeRowLimit || units + name.length > 128 * 1024) break;
    kept.push(name);
    units += name.length;
  }
  s.tree.set(path, kept);
  // Pending parent lookups and first pages are not confirmed empty folders.
  if (!complete || kept.length < names.length) (s.treePartial ??= new Set()).add(path);
  s.treeNames += kept.length;
  s.treeUnits += units;
  s.treeCosts.set(path, units);
  while (s.tree.size > 96 || s.treeNames > 4096 || s.treeUnits > 512 * 1024) {
    const oldest = s.tree.keys().next().value;
    forgetTree(s, oldest);
    s.expanded.delete(oldest);
  }
}
const filesVisible = (s) =>
  active === s && s.pane === 'files' && !options.lowLoad && !$('desktop').classList.contains('noBottom');

function releaseFileView() {
  if (!active || !filesVisible(active)) return;
  const list = $('listing'), tree = $('tree');
  // The shared grid's scroll handler holds the session and its entire file list.
  active.fileViewport = {
    top: list.scrollTop, left: list.scrollLeft,
    treeTop: tree.scrollTop, treeLeft: tree.scrollLeft,
  };
  list.onscroll = null;
  list.replaceChildren();
  tree.replaceChildren();
  $('crumbs').replaceChildren();
}

function gotFiles(s, m) {
  // The SFTP worker serializes folder requests. Accumulate bounded slices,
  // paint the first page promptly, and sort the complete list only once.
  if (m.first !== false) s.fileBatch = { path: m.path, entries: [] };
  if (s.fileBatch?.path !== m.path) return;
  for (const f of m.entries) {
    f.kind = kind(f);
    f.owner = `${f.uid ?? '—'} / ${f.gid ?? '—'}`;
    s.fileBatch.entries.push(f);
  }
  const changed = m.path !== s.path;
  const done = m.type !== 'fileBatch';
  if (!done && (!m.first || !changed)) {
    if (filesVisible(s)) updateStatus(s);
    return;
  }
  s.fileError = '';
  s.path = m.path;
  s.entries = done ? s.fileBatch.entries : m.entries;
  s.sortedFiles = s.visible = null;
  s.partialFiles = !!m.partial;
  if (done) s.fileBatch = null;
  if (changed) {
    s.fileViewport = null;
    // Direct path navigation can skip more than the parent prefetch depth.
    for (const ancestor of s.tree.keys()) {
      if (ancestor === '/' || m.path.startsWith(ancestor + '/')) s.expanded.add(ancestor);
    }
    s.selected = null;
    s.fileSelection = new Set();
    s.fileAnchor = null;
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
  cacheTree(s, m.path, s.entries.filter((e) => e.dir).map((e) => e.name), done && !m.partial);
  let cur = m.path;
  for (let depth = 0; depth < treeDepthLimit; depth++) {
    s.expanded.add(cur);
    if (cur === '/') break;
    cur = parentPath(cur);
    if (!touchTree(s, cur) && depth < 8 && !options.lowLoad) {
      cacheTree(s, cur, [], false);
      send(s, { op: 'tree', path: cur });
    } else if (!s.tree.has(cur)) break;
  }
  if (filesVisible(s)) {
    renderFiles(s, changed);
    if (s.partialFiles) toast('目录过大或包含无效名称，仅显示部分项目');
  }
}
function renderTree(s) {
  const box = $('tree');
  const html = [];
  const parts = s.path.split('/').filter(Boolean);
  // Reserve one slot per component of the active route before visiting any
  // expanded siblings. The remaining rows stay in their usual sort order.
  let otherRows = treeRowLimit - 1 - Math.min(parts.length, treeDepthLimit + 1);
  s.nodes = [];
  function item(path, name, level) {
    const idx = s.nodes.push(path) - 1;
    const cached = s.tree.get(path);
    const expandable = !!cached?.length;
    const partial = s.treePartial?.has(path);
    const unloaded = !cached || (!expandable && partial);
    const base = path === '/' ? '/' : path + '/';
    const ancestor = s.path.startsWith(base) && s.path !== path;
    // Keep the route to the active path visible even when an ancestor was
    // evicted, denied by SFTP or truncated. It isn't proof of a loaded tree.
    const open = expandable ? s.expanded.has(path) : ancestor;
    const classes = [path === s.path && 'active', unloaded && 'unloaded'].filter(Boolean).join(' ');
    const arrow = expandable
      ? icon(open ? 'ChevronDown' : 'ChevronRight')
      : '<span class="treeSpacer" aria-hidden="true"></span>';
    const hint = partial && expandable ? ' title="仅列出部分子目录，点击名称查看文件列表"' : '';
    html.push(
      `<button data-node="${idx}" title="${esc(path)}" class="${classes}"${expandable ? ` aria-expanded="${open}"` : ''} style="padding-left:${7 + level * 14}px">${arrow}${path === '/' ? icon('HardDrive') : folderIcon(open)}<label${hint}>${esc(name)}</label></button>`,
    );
    if (!open || (!ancestor && !otherRows)) return;
    if (level >= treeDepthLimit) {
      // Compress the rest of a deep route into one exact, actionable path.
      if (ancestor) item(s.path, (parts.length > level + 1 ? '…/' : '') + parts.at(-1), level + 1);
      return;
    }
    const names = new Set(cached);
    const next = ancestor ? parts[level] : null;
    if (next) names.add(next);
    for (const n of [...names].sort(byName.compare)) {
      if (n !== next) {
        if (!otherRows) continue;
        otherRows--;
      }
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
  for (const id of ['upload', 'uploadMore', 'mkdir'])
    $(id).disabled = !s.path || s.phase !== 'ready';
  updateDownloadTitle();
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
  if (s.fileViewport) {
    $('tree').scrollTop = s.fileViewport.treeTop;
    $('tree').scrollLeft = s.fileViewport.treeLeft;
  }
  renderList(s, reset);
  s.fileViewport = null;
}
function renderList(s, reset = false) {
  s.fileSelection ??= new Set();
  const { key, dir } = s.fileSort;
  const filter = s.filter.toLowerCase();
  const sortChanged = !s.sortedFiles || s.sortedFiles.key !== key || s.sortedFiles.dir !== dir;
  if (sortChanged) {
    const order = compare(s.fileSort);
    const items = s.entries.slice().sort((a, b) => Number(b.dir) - Number(a.dir) || order(a, b));
    s.sortedFiles = { key, dir, items };
  }
  if (sortChanged || s.visibleFilter !== filter) {
    const items = s.sortedFiles.items;
    s.visible = filter ? items.filter((f) => f.name.toLowerCase().includes(filter)) : items;
    s.visibleFilter = filter;
    if (s.fileSelection.size) {
      const names = new Set(s.visible.map((f) => f.name));
      for (const name of s.fileSelection) if (!names.has(name)) s.fileSelection.delete(name);
      if (!s.fileSelection.has(s.selected))
        s.selected = s.fileSelection.values().next().value ?? null;
      if (!names.has(s.fileAnchor)) s.fileAnchor = s.selected;
    }
  }
  grid(
    $('listing'),
    fcols,
    s.fileSort,
    s.visible,
    748,
    (f) => [f.name, f.dir ? '' : bytes(f.size), f.kind, stamp(f.mtime), f.mode || '—', f.owner],
    { kind: 'file', reset, session: s },
  );
  updateFileSelection(s);
}
function updateFileSelection(s) {
  const count = s.fileSelection.size;
  $('download').disabled = !count || s.phase !== 'ready';
  $('download').title = count
    ? `下载选中的 ${count} 项`
    : '选择文件或文件夹后下载，按 Ctrl / ⌘ 或 Shift 多选';
  $('listing').querySelectorAll('[data-index]').forEach((div) => {
    const name = s.visible[div.dataset.index].name;
    div.classList.toggle('chosen', s.fileSelection.has(name));
    div.classList.toggle('current', name === s.selected);
  });
  updateStatus(s);
}
function selectFile(s, name, { ctrlKey, metaKey, shiftKey } = {}) {
  const selected = s.fileSelection;
  const additive = ctrlKey || metaKey;
  if (!name || !additive) selected.clear();
  if (name && shiftKey) {
    s.fileAnchor ??= s.visible[0].name;
    const anchor = s.visible.findIndex((f) => f.name === s.fileAnchor);
    const index = s.visible.findIndex((f) => f.name === name);
    for (let i = Math.min(anchor, index); i <= Math.max(anchor, index); i++)
      selected.add(s.visible[i].name);
  } else if (name) {
    if (selected.has(name)) selected.delete(name);
    else selected.add(name);
  }
  s.selected = selected.has(name) ? name : selected.values().next().value ?? null;
  if (!shiftKey || !name) s.fileAnchor = s.selected;
  updateFileSelection(s);
}
function navigate(path, position = null) {
  if (active.phase !== 'ready') return toast('请先连接到服务器');
  active.pendingPos = position;
  send(active, { op: 'list', path });
}
function selectedPaths(s, names) {
  // Bound the IPC message before expanding deep directory prefixes thousands
  // of times. Include JSON escaping and leave room for the command envelope.
  const encoder = new TextEncoder();
  const cost = (value) => encoder.encode(JSON.stringify(value)).length;
  const prefix = cost(s.path === '/' ? '/' : s.path + '/');
  let left = 12 * 1024 * 1024;
  const paths = [];
  for (const name of names) {
    left -= prefix + cost(name);
    if (left < 0) {
      toast('所选路径过长，请分批操作');
      return null;
    }
    paths.push(joinPath(s.path, name));
  }
  return paths;
}
function fileAction(op) {
  const s = active;
  if (!s.selected) return;
  if (op === 'copy' || op === 'download') {
    const paths = selectedPaths(s, s.visible.filter((f) => s.fileSelection.has(f.name)).map((f) => f.name));
    if (!paths) return;
    if (op === 'copy') return copy(paths.join('\n'));
    if (paths.length && s.phase === 'ready') send(s, { op, path: paths[0], paths });
    return;
  }
  const path = joinPath(s.path, s.selected);
  if (op === 'open' && s.entries.find((e) => e.name === s.selected)?.dir) return navigate(path);
  if (s.phase === 'ready') send(s, { op, path });
}
function updateDownloadTitle() {
  $('openDownloads').title = downloadPath
    ? `打开本地下载目录\n${downloadPath}`
    : '打开本地下载目录';
}
function uploadFiles(folders, s = active, path = s.path) {
  if (path && s === active && s.path === path && s.phase === 'ready')
    send(s, { op: 'upload', path, folders });
}

function renameFileInline(s, item) {
  if (!item || !filesVisible(s) || s.phase !== 'ready' || modal.open) return;
  if (s.fileSelection.size !== 1 || s.selected !== item.name) return;
  const list = $('listing');
  const index = s.visible.indexOf(item);
  if (index < 0 || list.querySelector('.inlineRename')) return;
  // F2 also works when a selected row was scrolled out of the virtual grid.
  const findLabel = () => list.querySelector(`[data-index="${index}"] .fileName`);
  if (!findLabel()) {
    list.scrollTop = index * parseInt(getComputedStyle(list).getPropertyValue('--row'));
    list.onscroll?.();
  }
  const label = findLabel();
  if (!label || /[\r\n]/.test(item.name)) return fileDialog(s, 'rename', joinPath(s.path, item.name), item);
  const dir = s.path;
  const input = document.createElement('input');
  input.className = 'inlineRename';
  input.setAttribute('aria-label', '重命名');
  input.spellcheck = false;
  input.autocomplete = 'off';
  input.value = item.name;
  label.replaceWith(input);
  const finish = (save, focus) => {
    if (!input.isConnected) return;
    input.onblur = null;
    input.replaceWith(label);
    if (focus) list.focus({ preventScroll: true });
    if (save && input.value !== item.name && filesVisible(s) && s.path === dir &&
        s.phase === 'ready' && s.visible[index] === item) {
      submitRename(s, joinPath(dir, item.name), input.value);
    }
  };
  input.onkeydown = (e) => {
    if (e.isComposing || !['Enter', 'Escape'].includes(e.key)) return;
    e.preventDefault();
    e.stopPropagation();
    finish(e.key === 'Enter', true);
  };
  input.onblur = () => finish(true, false);
  input.focus();
  const dot = item.name.lastIndexOf('.');
  input.setSelectionRange(0, !item.dir && dot > 0 ? dot : item.name.length);
}

function fileContextMenu(e, s, item, treePath = '') {
  e.preventDefault();
  const base = s.path;
  const path = treePath || (item ? joinPath(base, item.name) : base);
  if (!path || s.phase !== 'ready') return;
  const selected = !!item && !treePath;
  const count = selected ? s.fileSelection.size : 0;
  const single = item && count <= 1;
  const folder = single && item.dir ? path : base;
  const run = (fn) => () => {
    if (filesVisible(s) && s.path === base && s.phase === 'ready' &&
        (!selected || (s.fileSelection.size === count && s.fileSelection.has(item.name)))) fn();
  };
  const actions = [];
  if (single) {
    actions.push([item.dir ? '打开文件夹' : '打开编辑器', item.dir ? 'FolderOpen' : 'Pencil',
      run(() => treePath ? navigate(path) : fileAction('open'))]);
    if (!item.dir && !item.link) actions.push(['预览', 'Eye', run(() => openPreview(s, path))]);
  }
  actions.push(
    ['刷新', 'RefreshCw', run(() => {
      if (!treePath || treePath === base) return navigate(base);
      s.expanded.add(treePath);
      s.refreshTree = treePath;
      send(s, { op: 'tree', path: treePath });
    })],
    ['复制路径', 'Copy', run(() => selected ? fileAction('copy') : copy(path))],
  );
  if (selected) {
    actions.push([count > 1 ? `下载 ${count} 项到本机` : '下载到本机', 'Download', run(() => fileAction('download'))]);
  }
  if (single && path !== '/') {
    actions.push(
      ['重命名', 'SquarePen', run(() => treePath ? fileDialog(s, 'rename', path, item) : renameFileInline(s, item))],
      ['文件权限', 'ShieldCheck', run(() => fileDialog(s, 'chmod', path, item))],
    );
  }
  actions.push(['新建', 'Plus']);
  menu({ x: e.clientX, y: e.clientY }, actions);
  const box = $('popover');
  const branch = box.lastElementChild;
  branch.setAttribute('aria-haspopup', 'true');
  branch.setAttribute('aria-expanded', 'false');
  branch.insertAdjacentHTML('beforeend', icon('ChevronRight'));
  const sub = document.createElement('div');
  sub.className = 'fileSubmenu';
  sub.hidden = true;
  sub.innerHTML = `<button data-create="mkdir">${icon('FolderPlus')}新建文件夹</button>
    <button data-create="createFile">${icon('FileText')}新建文件</button>`;
  const toggle = (open) => {
    sub.hidden = !open;
    branch.setAttribute('aria-expanded', String(open));
    if (!open) return;
    const rect = box.getBoundingClientRect();
    const x = rect.right + sub.offsetWidth < innerWidth ? rect.right - 2 : rect.left - sub.offsetWidth + 2;
    sub.style.left = Math.max(4, x) + 'px';
    sub.style.top = Math.max(4, Math.min(branch.getBoundingClientRect().top - 4, innerHeight - sub.offsetHeight - 4)) + 'px';
  };
  for (const button of box.children) {
    button.onmouseenter = button.onfocus = () => toggle(button === branch);
  }
  box.append(sub);
  branch.onclick = (event) => {
    event.stopPropagation();
    toggle(true);
    sub.firstElementChild.focus();
  };
  branch.onkeydown = (event) => {
    if (event.key === 'ArrowRight') branch.click();
  };
  sub.onkeydown = (event) => {
    if (event.key === 'ArrowLeft') {
      branch.focus();
      toggle(false);
    }
  };
  sub.onclick = (event) => {
    event.stopPropagation();
    const action = event.target.closest('[data-create]');
    if (!action) return;
    closePopover();
    run(() => fileDialog(s, action.dataset.create, folder))();
  };
}

function initExplorer() {
  $('back').onclick = () => navigate(active.trail[active.pos - 1], active.pos - 1);
  $('forward').onclick = () => navigate(active.trail[active.pos + 1], active.pos + 1);
  $('up').onclick = () => navigate(parentPath(active.path));
  $('home').onclick = () => navigate('.');
  $('refresh').onclick = () => navigate(active.path || '.');
  $('download').onclick = () => fileAction('download');
  $('upload').onclick = () => uploadFiles(false);
  $('uploadMore').onclick = (e) => {
    const s = active;
    const path = s.path;
    menu(e.currentTarget, [
      ['上传文件（可多选）', 'Files', () => uploadFiles(false, s, path)],
      ['上传文件夹', 'Folder', () => uploadFiles(true, s, path)],
    ]);
  };
  $('openDownloads').onpointerenter = updateDownloadTitle;
  $('openDownloads').onclick = () => openDownloads();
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
  $('mkdir').onclick = () => fileDialog(active, 'mkdir', active.path);
  $('tree').oncontextmenu = (e) => {
    if (!active) return;
    const node = e.target.closest('[data-node]');
    const path = node && active.nodes[node.dataset.node];
    const item = path ? { dir: true, name: path.split('/').at(-1) || '/' } : null;
    fileContextMenu(e, active, item, path);
  };
  $('tree').onclick = (e) => {
    const btn = e.target.closest('[data-node]');
    if (!btn || !active || e.detail > 1) return;
    const p = active.nodes[btn.dataset.node];
    if (!p) return;
    if (btn.hasAttribute('aria-expanded') && e.target.closest('svg.ico:first-child')) {
      touchTree(active, p);
      if (active.expanded.has(p)) active.expanded.delete(p);
      else active.expanded.add(p);
      return renderTree(active);
    }
    if (active.fileBatch?.path === p) return;
    if (active.path === p && !active.treePartial?.has(p) && touchTree(active, p)) {
      if (!active.expanded.has(p) && active.tree.get(p).length) {
        active.expanded.add(p);
        renderTree(active);
      }
      return;
    }
    // A single list reply populates the files pane and the tree together.
    navigate(p);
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
  const entry = (e) => active?.visible?.[e.target.closest('[data-index]')?.dataset.index];
  let renameTimer;
  const cancelRename = () => clearTimeout(renameTimer);
  list.closest('.explorer').addEventListener('filedragstart', cancelRename);
  list.addEventListener('pointerdown', cancelRename);
  list.addEventListener('blur', cancelRename);
  list.addEventListener('scroll', cancelRename);
  list.onclick = (e) => {
    cancelRename();
    if (!active || e.target.closest('.inlineRename')) return;
    const sort = e.target.closest('[data-sort]');
    if (sort) {
      changeSort(active.fileSort, sort.dataset.sort);
      renderList(active, true);
      return;
    }
    list.focus({ preventScroll: true });
    const s = active;
    const item = entry(e);
    const plain = !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey;
    const now = performance.now();
    // A slow second click on the name edits it. Never intercept the first
    // click of a double-click on a previously selected row.
    if (plain && item && e.detail === 1 && e.target.closest('.fileName') &&
        s.selected === item.name && s.fileSelection.size === 1 &&
        now - (s.fileClickAt ?? -Infinity) >= 500) {
      renameTimer = setTimeout(() => {
        if (document.activeElement === list && $('popover').hidden) renameFileInline(s, item);
      }, 500);
    }
    s.fileClickAt = now;
    selectFile(s, item?.name, e);
  };
  list.ondblclick = (e) => {
    cancelRename();
    if (e.shiftKey || e.ctrlKey || e.metaKey || e.target.closest('.inlineRename')) return;
    const item = entry(e);
    if (item) {
      selectFile(active, item.name);
      fileAction('open');
    }
  };
  list.oncontextmenu = (e) => {
    cancelRename();
    if (!active || e.target.closest('.inlineRename')) return;
    const item = entry(e);
    list.focus({ preventScroll: true });
    const s = active;
    if (!item || !s.fileSelection.has(item.name)) selectFile(s, item?.name);
    fileContextMenu(e, s, item);
  };
  list.onkeydown = (e) => {
    if (e.isComposing || e.target !== list) return;
    cancelRename();
    closePopover();
    const s = active;
    const key = e.key.toLowerCase();
    if (key === 'f2' && s.fileSelection.size === 1) {
      e.preventDefault();
      return renameFileInline(s, s.visible.find((f) => f.name === s.selected));
    }
    if ((e.ctrlKey || e.metaKey) && (key === 'a' || key === 'c')) {
      e.preventDefault();
      if (key === 'c') return fileAction('copy');
      s.fileSelection = new Set(s.visible.map((f) => f.name));
      s.fileAnchor = s.selected = s.visible[0]?.name ?? null;
      return updateFileSelection(s);
    }
    if (e.key === 'Escape') return selectFile(s, null);
    if (e.key === 'Enter' && s.fileSelection.size === 1) return fileAction('open');
    if (e.key === 'Backspace' && s.path !== '/') {
      e.preventDefault();
      return $('up').click();
    }
    if (['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(e.key) && s.visible.length) {
      e.preventDefault();
      const last = s.visible.length - 1;
      const current = s.visible.findIndex((x) => x.name === s.selected);
      let idx = Math.max(0, Math.min(last, current + (e.key === 'ArrowUp' ? -1 : 1)));
      if (e.key === 'Home') idx = 0;
      if (e.key === 'End') idx = last;
      selectFile(s, s.visible[idx].name, { shiftKey: e.shiftKey });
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
