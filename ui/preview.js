'use strict';

let preview = null;
let previewToken = 0;

function closePreview() {
  if (!preview) return;
  clearTimeout(preview.timer);
  document.removeEventListener('visibilitychange', preview.visibility);
  preview = null;
}

function openPreview(s, path) {
  if (modal.open || s !== active || s.phase !== 'ready' || options.lowLoad) return;
  const modes = [
    ['head', 'previewHead', 'ArrowDown', '正向预览'],
    ['tail', 'previewTail', 'ArrowUp', '反向预览'],
    ['live', 'previewLive', 'Activity', '实时预览'],
  ];
  dialog('文本预览', 'Eye',
    `<div class="preview-toolbar">
       <div class="preview-tabs">${modes.map(([, id, glyph, label]) =>
         `<button type="button" id="${id}">${icon(glyph)}${label}</button>`).join('')}</div>
       <button type="button" class="push" id="previewRefresh" title="重新读取" aria-label="重新读取">${icon('RefreshCw')}</button>
     </div>
     <div id="previewScroll" role="region" tabindex="0" aria-label="文件内容">
       <div id="previewText"></div>
     </div>
     <div class="preview-footer">
       <span id="previewState" class="dim"></span>
       <button type="button" id="previewFollow" hidden>回到最新</button>
       <button type="button" id="previewMore" class="push" hidden></button>
     </div>`, null, null, null, 'preview-dialog');
  const name = document.createElement('span');
  name.className = 'preview-name';
  name.textContent = name.title = displayPath(path);
  $('close').before(name);
  const box = $('previewScroll');
  const text = $('previewText');
  const p = preview = { s, path, box, text };
  function start(mode) {
    clearTimeout(p.timer);
    Object.assign(p, {
      mode, token: ++previewToken, units: 0, lines: 0, partial: false, more: false,
      trimmed: false, paused: false, pending: false, failed: false, following: true,
    });
    text.replaceChildren();
    error('');
    for (const [key, id] of modes) $(id).setAttribute('aria-pressed', mode === key);
    $('previewMore').hidden = $('previewFollow').hidden = true;
    $('previewState').textContent = '读取中…';
    box.scrollTop = 0;
    box.focus({ preventScroll: true });
    requestPreview(p, true);
  }
  for (const [mode, id] of modes) $(id).onclick = () => start(mode);
  $('previewRefresh').onclick = () => start(p.mode);
  $('previewMore').onclick = () => {
    if (p.mode !== 'live') return requestPreview(p);
    p.paused = !p.paused;
    clearTimeout(p.timer);
    previewStatus(p);
    if (!p.paused) requestPreview(p);
  };
  $('previewFollow').onclick = () => {
    box.scrollTop = box.scrollHeight;
    p.following = true;
    previewStatus(p);
  };
  const atEnd = () => box.scrollTop + box.clientHeight >= box.scrollHeight - 1;
  box.onscroll = () => {
    if (p.mode === 'live') {
      p.following = atEnd();
      $('previewFollow').hidden = p.following || p.failed;
    } else if (p.mode === 'tail' ? box.scrollTop <= 1 : atEnd()) requestPreview(p);
  };
  // Short pages may not have a scrollbar yet.
  box.addEventListener('wheel', (e) => {
    if (p.mode === 'live' || !e.deltaY) return;
    if (p.mode === 'tail' ? e.deltaY < 0 && box.scrollTop <= 1 : e.deltaY > 0 && atEnd())
      requestPreview(p);
  }, { passive: true });
  box.onkeydown = (e) => {
    if (p.mode === 'live') return;
    const next = p.mode === 'tail' ? ['PageUp', 'ArrowUp'] : ['PageDown', 'ArrowDown'];
    if (next.includes(e.key) && (p.mode === 'tail' ? box.scrollTop <= 1 : atEnd())) requestPreview(p);
  };
  p.visibility = () => {
    clearTimeout(p.timer);
    if (!document.hidden && p.mode === 'live') requestPreview(p);
  };
  document.addEventListener('visibilitychange', p.visibility);
  start('head');
}

function requestPreview(p, start = false) {
  if (preview !== p || p.pending || p.paused || p.failed) return;
  if (!start && (p.mode === 'live' ? document.hidden : !p.more)) return;
  if (p.s.phase !== 'ready' || active !== p.s || options.lowLoad) {
    receivePreview(p.s, { type: 'closed' });
    return;
  }
  p.pending = true;
  clearTimeout(p.timer);
  send(p.s, { op: 'preview', path: p.path, token: p.token, mode: p.mode, start });
}

function previewStatus(p) {
  const live = p.mode === 'live', tail = p.mode === 'tail';
  const btn = $('previewMore');
  btn.hidden = p.failed || (!live && !p.more);
  btn.textContent = live ? p.paused ? '继续' : '暂停' : tail ? '前 10 行' : '后 10 行';
  $('previewFollow').hidden = p.failed || !live || p.following;
  const info = p.failed ? '已停止' : live ? p.paused ? '已暂停' : '实时' :
    !p.lines ? '空文件' : p.more ? '' : tail ? '已到开头' : '已到末尾';
  const amount = p.lines ? (p.trimmed ? '当前保留 ' : '已读取 ') + p.text.childElementCount + ' 行' : '';
  $('previewState').textContent = [info, amount].filter(Boolean).join(' · ');
}

function previewLines(p, source, reset) {
  const { box, text } = p;
  const tail = p.mode === 'tail';
  if (reset) {
    text.replaceChildren();
    p.lines = p.units = 0;
    p.trimmed = p.partial = false;
    p.following = true;
  }
  if (source === '') return;
  const first = !p.lines;
  const top = text.firstChild;
  const anchor = top ? top.offsetTop - box.scrollTop : 0;
  const rows = source.split('\n');
  const partial = rows.at(-1) !== '';
  if (!partial) rows.pop();
  if (!tail && p.partial && text.lastChild) {
    const last = text.lastChild;
    const joined = last.textContent + rows.shift();
    p.units -= last.textContent.length;
    if (joined.length > 256 * 1024) p.trimmed = true;
    last.textContent = joined.length <= 256 * 1024 ? joined.replace(/\r$/, '')
      : '…' + joined.slice(-256 * 1024).replace(/^[\udc00-\udfff]/, '').replace(/\r$/, '');
    p.units += last.textContent.length;
  }
  p.partial = partial;
  const batch = document.createDocumentFragment();
  for (const row of rows) {
    const line = document.createElement('div');
    line.className = 'preview-line';
    line.textContent = row.replace(/\r$/, '');
    p.units += line.textContent.length;
    p.lines++;
    batch.append(line);
  }
  if (tail) text.prepend(batch);
  else text.append(batch);
  // Keep long-running log sessions bounded, including individual very long lines.
  while (text.childElementCount > 1 && (text.childElementCount > 2000 || p.units > 2 * 1024 * 1024)) {
    const old = tail ? text.lastChild : text.firstChild;
    p.units -= old.textContent.length;
    old.remove();
    p.trimmed = true;
  }
  if (tail) box.scrollTop = first ? box.scrollHeight : top.offsetTop - anchor;
  if (p.mode === 'live' && p.following) box.scrollTop = box.scrollHeight;
}

function receivePreview(s, m) {
  const p = preview;
  if (!p || p.s !== s || !modal.open) return;
  if (m.type !== 'closed' && (m.token !== p.token || !p.pending)) return;
  p.pending = false;
  if (m.type !== 'preview') {
    clearTimeout(p.timer);
    p.failed = true;
    previewStatus(p);
    return error(m.type === 'closed' ? '连接已断开' : m.text || '无法预览文件');
  }
  p.more = m.more === true;
  previewLines(p, m.text, m.reset);
  previewStatus(p);
  if (p.mode === 'live' && !p.paused && !document.hidden)
    p.timer = setTimeout(() => requestPreview(p), p.more ? 180 : 1000);
}
