'use strict';

const inFolder = (path, root) => path === root || path.startsWith(root + '/');
const fileNameOf = (path) => path.slice(path.lastIndexOf('/') + 1);
// Render control characters literally so a name cannot fake the destination line.
const displayPath = (path) => path.replace(/[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069]/g,
  (c) => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'));

function refreshFolders(s, changes, uncertain = []) {
  const folders = new Set(uncertain);
  const mapPath = (path, from, to) => inFolder(path, from) ? to + path.slice(from.length) : path;
  let current = s.path;
  for (const { path, destination } of changes) {
    folders.add(parentPath(path));
    folders.add(parentPath(destination));
    current = mapPath(current, path, destination);
    s.trail = s.trail.map((p) => mapPath(p, path, destination));
    for (const p of s.tree.keys()) {
      if (inFolder(p, path) || inFolder(p, destination)) {
        forgetTree(s, p);
        s.expanded.delete(p);
      }
    }
  }
  if (s.phase !== 'ready') return;
  const reload = current !== s.path || folders.has(s.path);
  if (reload) {
    if (options.lowLoad) s.refreshPath = current;
    else {
      if (current !== s.path) s.pendingPos = s.pos;
      send(s, { op: 'list', path: current });
    }
  }
  for (const dir of folders) {
    if (dir === current || !s.tree.has(dir)) continue;
    if (options.lowLoad) forgetTree(s, dir);
    else send(s, { op: 'tree', path: dir });
  }
}

function moveResult(s, m) {
  const work = s.moving;
  if (!work) return;
  const { paths, changes, target, button } = work;
  const visible = modal.open && $('confirm') === button;
  if (m.type === 'moved') {
    changes.push(m);
    if (changes.length < paths.length && visible && s.phase === 'ready' && !options.lowLoad) {
      button.textContent = `${changes.length + 1} / ${paths.length}`;
      return send(s, { op: 'move', path: paths[changes.length], target });
    }
  }
  s.moving = null;
  const pending = paths[changes.length];
  const uncertain = m.unconfirmed && pending ? [parentPath(pending), target] : [];
  refreshFolders(s, changes, uncertain);
  if (!pending) {
    if (visible) closeDialog();
    return;
  }
  const count = paths.length > 1 ? `已移动 ${changes.length}/${paths.length} 项。` : '';
  const why = m.text ? `「${displayPath(fileNameOf(pending))}」${m.text}` : '已停止后续移动。';
  if (visible) {
    button.hidden = true;
    $('cancel').textContent = '关闭';
    error(count + why);
  } else toast(count + why);
}

function askMove(s, paths, target) {
  if (s !== active || s.phase !== 'ready') return toast('连接已断开');
  if (modal.open || options.lowLoad) return;
  if (s.moving || s.fileChange) return toast('请等待上一次文件操作完成');
  if (paths.some((p) => p === '/')) return toast('不能移动根目录');
  if (paths.some((p) => inFolder(target, p))) return toast('不能移到自身或子目录');
  if (paths.some((p) => parentPath(p) === target)) return toast('已在此目录中');
  const title = paths.length > 1 ? `移动 ${paths.length} 项` : '移动文件或文件夹';
  const to = esc(displayPath(target === '/' ? '/' : target + '/'));
  const names = paths.map((p) => esc(displayPath(fileNameOf(p)))).join('\n');
  const html = paths.length === 1
    ? `<p>是否将「<bdi>${names}</bdi>」移动到 <bdi>${to}</bdi>？</p>`
    : `<p>是否将以下 ${paths.length} 项移动到 <bdi>${to}</bdi>？</p><div class="move-names">${names}</div>`;
  dialog(title, 'FolderOpen', html, '移动', () => {
    const button = $('confirm');
    if (button.disabled) return;
    if (s !== active || s.phase !== 'ready' || options.lowLoad) return error('请重新连接后再操作');
    s.moving = { paths, target, changes: [], button };
    button.disabled = true;
    button.textContent = paths.length > 1 ? `1 / ${paths.length}` : '移动中…';
    $('cancel').textContent = paths.length > 1 ? '停止后续移动' : '关闭';
    send(s, { op: 'move', path: paths[0], target });
  }, null, 'move-dialog');
  $('cancel').focus();
}

function initFileMoves() {
  const panel = document.querySelector('.explorer');
  const tree = $('tree'), listing = $('listing');
  let drag = null, suppress = false;
  function at(s, el) {
    const node = el?.closest('#tree [data-node]');
    if (node) return { row: node, path: s.nodes[node.dataset.node], dir: true };
    const row = el?.closest('#listing [data-index]');
    const item = row && s.visible[row.dataset.index];
    if (item) return { row, path: joinPath(s.path, item.name), dir: item.dir, name: item.name };
    if (el && listing.contains(el) && !el.closest('.head'))
      return { row: listing, path: s.path, dir: true };
  }
  function update() {
    const d = drag;
    d.frame = 0;
    const el = document.elementFromPoint(d.x, d.y);
    const hit = at(d.s, el);
    const next = hit?.dir ? hit.row : null;
    if (next !== d.over) {
      d.over?.classList.remove('move-over');
      next?.classList.add('move-over');
      d.over = next;
    }
    d.tag.style.left = Math.max(0, Math.min(innerWidth - d.tag.offsetWidth - 4, d.x + 14)) + 'px';
    d.tag.style.top = (d.y + 48 < innerHeight ? d.y + 14 : d.y - 35) + 'px';
    const scroll = el?.closest('#listing, #tree');
    if (!scroll) return;
    const box = scroll.getBoundingClientRect();
    const delta = d.y < box.top + (scroll === tree ? 16 : 30) ? -7 : d.y > box.bottom - 16 ? 7 : 0;
    if (delta && (delta < 0 ? scroll.scrollTop > 0 : scroll.scrollTop + scroll.clientHeight < scroll.scrollHeight)) {
      scroll.scrollTop += delta;
      d.frame = requestAnimationFrame(update);
    }
  }
  function stop() {
    if (!drag) return;
    const d = drag;
    drag = null;
    if (d.frame) cancelAnimationFrame(d.frame);
    d.over?.classList.remove('move-over');
    d.tag?.remove();
    if (panel.hasPointerCapture(d.id)) panel.releasePointerCapture(d.id);
    if (d.tag) {
      suppress = true;
      setTimeout(() => { suppress = false; }, 0);
    }
  }
  panel.addEventListener('click', (e) => {
    if (suppress) { e.preventDefault(); e.stopImmediatePropagation(); }
  }, true);
  panel.addEventListener('pointerdown', (e) => {
    if (!active || e.button || !e.isPrimary || e.pointerType === 'touch' ||
        e.target.closest('input, #tree button > svg.ico:first-child') || !filesVisible(active)) return;
    const src = at(active, e.target);
    if (!src?.path || src.row === listing) return;
    drag = { id: e.pointerId, s: active, path: active.path, src, x: e.clientX, y: e.clientY };
  });
  document.addEventListener('pointermove', (e) => {
    const d = drag;
    if (!d || d.id !== e.pointerId) return;
    if (!(e.buttons & 1) || active !== d.s || d.s.path !== d.path || modal.open) return stop();
    if (!d.tag) {
      if (Math.hypot(e.clientX - d.x, e.clientY - d.y) < 5) return;
      panel.setPointerCapture(d.id);
      panel.dispatchEvent(new Event('filedragstart'));
      const s = d.s;
      if (d.src.name && !s.fileSelection.has(d.src.name)) selectFile(s, d.src.name);
      d.paths = d.src.name ? selectedPaths(s, s.fileSelection) : [d.src.path];
      if (!d.paths?.length) return stop();
      d.tag = document.createElement('div');
      d.tag.className = 'move-tag';
      d.tag.textContent = d.paths.length === 1 ? displayPath(fileNameOf(d.src.path)) || '/' : `${d.paths.length} 项`;
      document.body.append(d.tag);
    }
    d.x = e.clientX;
    d.y = e.clientY;
    if (!d.frame) d.frame = requestAnimationFrame(update);
  });
  document.addEventListener('pointerup', (e) => {
    const d = drag;
    if (!d || d.id !== e.pointerId) return;
    stop();
    if (!d.tag || active !== d.s || d.s.path !== d.path || !filesVisible(d.s)) return;
    const dest = at(d.s, document.elementFromPoint(e.clientX, e.clientY));
    if (dest?.dir) askMove(d.s, d.paths, dest.path);
    else if (dest) toast('请拖到文件夹上');
  });
  panel.addEventListener('lostpointercapture', stop);
  document.addEventListener('pointercancel', stop);
  window.addEventListener('blur', stop);
  document.addEventListener('keydown', (e) => {
    if (drag && e.key === 'Escape') {
      e.preventDefault();
      e.stopImmediatePropagation();
      stop();
    }
  }, true);
}
