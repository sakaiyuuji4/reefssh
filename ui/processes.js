'use strict';
let taskView = null;
const processNotes = new Map();
// A snapshot's process array is immutable. Keep at most the most recent
// filter/sort for each live array, without retaining closed sessions.
const sortedProcesses = new WeakMap();
let notesRevision = 0;
const writingNotes = new Map(),
  retryNotes = new Map();
const processStates = {
  R: '运行中',
  S: '休眠',
  D: '等待 I/O',
  I: '空闲',
  T: '已暂停',
  t: '正在跟踪',
  Z: '僵尸',
  X: '已退出',
  P: '已挂起',
};
function processState(state) {
  return processStates[state] || state || '—';
}
const fields = {
  pid: ['PID', 84, '进程 ID'],
  command: ['进程名', 158, 'Linux 进程名称'],
  user: ['用户', 102, '运行进程的用户'],
  cpu: ['CPU %', 88, '一个逻辑核心的满载为 100%'],
  mem: ['内存 %', 94, '常驻内存占系统物理内存的比例'],
  rss: ['常驻内存', 108, 'RSS · 占用的物理内存，包含共享页'],
  state: ['状态', 99, 'Linux 进程状态'],
  time: ['CPU 时间', 111, '累计使用处理器的时间'],
  note: ['备注', 158, '仅保存在本机，每个进程最多 50 字'],
  cmdline: ['命令行', 296, '按需采集，可能含有敏感参数'],
  ppid: ['父 PID', 90, '父进程 ID'],
  threads: ['线程数', 88, '进程的线程总数'],
  elapsed: ['运行时长', 116, '自进程创建至今的时长'],
  vms: ['虚拟内存', 112, '虚拟地址空间大小'],
  priority: ['优先级', 89, '内核调度优先级 PR'],
  nice: ['Nice 值', 90, '用户态调度优先级调整值 NI'],
  processor: ['CPU 核心', 104, '最近运行的逻辑 CPU 编号，从 0 开始'],
  uid: ['UID', 88, '有效用户 ID'],
  pgid: ['进程组 ID', 110, '进程组 ID'],
  minflt: ['次缺页', 106, '无需从磁盘读入的缺页次数'],
  majflt: ['主缺页', 106, '需要从磁盘读入的缺页次数'],
};
const compactDefaults = ['pid', 'command', 'user', 'cpu', 'mem', 'rss', 'state', 'time', 'note'];
const managerDefaults = ['command', 'pid', 'state', 'user', 'cpu', 'rss', 'note', 'cmdline'];
function columnsFor(large) {
  const saved = options[large ? 'managerColumns' : 'processColumns'];
  const selected = Array.isArray(saved) ? new Set(saved) : new Set();
  const defaults = large ? managerDefaults : compactDefaults;
  const keys = [...new Set([...defaults, ...Object.keys(fields)])].filter((key) => selected.has(key));
  return keys.length ? keys : defaults;
}
function wantsCommandColumn(s) {
  return (
    active === s &&
    !document.hidden &&
    s.pane === 'processes' &&
    !$('desktop').classList.contains('noBottom') &&
    columnsFor(false).includes('cmdline')
  );
}
function syncProcessSampling(s) {
  if (!s || options.lowLoad) return;
  const monitor = monitorMode(s);
  const column = wantsCommandColumn(s);
  if (!column) s.processFrame = null;
  if (monitor !== 'full' && s.data?.top && !s.data.summary) {
    s.data = { ...s.data, summary: true, processes: s.data.top };
  }
  const enabled = monitor === 'full' && (taskView?.session === s || (column && !s.frozen));
  if (s.phase === 'ready' && (s.monitor !== monitor || !!s.collectArgs !== enabled)) {
    s.collectArgs = enabled;
    s.monitor = monitor;
    send(s, { op: 'processView', enabled, monitor });
  }
}
function noteKey(s, data, p) {
  return JSON.stringify([s.keyId, data.boot, p.pid, p.start]);
}
function submitNote(key, note) {
  const pending = writingNotes.get(key);
  if (pending) {
    pending.latest = note;
    return;
  }
  if (note === (processNotes.get(key) || '')) {
    retryNotes.delete(key);
    return;
  }
  writingNotes.set(key, { latest: note });
  bridge('processNote', { key, note });
}
function receiveProcessNote(m) {
  const pending = writingNotes.get(m.key);
  writingNotes.delete(m.key);
  if (m.type === 'noteError') {
    if (pending) retryNotes.set(m.key, pending.latest);
    taskView?.count();
    return toast('备注未保存，可重新尝试。' + m.text);
  }
  retryNotes.delete(m.key);
  if (m.note) processNotes.set(m.key, m.note);
  else processNotes.delete(m.key);
  notesRevision++;
  if (pending && pending.latest !== m.note) submitNote(m.key, pending.latest);
  if (taskView) {
    if (!document.hidden) taskView.render(false);
  } else if (active?.pane === 'processes') renderDetails(active);
  toast(m.note ? '备注已保存到本机' : '备注已清除');
}
function processRows(s, data, query, state, sort) {
  if (!data) return [];
  const { key, dir } = sort;
  const previous = sortedProcesses.get(data.processes);
  if (
    previous && previous.host === s.keyId && previous.boot === data.boot &&
    previous.query === query && previous.state === state &&
    previous.key === key && previous.dir === dir && previous.revision === notesRevision
  ) return previous.rows;
  const rows = [];
  for (const p of data.processes) {
    if (state && state !== 'noted' && state !== p.state) continue;
    const key = noteKey(s, data, p),
      note = processNotes.get(key) || '';
    if (state === 'noted' && !note) continue;
    if (
      query &&
      ![p.pid, p.command, p.user, note, p.cmdline].some(
        (v) => v != null && String(v).toLowerCase().includes(query),
      )
    )
      continue;
    rows.push({ p, key, note });
  }
  rows.sort((a, b) => {
    const av = key === 'note' ? a.note : a.p[key],
      bv = key === 'note' ? b.note : b.p[key];
    if (av == null || bv == null) return Number(av == null) - Number(bv == null);
    return (typeof av === 'number' ? av - bv : byName.compare(av, bv)) * dir || a.p.pid - b.p.pid;
  });
  sortedProcesses.set(data.processes, {
    host: s.keyId, boot: data.boot, query, state, key, dir, revision: notesRevision, rows,
  });
  return rows;
}
function processIcon(name) {
  let type = 'ServerCog',
    tone = 'blue';
  if (/sql|postgres|mongo|redis|maria|clickhouse/i.test(name)) {
    type = 'Database';
    tone = 'purple';
  } else if (/node|python|ruby|php|java|worker|deno|gunicorn/i.test(name)) {
    type = 'Code';
    tone = 'teal';
  } else if (/ssh|sh$|tmux|top$|zsh|^ps$/i.test(name)) {
    type = 'SquareTerminal';
    tone = 'ink';
  } else if (/nginx|http|network|dns|apache/i.test(name)) {
    type = 'Network';
    tone = 'cyan';
  } else if (/docker|container|kube|podman/i.test(name)) {
    type = 'Box';
  } else if (/^(kworker|ksoft|rcu|migration|watchdog|irq)/.test(name)) {
    type = 'Cpu';
    tone = 'ink';
  }
  return `<i class="processIcon ${tone}">${icon(type)}</i>`;
}
function processCell({ p, note }, field, large) {
  const v = p[field];
  let value = v ?? '—',
    prefix = '',
    style = '',
    suffix = '';
  switch (field) {
    case 'command':
      if (large) prefix = processIcon(v);
      break;
    case 'note':
      value = note;
      prefix = note ? icon('StickyNote') : '<i class="addNote">' + icon('Pencil') + ' 添加备注</i>';
      break;
    case 'state':
      value = processState(v);
      prefix = `<i class="stateMark ${v === 'R' ? 'running' : v === 'S' ? 'sleeping' : 'other'}"></i>`;
      break;
    case 'cpu':
    case 'mem':
      value = v.toFixed(1);
      if (large) suffix = '%';
      style = `--level:${Math.max(0, Math.min(100, v))}%`;
      break;
    case 'rss':
      style = `--level:${Math.max(0, Math.min(100, p.mem))}%`;
    case 'vms':
      value = bytes(v);
      break;
    case 'elapsed':
    case 'time':
      value = v == null ? '—' : formatTime(v);
      break;
    case 'minflt':
    case 'majflt':
      value = v?.toLocaleString('zh-CN') ?? '—';
      break;
  }
  return `<span class="pc-${field}" style="${style}" title="${esc(value || (field === 'note' ? '添加备注' : ''))}">${prefix}<span>${esc(value)}${suffix}</span></span>`;
}
// Keep only visible rows in the DOM. The header is not replaced on a timer
// so horizontal scrolling, right clicks and keyboard focus stay in place.
const processViewports = new WeakMap();
function drawProcesses(list, rows, sort, reset, manager = null) {
  const large = !!manager;
  const keys = columnsFor(large);
  const signature = keys.join(',') + ':' + sort.key + ':' + sort.dir;
  list.classList.add('processList');
  if (list.dataset.columns !== signature) {
    list.dataset.columns = signature;
    const left = list.scrollLeft;
    list.style.setProperty('--min', keys.reduce((n, k) => n + fields[k][1], 0) + 'px');
    list.style.setProperty(
      '--cols',
      keys
        .map(
          (k) =>
            `minmax(${fields[k][1]}px,${['command', 'note'].includes(k) ? 3 : k === 'cmdline' ? 6 : 1}fr)`,
        )
        .join(' '),
    );
    list.innerHTML =
      '<div class="grid head">' +
      keys.map((k) => sortButton([k, fields[k][0]], sort)).join('') +
      '</div><div class="procBody"></div>';
    list
      .querySelectorAll('[data-sort]')
      .forEach((b) => (b.title = fields[b.dataset.sort][2] + ' · 右键选择列'));
    list.scrollLeft = left;
    list.oncontextmenu = (e) => {
      const head = e.target.closest('[data-sort]');
      if (!head) return;
      e.preventDefault();
      showColumnMenu(large, head.dataset.sort, e.clientX, e.clientY);
    };
  }
  const body = list.querySelector('.procBody');
  const height = large ? 34 : parseInt(getComputedStyle(list).getPropertyValue('--row'));
  const viewport = processViewports.get(body);
  if (viewport?.rows === rows && viewport.height === height) {
    if (reset) list.scrollTop = 0;
    list.onscroll();
    return;
  }
  processViewports.set(body, { rows, height });
  list.onscroll = null;
  body.style.height = rows.length * height + 'px';
  if (reset) list.scrollTop = 0;
  let last = -1,
    size = -1;
  list.onscroll = () => {
    if (document.hidden || options.lowLoad || (!large && (taskView || $('desktop').classList.contains('noBottom')))) return;
    const first = Math.max(0, Math.floor(list.scrollTop / height) - 9);
    const count = Math.ceil(list.clientHeight / height) + 20;
    if (first === last && size === count) return;
    last = first;
    size = count;
    body.style.paddingTop = first * height + 'px';
    body.innerHTML =
      rows
        .slice(first, first + count)
        .map(
          ({ p, key, note }, i) =>
            `<div class="grid ${key === manager?.current?.key ? 'chosen' : ''}" data-index="${i + first}" data-pid="${p.pid}" data-start="${p.start}">${keys.map((k) => processCell({ p, note }, k, large)).join('')}</div>`,
        )
        .join('') || empty('暂无匹配的进程');
  };
  list.onscroll();
}
function clearProcessList(el) {
  el.classList.remove('processList');
  delete el.dataset.columns;
  el.oncontextmenu = el.onscroll = null;
  el.replaceChildren();
}
function closeColumnMenu() {
  $('columnMenu')?.remove();
}
function showColumnMenu(large, key, x, y) {
  closeColumnMenu();
  const el = document.createElement('div');
  el.id = 'columnMenu';
  const selected = new Set(columnsFor(large));
  const refresh = () => {
    for (const input of el.querySelectorAll('input')) {
      input.checked = selected.has(input.value);
      input.disabled = input.checked && selected.size === 1;
    }
    $('hideColumn').disabled = selected.size === 1 || !selected.has(key);
  };
  el.innerHTML = `<button id="hideColumn" ${!key ? 'hidden' : ''}>${icon('EyeOff')}隐藏此列${key ? ' · ' + fields[key][0] : ''}</button>
    <div class="columnTitle"><b>选择显示的列</b><button id="resetColumns" class="textlink">恢复默认</button></div>
    <div class="columnChoices">${Object.entries(fields)
      .map(
        ([k, [name, , hint]]) =>
          `<label title="${hint}"><input type="checkbox" value="${k}">${name}</label>`,
      )
      .join('')}</div>
    <div class="columnEnd"><span>右键表头可随时调整</span><button class="primary" id="finishColumns">完成</button></div>`;
  (large ? modal : document.body).append(el);
  refresh();
  el.style.left = Math.max(6, Math.min(x, innerWidth - el.offsetWidth - 10)) + 'px';
  el.style.top = Math.max(6, Math.min(y, innerHeight - el.offsetHeight - 10)) + 'px';
  function apply() {
    options[large ? 'managerColumns' : 'processColumns'] = [...selected];
    bridge('options', { options });
    const sort = large ? taskView.sort : active.procSort;
    if (!selected.has(sort.key)) {
      sort.key = selected.has('cpu') ? 'cpu' : [...selected][0];
      sort.dir = sort.key === 'cpu' ? -1 : 1;
    }
    refresh();
    if (large) taskView.render(false);
    else {
      syncProcessSampling(active);
      renderDetails(active);
    }
  }
  el.onchange = (e) => {
    const { checked, value } = e.target;
    if (checked) selected.add(value);
    else selected.delete(value);
    apply();
  };
  $('hideColumn').onclick = () => {
    selected.delete(key);
    apply();
    closeColumnMenu();
  };
  $('finishColumns').onclick = closeColumnMenu;
  $('resetColumns').onclick = () => {
    selected.clear();
    for (const k of large ? managerDefaults : compactDefaults) selected.add(k);
    apply();
    $(large ? 'taskList' : 'results').scrollLeft = 0;
  };
}
document.addEventListener(
  'pointerdown',
  (e) => {
    if (!e.target.closest('#columnMenu')) closeColumnMenu();
  },
  true,
);
document.addEventListener(
  'keydown',
  (e) => {
    if (e.key === 'Escape' && $('columnMenu')) {
      e.preventDefault();
      e.stopImmediatePropagation();
      closeColumnMenu();
    }
  },
  true,
);
window.addEventListener('resize', closeColumnMenu);
function sparkline(series, key, color) {
  const data = series.slice(-42);
  if (data.length < 2) return '';
  const line = data
    .map(
      (d, i) =>
        `${((110 * i) / (data.length - 1)).toFixed(1)},${(34 - Math.min(100, d[key] || 0) * 0.32).toFixed(1)}`,
    )
    .join(' ');
  return `<svg viewBox="-1 0 112 37" preserveAspectRatio="none" class="spark" aria-hidden="true">
    <polygon points="0,37 ${line} 110,37" fill="${color}" opacity=".10"/>
    <polyline points="${line}" stroke="${color}" fill="none" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.6"/></svg>`;
}
function openProcesses(target, focusNote = false) {
  if (!active || modal.open || options.lowLoad) return;
  closeColumnMenu();
  taskView = new TaskManager(active);
  taskView.open(target, focusNote);
}
function releaseProcesses() {
  if (!taskView) return;
  const view = taskView;
  view.save(false);
  view.observer.disconnect();
  modal.onkeydown = null;
  taskView = null;
  syncProcessSampling(view.session);
  redrawMonitor(view.session);
}
class TaskManager {
  constructor(s) {
    this.session = s;
    this.sort = { key: columnsFor(true).includes('cpu') ? 'cpu' : columnsFor(true)[0], dir: -1 };
    this.paused = false;
    this.rows = [];
  }
  open(target, focusNote) {
    const s = this.session;
    modal.className = 'taskManager';
    modal.innerHTML = `
      <div class="dialogTitle">${icon('Activity')}进程管理器
        <span class="taskServer">${esc(s.profile.name || s.profile.host)}</span>
        <span class="push" id="taskStatus"></span>
        <button id="taskPause" class="inline">${icon('Pause')}暂停刷新</button>
        <button id="taskExpand" title="最大化">${icon('Maximize2')}</button>
        <button id="taskClose" title="关闭 (Esc)">${icon('X')}</button>
      </div>
      <div id="taskSummary"></div>
      <div class="taskTools">
        <label class="filter">${icon('Search')}<input type="search" id="taskSearch" placeholder="搜索进程、PID、用户、命令行或备注" autofocus></label>
        <select id="taskState" aria-label="筛选进程">
          <option value="">全部状态</option><option value="R">运行中</option><option value="S">休眠</option><option value="D">等待 I/O</option>
          <option value="I">空闲</option><option value="T">已暂停</option><option value="Z">僵尸</option><option value="noted">有备注</option>
        </select>
        <span id="taskCount" class="dim"></span>
        <button id="taskColumns" class="push" title="右键表头也可选择列">${icon('SlidersHorizontal')}选择列</button>
      </div>
      <div id="taskList" tabindex="0" aria-label="进程表，按上下方向键选择进程"></div>
      <div id="taskDetail">
        <div id="taskFacts"></div>
        <div class="taskLine">${icon('SquareTerminal')}<b>命令行</b>
          <code id="taskLine" dir="ltr"></code>
          <button id="taskCopy" title="复制显示的命令行">${icon('Copy')}复制</button>
        </div>
        <div class="taskLine">${icon('StickyNote')}<b>备注</b>
          <div class="taskDraft"><input id="taskNote" aria-label="进程备注" placeholder="进程用途" autocomplete="off" spellcheck="false">
          <span id="noteCount"></span></div>
          <button id="taskSave" class="primary" title="保存至本机，清空后保存可删除">${icon('Save')}保存</button>
        </div>
      </div>`;
    $('taskClose').onclick = cancelDialog;
    $('taskExpand').onclick = () => {
      closeColumnMenu();
      const full = modal.classList.toggle('expanded');
      $('taskExpand').innerHTML = icon(full ? 'Minimize2' : 'Maximize2');
      $('taskExpand').title = full ? '还原' : '最大化';
    };
    $('taskPause').onclick = () => {
      this.paused = !this.paused;
      $('taskPause').innerHTML = this.paused ? icon('Play') + '继续刷新' : icon('Pause') + '暂停刷新';
      this.updateStatus();
      syncProcessSampling(s);
    };
    $('taskSearch').oninput = $('taskState').onchange = () => this.render(true, true);
    $('taskColumns').onclick = (e) => showColumnMenu(true, null, e.clientX, e.clientY);
    const list = $('taskList');
    list.onclick = (e) => {
      const head = e.target.closest('[data-sort]'),
        row = e.target.closest('[data-index]');
      if (head) {
        changeSort(this.sort, head.dataset.sort);
        this.render(true);
      } else if (row) {
        this.select(this.rows[Number(row.dataset.index)]);
        if (e.target.closest('.pc-note')) $('taskNote').focus();
        else list.focus({ preventScroll: true });
      }
    };
    const input = $('taskNote');
    input.oninput = (e) => {
      if (!e.isComposing) this.limit();
    };
    input.oncompositionend = () => this.limit();
    input.onkeydown = (e) => {
      if (!e.isComposing && e.key === 'Enter') {
        e.preventDefault();
        this.save();
      }
    };
    $('taskSave').onclick = () => this.save();
    $('taskCopy').onclick = () => copy(this.current?.p.cmdline);
    modal.onkeydown = (e) => {
      if (e.isComposing) return;
      if (e.ctrlKey && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        $('taskSearch').select();
        $('taskSearch').focus();
      }
      if (e.ctrlKey && e.key.toLowerCase() === 's') {
        e.preventDefault();
        this.save();
      }
      if (
        (e.target === list || e.target === $('taskSearch')) &&
        ['ArrowDown', 'ArrowUp'].includes(e.key)
      ) {
        e.preventDefault();
        const pos = this.rows.findIndex((r) => r.key === this.current?.key);
        const target =
          this.rows[Math.min(this.rows.length - 1, Math.max(0, pos + (e.key === 'ArrowDown' ? 1 : -1)))];
        if (target) {
          this.select(target);
          this.reveal();
        }
      }
    };
    this.observer = new ResizeObserver(() => list.onscroll?.());
    this.observer.observe(list);
    modal.showModal();
    if (target) this.initialTarget = { pid: target.pid, start: target.start, focusNote };
    this.onFrame(s.processFrame || (s.data?.summary ? null : s.data));
    syncProcessSampling(s);
  }
  onFrame(data) {
    if (this.paused) return;
    this.data = data;
    this.time = new Date().toTimeString().slice(0, 8);
    this.updateStatus();
    if (data) {
      const ram = data.memory,
        ps = data.processes;
      let running = 0, threads = 0;
      for (const p of ps) {
        if (p.state === 'R') running++;
        threads += p.threads || 0;
      }
      const main = (label, value, caption, graph = '') =>
        `<div><div><span>${label}</span><strong>${value}</strong><small>${caption}</small></div>${graph}</div>`;
      $('taskSummary').innerHTML =
        main(
          'CPU',
          pct(data.cpu),
          data.cores + ' 核',
          sparkline(this.session.series, 'cpu', '#098e79'),
        ) +
        main(
          '内存',
          pct((100 * ram.used) / (ram.total || 1)),
          bytes(ram.used, true) + ' / ' + bytes(ram.total, true),
          sparkline(this.session.series, 'memory', '#287fe8'),
        ) +
        main('进程', ps.length, running + ' 个运行中') +
        main('线程', threads, '总计');
    }
    this.render(false);
    if (data && this.initialTarget) {
      const target = this.initialTarget;
      this.initialTarget = null;
      const wanted = this.rows.find(
        ({ p }) => String(p.pid) === target.pid && String(p.start) === target.start,
      );
      if (!wanted) toast('该进程已结束或不在当前采样中');
      else {
        this.select(wanted);
        this.reveal();
        if (target.focusNote) $('taskNote').focus();
      }
    }
  }
  updateStatus() {
    const s = this.session,
      el = $('taskStatus');
    const state =
      s.phase === 'closed'
        ? '已断开'
        : s.metricError
          ? '采样失败'
          : this.paused
            ? '已暂停'
            : !this.data
              ? '等待采集'
              : '实时';
    el.innerHTML = `<i class="stateMark ${state === '实时' ? 'running' : 'other'}"></i>${state} ${this.data ? this.time : ''}`;
    el.title = s.metricError || '最近采样时间';
    $('taskPause').disabled = s.phase !== 'ready' || !this.data;
  }
  render(reset, filter = false) {
    this.rows = processRows(
      this.session,
      this.data,
      $('taskSearch').value.trim().toLowerCase(),
      $('taskState').value,
      this.sort,
    );
    const found = this.current && this.rows.find((r) => r.key === this.current.key);
    if (found) this.current = found;
    // Refresh can change a process's state or reuse its PID. Never move a
    // user's in-progress annotation to a different process on a timer.
    else if (filter || !this.current) this.select(this.rows[0], false);
    this.ended = !!this.current && !found && !filter && !this.rows.includes(this.current);
    $('taskCount').textContent = this.rows.length + ' 个进程';
    drawProcesses($('taskList'), this.rows, this.sort, reset, this);
    this.details();
  }
  select(row, repaint = true) {
    if (this.current?.key !== row?.key) {
      this.save(false);
      this.current = row;
      this.ended = false;
      $('taskNote').value =
        writingNotes.get(row?.key)?.latest ?? retryNotes.get(row?.key) ?? row?.note ?? '';
    }
    if (repaint) {
      this.details();
      // Repaint only selection. Scrolling reads the live current key above.
      for (const el of $('taskList').querySelectorAll('[data-index]')) {
        el.classList.toggle('chosen', this.rows[Number(el.dataset.index)] === this.current);
      }
    }
  }
  reveal() {
    const list = $('taskList'),
      y = this.rows.indexOf(this.current) * 34;
    if (y < list.scrollTop) list.scrollTop = y;
    if (y + 64 > list.scrollTop + list.clientHeight) list.scrollTop = y + 66 - list.clientHeight;
    list.onscroll?.();
  }
  details() {
    const p = this.current?.p;
    const valid = !!p && this.data.boot > 0 && p.start != null;
    $('taskNote').disabled = !valid;
    $('taskNote').placeholder = !p
      ? '请先选择进程'
      : !valid
        ? '无法识别进程启动时间'
        : '进程用途';
    $('taskCopy').disabled = !p?.cmdline;
    const content =
      p?.cmdline || (!p ? '—' : this.data.detailed ? '无命令行或账户无读取权限' : '正在读取命令行…');
    if ($('taskLine').textContent !== content) $('taskLine').textContent = content;
    $('taskFacts').innerHTML = p
      ? `<strong title="${esc(p.command)}">${processIcon(p.command)}<span>${esc(p.command)}</span></strong>
      <span>PID <b>${p.pid}</b></span>${this.ended ? '<b class="ended">已离开列表</b>' : ''}
      <span>父 PID <b>${p.ppid ?? '—'}</b></span><span>线程 <b>${p.threads ?? '—'}</b></span>
      <span>常驻内存 <b>${bytes(p.rss)} · ${pct(p.mem)}</b></span>
      <span>虚拟内存 <b>${bytes(p.vms)}</b></span>
      <span>CPU 时间 <b>${formatTime(p.time)}</b></span><span>运行 <b>${formatTime(p.elapsed)}</b></span>`
      : '选择一个进程查看详情';
    this.count();
  }
  count() {
    const n = [...$('taskNote').value].length;
    $('noteCount').textContent = n + ' / 50';
    $('noteCount').classList.toggle('atLimit', n >= 50);
    const key = this.current?.key;
    const saved = writingNotes.get(key)?.latest ?? processNotes.get(key) ?? '';
    $('taskSave').disabled = $('taskNote').disabled || saved === $('taskNote').value;
  }
  limit() {
    const input = $('taskNote');
    const clean = [...input.value.replace(/[\x00-\x1f\x7f-\x9f\u2028\u2029]/g, ' ')]
      .slice(0, 50)
      .join('');
    if (clean !== input.value) input.value = clean;
    this.count();
  }
  save(explicit = true) {
    if (!this.current || $('taskNote').disabled) return;
    this.limit();
    const note = $('taskNote').value.trim();
    $('taskNote').value = note;
    const key = this.current.key;
    if (note !== (writingNotes.get(key)?.latest ?? processNotes.get(key) ?? '')) submitNote(key, note);
    else if (explicit) toast('备注未更改');
    else retryNotes.delete(key);
    this.count();
  }
}
