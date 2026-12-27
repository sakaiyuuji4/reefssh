'use strict';
const netColumns = [
  ['name', '网络接口', '1.2fr'],
  ['rx', '接收速率', '1fr'],
  ['tx', '发送速率', '1fr'],
  ['rxTotal', '累计接收', '1fr'],
  ['txTotal', '累计发送', '1fr'],
];

function monitorMode(s) {
  if (options.lowLoad || document.hidden || s !== active) return 'background';
  if (taskView?.session === s) return taskView.paused ? 'background' : 'full';
  const layout = $('desktop').classList;
  const bottom = !s.frozen && !layout.contains('noBottom');
  if (bottom && s.pane === 'processes') return 'full';
  if (!layout.contains('noLeft')) return 'summary';
  return bottom && s.pane === 'interfaces' ? 'network' : 'background';
}

function redrawMonitor(s) {
  if (!s || s !== active || options.lowLoad || document.hidden || taskView) return;
  renderMonitor(s);
  if (['interfaces', 'processes'].includes(s.pane)) renderDetails(s);
}

// Avoid replacing identical SVGs or controls on every frame. The start page
// and disconnected state can replace these nodes outside the monitor.
const monitorMarkup = new WeakMap();
function setMonitorHTML(id, html) {
  const el = $(id);
  if (monitorMarkup.get(el.firstChild) === html) return;
  el.innerHTML = html;
  if (el.firstChild) monitorMarkup.set(el.firstChild, html);
}

function receiveMonitor(s, m) {
  try {
    // A view can change between queuing a frame and WebView processing it.
    // Discard stale frames, but always release their independent credit.
    const mode = options.lowLoad ? 'low' : monitorMode(s);
    if (s.phase !== 'ready' || mode === 'background' || (m.monitor && m.monitor !== mode)) return;
    if (mode === 'low') {
      if (m.type === 'lightMetrics') {
        s.light = { load: m.load, latency: m.latency, time: Date.now() };
        if (s === active && !document.hidden) updateStatus(s);
      }
      return;
    }
    if (m.type === 'metricsError') {
      s.metricError = '监控暂不可用 · ' + m.text;
      if (taskView?.session === s) taskView.updateStatus();
      else renderMonitor(s);
      return;
    }
    if (m.type !== 'metrics') return;
    const details = m.data;
    if (wantsCommandColumn(s) && !s.frozen && !details.summary) s.processFrame = details;
    // Retain command arguments only in views explicitly displaying them.
    record(s, details.detailed ? {
      ...details,
      detailed: false,
      processes: details.processes.map(({ cmdline, ...summary }) => summary),
    } : details);
    if (taskView?.session === s) {
      if (!details.summary) taskView.onFrame(details);
    } else {
      renderMonitor(s);
      if (!s.frozen && ['interfaces', 'processes'].includes(s.pane)) renderDetails(s);
    }
  } finally {
    if (m.frame) send(s, { op: 'ack', frame: m.frame });
  }
}

function record(s, data) {
  s.data = data;
  s.metricError = '';
  s.series.push({
    nets: data.nets,
    latency: data.latency,
    cpu: data.cpu,
    memory: (data.memory.used * 100) / data.memory.total,
  });
  if (s.series.length > 60) s.series.shift();
  if (!data.nets.some((n) => n.name === s.iface)) {
    s.iface = (data.nets.find((n) => n.name !== 'lo') || data.nets[0])?.name;
  }
}

function plot(id, series, paints, latency = false) {
  const maximum = Math.max(1, ...series.flat());
  const step = latency ? 10 : 1024 ** Math.floor(Math.log(maximum) / Math.log(1024));
  const ceiling = Math.ceil((maximum / step) * 1.1) * step;
  const w = 254,
    h = latency ? 46 : 90;
  let svg = `<svg viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" aria-hidden="true">`;
  for (let y = 1; y < h; y += Math.floor(h / (latency ? 2 : 4))) {
    svg += `<line x1="0" x2="254" y1="${y}" y2="${y}" stroke="#d2dfeb" stroke-dasharray="2 3"/>`;
  }
  for (let i = 0; i < series.length; i++) {
    const line = series[i].map((value, j) => [
      ((60 - series[i].length + j) * w) / 59,
      h - 1 - (value / ceiling) * (h - 5),
    ]);
    if (!line.length) continue;
    const points = line.map(([x, y]) => x.toFixed(1) + ',' + y.toFixed(1)).join(' ');
    const color = paints[i],
      key = id + i;
    svg += `<defs><linearGradient id="${key}" x2="0" y2="1">
      <stop offset="0" stop-color="${color}" stop-opacity=".27"/><stop offset="1" stop-color="${color}" stop-opacity=".04"/>
    </linearGradient></defs><polygon fill="url(#${key})" points="${line[0][0]},${h} ${points} ${w},${h}"/>
    <polyline points="${points}" fill="none" stroke="${color}" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke"/>
    <circle cx="252" cy="${line.at(-1)[1]}" r="2.3" fill="${color}"/>`;
  }
  setMonitorHTML(id, svg + '<line x1="0" x2="254" y1="100%" y2="100%" stroke="#b9cbdc"/></svg>');
  $(id).title = latency
    ? 'SSH 通道往返延迟，峰值 ' + maximum + ' ms'
    : '最近采样峰值 ' + bytes(maximum) + '/s';
}
function pct(n) {
  return Number(n.toFixed(1)) + '%';
}
function meter(name, fraction, detail, color) {
  const v = Math.min(100, Math.max(0, fraction || 0));
  return `<div class="meter"><span>${name}</span><div class="rail"><span style="--percent:${v}%;--color:${color}"></span><output>${detail}</output></div><strong>${pct(v)}</strong></div>`;
}
function renderMonitor(s) {
  if (s !== active || options.lowLoad || document.hidden || taskView || $('desktop').classList.contains('noLeft')) return;
  const d = s.data;
  const connected = s.phase === 'ready';
  setMonitorHTML(
    'state',
    `<span class="dot ${connected ? 'ok' : s.phase === 'waiting' ? 'wait' : 'off'}"></span>${connected ? '已连接' : s.phase === 'waiting' ? '连接中' : '已断开'}`,
  );
  $('address').textContent = s.profile.host;
  $('address').title = s.profile.host;
  $('metricError').hidden = !s.metricError;
  $('metricError').textContent = s.metricError;
  if (!d) {
    delete $('volumes').dataset.session;
    for (const id of [
      'meters',
      'miniTable',
      'rates',
      'networkChart',
      'pingChart',
      'volumes',
      'iface',
      'duration',
      'nproc',
    ])
      $(id).replaceChildren();
    for (const id of ['ms', 'uptime', 'load']) $(id).textContent = '—';
    return;
  }
  const t = Math.floor(d.uptime / 60);
  $('uptime').textContent = `${Math.floor(t / 1440)} 天 ${Math.floor(t / 60) % 24} 小时 ${t % 60} 分`;
  $('load').textContent = d.load.map((x) => x.toFixed(2)).join('  /  ');
  const detail = (m) => (m.total ? bytes(m.used, true) + ' / ' + bytes(m.total, true) : '未启用');
  setMonitorHTML('meters',
    meter('CPU', d.cpu, d.cores + ' 核', '#78d4b8') +
    meter('内存', (d.memory.used * 100) / d.memory.total, detail(d.memory), '#88bdf9') +
    meter('交换', (d.swap.used * 100) / d.swap.total, detail(d.swap), '#f8c68a'),
  );
  $('nproc').textContent = d.processCount ?? d.processes.length;
  const cols = [
    ['command', '进程名'],
    ['cpu', 'CPU'],
    ['rss', '内存'],
  ];
  const { key, dir } = s.miniSort;
  const ps = [...(d.top || d.processes)].sort((a, b) =>
    a[key] === b[key] ? a.pid - b.pid : (a[key] < b[key] ? -1 : 1) * dir,
  );
  setMonitorHTML('miniTable',
    '<div class="miniRow miniHead">' +
    cols.map((c) => sortButton(c, s.miniSort)).join('') +
    '</div>' +
    ps
      .slice(0, innerHeight > 1000 ? 7 : innerHeight < 740 ? 4 : 5)
      .map(
        (p) =>
          `<div class="miniRow" data-pid="${p.pid}" data-start="${p.start}" title="查看详情 · PID ${p.pid} · ${esc(p.command)}"><span>${esc(p.command)}</span><span class="usage"><span style="--percent:${p.cpu}%"></span>${pct(p.cpu)}</span><span>${bytes(p.rss, true)}</span></div>`,
      )
      .join(''),
  );
  const nic = d.nets.find((n) => n.name === s.iface);
  const selector = $('iface');
  const sig = JSON.stringify(d.nets.map((n) => n.name));
  if (selector.dataset.keys !== sig || !selector.options.length) {
    selector.replaceChildren(...d.nets.map((n) => new Option(n.name, n.name)));
    selector.dataset.keys = sig;
  }
  selector.value = s.iface || '';
  setMonitorHTML('rates',
    `<span class="down" title="接收">${icon('ArrowDown')}${nic ? bytes(nic.rx) + '/s' : '—'}</span><span class="up" title="发送">${icon('ArrowUp')}${nic ? bytes(nic.tx) + '/s' : '—'}</span>`,
  );
  const list = s.series.map((frame) => frame.nets.find((n) => n.name === s.iface));
  plot(
    'networkChart',
    [list.map((n) => n?.rx || 0), list.map((n) => n?.tx || 0)],
    ['#0eaf87', '#ef8d39'],
  );
  $('ms').textContent = d.latency < 1 ? '< 1 ms' : d.latency + ' ms';
  $('duration').textContent = '最近 ' + s.series.length + ' 次采样';
  plot('pingChart', [s.series.map((f) => f.latency)], ['#3989e8'], true);
  const disks = d.disks
    .map((disk, i) => {
      const ratio = Math.min(100, (100 * disk.used) / (disk.total || 1));
      return `<button class="volume" data-volume="${i}" title="${esc(disk.path)} · 已用 ${pct(ratio)} · 可用 ${bytes(disk.free)}"><div>${esc(disk.path)}</div>
      <div class="rail"><span style="--color:${ratio > 90 ? '#f17869' : ratio > 75 ? '#efaa50' : '#63a2ec'};--percent:${ratio}%"></span></div>
      <label>${bytes(disk.used, true)} / ${bytes(disk.total, true)}</label></button>`;
    })
    .join('');
  if (s.diskHTML !== disks || $('volumes').dataset.session !== String(s.id)) {
    $('volumes').innerHTML = disks;
    $('volumes').dataset.session = s.id;
    s.diskHTML = disks;
  }
}

function renderDetails(s, reset = false) {
  if (s !== active || options.lowLoad) return;
  if (isComponent(s.pane)) return renderComponent(s, reset);
  if (s.pane === 'files') return;
  if (s.pane === 'commands') return renderCommands(s, reset);
  if (document.hidden || taskView || $('desktop').classList.contains('noBottom')) return;
  const proc = s.pane === 'processes';
  const list = $('results'),
    q = $('query').value.trim().toLowerCase();
  $('panelLabel').textContent = proc ? '进程监控' : '网络接口';
  $('openProcesses').hidden = $('chooseColumns').hidden = !proc;
  $('query').placeholder = proc ? '进程、用户、PID 或备注' : '网卡名称';
  setMonitorHTML('panelAction', s.frozen ? icon('Play') + '继续刷新' : icon('Pause') + '暂停刷新');
  const data = s.processFrame || s.frozen || s.data;
  $('panelAction').disabled = !data || (proc && data.summary);
  if ($('panelAction').disabled) {
    clearProcessList(list);
    $('panelInfo').textContent = '等待采集';
    return;
  }
  const sort = proc ? s.procSort : s.netSort;
  const items = proc
    ? processRows(s, data, q, '', sort)
    : data.nets.filter((p) => p.name.toLowerCase().includes(q)).sort(compare(sort));
  $('panelInfo').textContent =
    `${items.length} ${proc ? '个进程' : '个接口'} · ${s.frozen ? '已暂停' : options.interval + ' 秒刷新'}`;
  if (proc) return drawProcesses(list, items, sort, reset);
  grid(
    list,
    netColumns,
    sort,
    items,
    706,
    (p) => [p.name, bytes(p.rx) + '/s', bytes(p.tx) + '/s', bytes(p.rxTotal), bytes(p.txTotal)],
    { reset, kind: 'net' },
  );
}
function formatTime(seconds) {
  const t = Math.floor(seconds);
  return [Math.floor(t / 3600), Math.floor(t / 60) % 60, t % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
}
function initMonitor() {
  document.addEventListener('visibilitychange', () => {
    if (options.lowLoad) {
      if (!document.hidden && active) updateStatus(active);
      return;
    }
    syncProcessSampling(active);
    if (!document.hidden && taskView) taskView.render(false);
    redrawMonitor(active);
  });
  $('iface').onchange = (e) => {
    active.iface = e.target.value;
    renderMonitor(active);
  };
  $('volumes').onclick = (e) => {
    const row = e.target.closest('[data-volume]');
    if (row) {
      showPane('files');
      navigate(active.data.disks[row.dataset.volume].path);
    }
  };
  $('miniTable').onclick = (e) => {
    const sort = e.target.closest('[data-sort]');
    if (sort) {
      changeSort(active.miniSort, sort.dataset.sort);
      renderMonitor(active);
    } else if (e.target.closest('[data-pid]')) openProcesses(e.target.closest('[data-pid]').dataset);
  };
  $('allProcs').onclick = $('openProcesses').onclick = () => openProcesses();
  $('chooseColumns').onclick = (e) => showColumnMenu(false, null, e.clientX, e.clientY);
  new ResizeObserver(() => {
    if ($('results').classList.contains('processList')) $('results').onscroll?.();
  }).observe($('results'));
  $('panelAction').onclick = () => {
    active.frozen = active.frozen ? null : active.data;
    if (!active.frozen) active.processFrame = null;
    syncProcessSampling(active);
    renderDetails(active);
  };
  $('query').oninput = () => renderDetails(active, true);
  $('results').onclick = (e) => {
    const head = e.target.closest('[data-sort]');
    if (head) {
      changeSort(active.pane === 'processes' ? active.procSort : active.netSort, head.dataset.sort);
      renderDetails(active, true);
    }
    const process = e.target.closest('[data-pid]');
    if (process) openProcesses(process.dataset, !!e.target.closest('.pc-note'));
  };
}
