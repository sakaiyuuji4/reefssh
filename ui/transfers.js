'use strict';

const transferStates = {
  working: '传输中',
  retrying: '正在重试',
  paused: '已暂停',
  failed: '传输失败',
  waiting: '等待恢复',
  complete: '已完成',
};
const transferBusy = (t) => t.state === 'working' || t.state === 'retrying';
const transferPercent = (t) =>
  t.state === 'complete' ? 100 : t.total ? Math.min(100, Math.floor((100 * t.done) / t.total)) : 0;

function initTransfers() {
  $('transfers').onclick = $('lowTransfers').onclick = $('progress').onclick = showTransfers;
}

function receiveTransfer(s, m) {
  const tasks = (s.transferTasks ??= new Map());
  if (m.state === 'removed') tasks.delete(m.key);
  else {
    const prev = tasks.get(m.key);
    const task = { ...m };
    // Start a new sample at file boundaries and after resuming a partial file.
    if (m.state === 'working') {
      const now = performance.now();
      const sample = prev && prev.name === m.name && prev.done <= m.done && prev.sample;
      task.sample = sample || { time: now, done: m.done };
      if (sample && now - sample.time >= 600) {
        task.speed = ((m.done - sample.done) * 1000) / (now - sample.time);
        task.sample = { time: now, done: m.done };
      } else if (sample) task.speed = prev.speed;
    }
    tasks.set(m.key, task);
  }
  syncTransfers(s, m.key);
}

function syncTransfers(s, changedKey) {
  const tasks = (s.transferTasks ??= new Map());
  let busy = 0,
    completed = 0,
    failed = 0,
    rate = 0,
    current;
  for (const task of tasks.values()) {
    if (s.phase === 'closed' && transferBusy(task)) {
      task.state = 'waiting';
      task.text = '连接已断开，请重新连接后恢复传输。';
      delete task.sample;
      delete task.speed;
    }
    if (transferBusy(task)) {
      busy++;
      current = task;
      rate += task.speed || 0;
    } else if (task.state === 'complete') completed++;
    else if (task.state === 'failed') failed++;
  }
  const pending = tasks.size - busy - completed;
  const details = [];
  if (busy === 1 && current.total) details.push(transferPercent(current) + '%');
  if (rate) details.push(bytes(rate) + '/s');
  s.progress = busy ? [`${busy} 项传输中`, ...details].join(' · ') : '';
  if (s !== active) return;

  const label = s.progress || (pending ? `${pending} 项待处理` : '');
  if ($('progress').textContent !== label) $('progress').textContent = label;
  for (const button of [$('transfers'), $('lowTransfers')]) {
    button.classList.toggle('running', busy > 0);
    button.classList.toggle('attention', pending > 0);
    button.title = failed ? `传输管理器 · ${failed} 项失败` : label || '传输管理器';
  }
  const list = $('transferList');
  if (!list) return;
  if (list.session !== s) {
    list.session = s;
    list.taskRows = new Map();
    list.replaceChildren();
    $('transferHost').textContent = $('transferHost').title = s.profile.name || s.profile.host;
    changedKey = undefined;
  }
  const summary = `传输中 ${busy}　待处理 ${pending}　已完成 ${completed}`;
  if ($('transferCount').textContent !== summary) $('transferCount').textContent = summary;
  $('clearTransfers').disabled = !completed;
  $('transferEmpty').hidden = !!tasks.size;
  list.hidden = !tasks.size;
  const update = (key) => {
    const task = tasks.get(key);
    let row = list.taskRows.get(key);
    if (!task) {
      row?.remove();
      list.taskRows.delete(key);
      return;
    }
    if (!row) {
      row = createTransferRow(s, key);
      list.taskRows.set(key, row);
      list.prepend(row);
    }
    updateTransferRow(row, task, s.phase === 'ready');
  };
  if (changedKey !== undefined) return update(changedKey);
  for (const key of list.taskRows.keys()) if (!tasks.has(key)) update(key);
  for (const key of tasks.keys()) update(key);
}

function showTransfers() {
  if (!active || modal.open) return;
  dialog(
    '传输管理器',
    'ArrowUpDown',
    `<div class="transferSummary">${icon('Server')}<b id="transferHost"></b>
       <span id="transferCount" class="dim"></span>
       <button type="button" class="push" id="clearTransfers">${icon('Eraser')}清除已完成</button>
     </div>
     <div id="transferList" role="list" aria-label="本次连接的传输任务"></div>
     <div id="transferEmpty">${icon('Files')}<b>暂无传输任务</b>
     </div>`,
    null,
    null,
    null,
    'transferManager',
  );
  $('cancel').textContent = '关闭';
  modal.querySelector('.actions').insertAdjacentHTML(
    'afterbegin',
    `<button type="button" id="transferDownloads">${icon('FolderOpen')}打开下载目录</button>`,
  );
  $('transferDownloads').onclick = () => openDownloads();
  $('clearTransfers').onclick = () => {
    const s = $('transferList').session;
    for (const [key, task] of s.transferTasks)
      if (task.state === 'complete') s.transferTasks.delete(key);
    syncTransfers(s);
  };
  syncTransfers(active);
}

function createTransferRow(s, key) {
  const row = document.createElement('div');
  row.className = 'transferRow';
  row.dataset.key = key;
  row.setAttribute('role', 'listitem');
  row.innerHTML = `<div class="transferHeading">
      <span class="transferKind"></span><b class="transferTitle"></b>
      <span class="transferState"></span>
      <button type="button" data-action="pause">${icon('Pause')}暂停</button>
      <button type="button" data-action="resume">${icon('Play')}继续</button>
      <button type="button" data-action="forget" title="移除续传记录" aria-label="移除续传记录">${icon('Trash2')}</button>
      <button type="button" data-action="clear" title="清除此项" aria-label="清除此项">${icon('X')}</button>
    </div>
    <div class="transferDestination dim"></div>
    <div class="transferTrack" role="progressbar" aria-label="当前文件进度"><span></span></div>
    <div class="transferDetails">
      <div class="transferStats">
        <div><b class="transferPercent"></b><span class="transferBytes"></span><span class="transferSpeed"></span></div>
        <small class="transferItems"></small>
      </div>
      <div class="transferLimit">
        <span>限速</span>
        <input type="number" min="0" step="any" aria-label="下载限速" title="输入 0 不限速" />
        <select aria-label="限速单位"><option value="KiB">KiB/s</option><option value="MiB">MiB/s</option></select>
        <button type="button" data-action="limit">应用</button>
      </div>
    </div>
    <div class="transferMessage"></div>
    <div class="transferConfirm" hidden>
      <span>移除本地续传记录？已传输的文件和未完成的部分都会保留。</span>
      <button type="button" data-action="cancel">取消</button>
      <button type="button" data-action="confirmForget">确认移除</button>
    </div>`;
  const input = row.querySelector('input');
  const unit = row.querySelector('select');
  const prompt = row.querySelector('.transferConfirm');
  input.oninput = unit.onchange = () => {
    row.editingLimit = true;
  };
  input.onkeydown = (e) => {
    if (e.key !== 'Enter' || e.isComposing) return;
    e.preventDefault();
    row.querySelector('[data-action="limit"]').click();
  };
  row.onclick = (e) => {
    const action = e.target.closest('button')?.dataset.action;
    const task = s.transferTasks.get(key);
    if (!action || !task || s !== active) return;
    if (action === 'clear' && task.state === 'complete') {
      s.transferTasks.delete(key);
      return syncTransfers(s, key);
    }
    if (action === 'cancel') {
      prompt.hidden = true;
      return;
    }
    if (s.phase !== 'ready' || task.state === 'complete') return;
    if (action === 'forget') {
      prompt.hidden = false;
      prompt.querySelector('[data-action="cancel"]').focus();
      return;
    }
    if (action === 'limit') {
      const factor = unit.value === 'MiB' ? 1024 : 1;
      const amount = input.valueAsNumber * factor;
      if (!Number.isFinite(amount) || (amount !== 0 && amount < 1) || amount > 1048576) {
        input.focus();
        return toast('请输入 1 KiB/s 至 1024 MiB/s 之间的速度，或填 0 不限速');
      }
      const limit = Math.round(amount);
      row.editingLimit = false;
      input.value = limit / factor;
      send(s, { op: 'transferControl', key, action, limit });
    } else if (action === 'confirmForget' && !transferBusy(task)) {
      prompt.hidden = true;
      send(s, { op: 'transferControl', key, action: 'forget' });
    } else if (action === 'pause' || action === 'resume') {
      send(s, { op: 'transferControl', key, action });
    }
  };
  return row;
}

function updateTransferRow(row, t, connected) {
  const get = (selector) => row.querySelector(selector);
  const set = (selector, text) => {
    const el = get(selector);
    if (el.textContent !== text) el.textContent = text;
    return el;
  };
  const download = t.direction === 'download';
  const complete = t.state === 'complete';
  const busy = transferBusy(t);
  if (row.dataset.direction !== t.direction) {
    row.dataset.direction = t.direction;
    get('.transferKind').innerHTML = download ? icon('Download') + '下载' : icon('Upload') + '上传';
  }
  const title = t.label || t.name || '文件传输';
  set('.transferTitle', title).title = title;
  set('.transferState', transferStates[t.state]);
  const destination = t.destination ? (download ? '本地目录　' : '远程目录　') + t.destination : '';
  set('.transferDestination', destination).title = destination;
  const percent = transferPercent(t);
  const track = get('.transferTrack');
  track.setAttribute('aria-valuenow', percent);
  track.firstElementChild.style.width = percent + '%';
  set('.transferPercent', percent + '%');
  set('.transferBytes', bytes(t.done) + ' / ' + bytes(t.total));
  set('.transferSpeed', t.speed ? bytes(t.speed) + '/s' : '');
  const items = `已完成 ${t.finished} 项${complete ? '' : `，剩余 ${t.remaining} 项`}`;
  const detail = t.name && t.name !== title ? items + '　' + t.name : items;
  set('.transferItems', detail).title = detail;
  set('.transferMessage', t.text || '');

  if (row.dataset.state !== t.state || row.connected !== connected) {
    row.dataset.state = t.state;
    row.connected = connected;
    get('[data-action="pause"]').hidden = !busy;
    get('[data-action="resume"]').hidden = busy || complete;
    get('[data-action="forget"]').hidden = busy || complete;
    get('[data-action="clear"]').hidden = !complete;
    if (!connected || busy || complete) get('.transferConfirm').hidden = true;
    for (const el of row.querySelectorAll('button:not([data-action="clear"]), input, select'))
      el.disabled = !connected;
    get('.transferLimit').hidden = !download || complete;
  }
  // A progress tick must never replace an input or overwrite a draft speed.
  if (download && row.lastLimit !== t.limit && !row.editingLimit) {
    const unit = get('select');
    if (row.lastLimit === undefined) unit.value = t.limit && t.limit % 1024 === 0 ? 'MiB' : 'KiB';
    row.lastLimit = t.limit;
    get('input').value = t.limit / (unit.value === 'MiB' ? 1024 : 1);
  }
}
