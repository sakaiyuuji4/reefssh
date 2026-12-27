'use strict';

const componentCatalog = {
  'extra-pm': ['PM2', 'Layers', '项目管理器', 'pm2', '查看当前账号下的项目、资源占用和运行时长'],
  'extra-docker': ['Docker', 'Box', '容器管理器', 'docker', '查看容器状态、镜像和端口映射'],
};
const isComponent = (pane) => typeof pane === 'string' && Object.hasOwn(componentCatalog, pane);

function initComponents() {
  const nav = $('bottom').querySelector('nav');
  if (!$('componentTabs')) {
    const tabs = document.createElement('div');
    tabs.id = 'componentTabs';
    tabs.append(...nav.querySelectorAll('[data-pane]'));
    nav.prepend(tabs);
    tabs.onwheel = (e) => {
      if (tabs.scrollWidth > tabs.clientWidth && e.deltaY) {
        e.preventDefault();
        tabs.scrollLeft += e.deltaY;
      }
    };
    new MutationObserver(() => {
      tabs.querySelector('.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }).observe(tabs, { subtree: true, attributes: true, attributeFilter: ['class'] });
  }
  const saved = Array.isArray(options.components) ? options.components : [];
  options.components = [...new Set(saved.filter(isComponent))];
  $('addComponent').onclick = pickComponents;
  renderComponentTabs();
}

function renderComponentTabs() {
  const tabs = $('componentTabs');
  tabs.querySelectorAll('.componentTab').forEach((el) => el.remove());
  for (const pane of options.components) {
    const [name, glyph, label] = componentCatalog[pane];
    const button = document.createElement('button');
    button.dataset.pane = pane;
    button.className = 'componentTab';
    button.title = name + ' ' + label;
    button.classList.toggle('active', active?.pane === pane);
    button.innerHTML = icon(glyph) + name;
    tabs.append(button);
  }
}

function pickComponents() {
  const choices = Object.entries(componentCatalog).map(([pane, [name, glyph, label, , hint]]) => {
    const installed = options.components.includes(pane);
    return `<div class="componentChoice">
      <button type="button" data-${installed ? 'open' : 'pick'}="${pane}">${icon(glyph)}
        <span><b>${name} ${label}</b><small>${hint}</small></span></button>
      ${
        installed
          ? `<button type="button" data-remove="${pane}" title="从底栏移除，不删除数据">${icon('X')}移除</button>`
          : `<button type="button" data-add="${pane}">${icon('Plus')}添加</button>`
      }
    </div>`;
  });
  dialog(
    '添加组件',
    'LayoutGrid',
    choices.join('') + '<p class="dim">仅使用服务器上已有的工具，不会自动安装软件。</p>',
    null,
    null,
    null,
    'componentPicker',
  );
  $('cancel').textContent = '完成';
  modal.querySelector('.content').onclick = (e) => {
    const action = e.target.closest('button')?.dataset;
    if (!action) return;
    closeDialog();
    if (action.open) return showPane(action.open);
    const add = action.add || action.pick;
    if (add) options.components.push(add);
    else {
      options.components = options.components.filter((p) => p !== action.remove);
      for (const tab of sessions.values()) {
        if (tab.pane !== action.remove) continue;
        if (tab === active) showPane('files');
        else tab.pane = 'files';
      }
    }
    bridge('options', { options });
    renderComponentTabs();
    if (add) showPane(add);
  };
}

const toolActions = {
  start: ['启动', 'Play'],
  stop: ['停止', 'Square'],
  restart: ['重启', 'RotateCw'],
};
const toolStates = {
  online: '运行中',
  running: '运行中',
  paused: '已暂停',
  stopped: '已停止',
  exited: '已退出',
  created: '已创建',
  restarting: '重启中',
  launching: '启动中',
  stopping: '停止中',
  'waiting restart': '等待重启',
  errored: '异常',
  dead: '异常',
  removing: '移除中',
};
const toolRunning = (item) => ['online', 'running'].includes(item.state);
const toolColumns = {
  pm2: [
    ['id', 'ID'],
    ['name', '项目 / 脚本路径'],
    ['state', '状态'],
    ['pid', 'PID'],
    ['cpu', 'CPU'],
    ['rss', '内存'],
    ['restarts', '重启'],
    ['uptime', '运行时长'],
  ],
  docker: [
    ['name', '容器 / ID'],
    ['state', '状态'],
    ['image', '镜像'],
    ['ports', '端口映射'],
  ],
};

function componentState(s, tool) {
  s.toolViews ??= {};
  return (s.toolViews[tool] ??= {
    items: [],
    sort: { key: tool === 'pm2' ? 'id' : 'name', dir: 1 },
    query: '',
    filter: '',
    busy: '',
    error: '',
    updated: 0,
  });
}

function requestComponent(s, tool, action, item) {
  const view = componentState(s, tool);
  if (view.busy || s.phase !== 'ready') return;
  view.busy = action;
  view.error = '';
  renderComponent(s);
  send(s, { op: 'component', tool, action, target: item?.id ?? '', name: item?.name ?? '' });
}

function receiveComponent(s, m) {
  if (!Object.hasOwn(toolColumns, m.tool)) return;
  const view = componentState(s, m.tool);
  view.busy = '';
  if (m.ok) {
    view.items = m.items;
    view.updated = Date.now();
    view.error = '';
  } else {
    view.error = m.text || '操作失败，请检查工具是否已安装以及当前账号的权限';
  }
  const visible = s === active && componentCatalog[s.pane]?.[3] === m.tool;
  if (visible) renderComponent(s);
  if (m.action !== 'list' && (m.ok || !visible)) {
    const result = m.ok ? m.text || toolActions[m.action][0] + '操作已完成' : view.error;
    toast(s.profile.host + ' · ' + (m.tool === 'pm2' ? 'PM2' : 'Docker') + ' · ' + result);
  }
}

function componentRow(item, i, pm, disabled) {
  const state = Object.hasOwn(toolStates, item.state) ? toolStates[item.state] : item.state;
  const running = toolRunning(item);
  const dot = running ? 'ok' : ['errored', 'dead'].includes(item.state) ? 'off' : 'wait';
  const subtitle = pm ? item.image : item.id.slice(0, 12);
  const detail =
    pm && item.detail === 'cluster_mode'
      ? '集群模式'
      : pm && item.detail === 'fork_mode'
        ? '独立进程'
        : item.detail;
  const cell = (value) => `<span title="${esc(value)}"><span>${esc(value)}</span></span>`;
  const actions = running
    ? ['stop', 'restart']
    : ['exited', 'stopped', 'created', 'errored'].includes(item.state)
      ? ['start']
      : item.state === 'restarting'
        ? ['stop']
        : [];
  return `<div class="grid toolRow" data-index="${i}">
    ${pm ? cell(item.id) : ''}
    <span class="toolName" title="${esc(item.name + '\n' + (pm ? item.image : item.id))}">
      <b>${esc(item.name)}</b><small>${esc(subtitle)}</small>
    </span>
    <span class="toolName" title="${esc(item.state + ' · ' + item.detail)}">
      <span><i class="dot ${dot}"></i>${esc(state)}</span><small>${esc(detail)}</small>
    </span>
    ${
      pm
        ? cell(item.pid || '—') +
          cell(pct(item.cpu)) +
          cell(bytes(item.rss)) +
          cell(item.restarts) +
          cell(running ? formatTime(item.uptime) : '—')
        : cell(item.image) + cell(item.ports || '—')
    }
    <span class="toolActions">${
      actions
        .map((action) => {
          const [label, glyph] = toolActions[action];
          return `<button data-action="${action}" title="${label} ${esc(item.name)}" ${disabled ? 'disabled' : ''}>${icon(glyph)}${label}</button>`;
        })
        .join('') || '—'
    }</span>
  </div>`;
}

function confirmToolAction(s, tool, item, action) {
  const view = componentState(s, tool);
  if (!item || !Object.hasOwn(toolActions, action) || view.busy || view.error || s.phase !== 'ready')
    return;
  const label = toolActions[action][0];
  const title = label + (tool === 'pm2' ? ' PM2 项目' : ' Docker 容器');
  const { user, host, port } = s.profile;
  const target = user + '@' + host + ':' + port;
  const impact = action === 'start' ? '' : '\n\n正在处理的请求可能会中断。';
  confirmBox(
    title,
    `主机　${target}\n名称　${item.name}\nID　　${item.id}\n\n确认${label}此${tool === 'pm2' ? '项目' : '容器'}？${impact}`,
    label,
    () => {
      if (
        s !== active ||
        componentCatalog[s.pane]?.[3] !== tool ||
        s.phase !== 'ready' ||
        view.busy ||
        view.error ||
        !view.items.includes(item)
      )
        return toast('连接或列表已变更，请刷新后重试');
      requestComponent(s, tool, action, item);
    },
  );
  $('cancel').focus();
}

function componentToolbar(s, tool, view) {
  const [name, glyph, label] = componentCatalog[s.pane];
  const desk = $('componentDesk');
  desk.dataset.tool = tool;
  desk.dataset.session = String(s.id);
  desk.innerHTML = `<div class="tools">
    <b title="${esc(s.profile.user + '@' + s.profile.host)}">${icon(glyph)}${name} ${label}</b>
    <label class="filter">${icon('Search')}<input id="componentQuery" type="search" autocomplete="off" placeholder="${tool === 'pm2' ? '项目、ID、PID 或路径' : '容器、ID、镜像或端口'}"></label>
    <select id="componentFilter" aria-label="按运行状态筛选"><option value="">全部状态</option><option value="on">运行中</option><option value="off">未运行</option></select>
    <span id="componentInfo" class="push dim"></span>
    <button id="componentRefresh">${icon('RefreshCw')}刷新</button>
  </div><div id="componentAlert" role="status" hidden></div><div id="componentContent"></div>`;
  $('componentQuery').value = view.query;
  $('componentFilter').value = view.filter;
  $('componentQuery').oninput = $('componentFilter').onchange = () => {
    view.query = $('componentQuery').value;
    view.filter = $('componentFilter').value;
    renderComponent(s);
    $('componentContent').scrollTop = 0;
  };
  $('componentRefresh').onclick = () => requestComponent(s, tool, 'list');
  $('componentContent').onclick = (e) => {
    const button = e.target.closest('button');
    if (!button) return;
    if (button.dataset.sort) {
      changeSort(view.sort, button.dataset.sort);
      renderComponent(s);
      $('componentContent').scrollTop = 0;
    } else if (button.dataset.action) {
      const item = view.visible[button.closest('.toolRow').dataset.index];
      confirmToolAction(s, tool, item, button.dataset.action);
    }
  };
}

function renderComponent(s, reset = false) {
  if (s !== active || !isComponent(s.pane)) return;
  const [name, , , tool] = componentCatalog[s.pane];
  const pm = tool === 'pm2';
  const view = componentState(s, tool);
  const ready = s.phase === 'ready';
  const desk = $('componentDesk');
  if (desk.dataset.tool !== tool || desk.dataset.session !== String(s.id))
    componentToolbar(s, tool, view);
  // Only fetch when opened or explicitly refreshed. Monitoring frames never launch tool commands.
  if (
    ready &&
    !view.busy &&
    !view.error &&
    (!view.updated || (reset && Date.now() - view.updated > 15000))
  )
    return requestComponent(s, tool, 'list');

  const query = view.query.trim().toLowerCase();
  const rows = (view.visible = view.items
    .filter((item) => {
      if (view.filter && toolRunning(item) !== (view.filter === 'on')) return false;
      return (
        !query ||
        [item.id, item.name, item.image, pm ? item.pid : item.ports].some((value) =>
          String(value).toLowerCase().includes(query),
        )
      );
    })
    .sort(compare(view.sort)));
  const busyText = !view.busy
    ? ''
    : view.busy === 'list'
      ? '正在读取 ' + name + '…'
      : '正在' + toolActions[view.busy][0] + '…';
  const message = !ready ? (s.phase === 'closed' ? '连接已断开' : '等待连接') : view.error;
  const disabled = !!(message || view.busy);
  $('componentRefresh').disabled = !ready || !!view.busy;
  $('componentAlert').hidden = !message;
  $('componentAlert').textContent = message
    ? message + (view.updated ? ' · 下方为上次成功获取的数据' : '')
    : '';
  const time = view.updated ? ' · ' + new Date(view.updated).toTimeString().slice(0, 8) : '';
  $('componentInfo').textContent =
    (ready && busyText) ||
    (view.updated ? `${rows.length} / ${view.items.length} ${pm ? '个项目' : '个容器'}${time}` : '');
  const content = $('componentContent');
  const head = toolColumns[tool].map((col) => sortButton(col, view.sort)).join('');
  const fallback = message
    ? ''
    : busyText ||
      (view.items.length
        ? '没有符合条件的记录'
        : pm
          ? '当前账号下暂无 PM2 项目'
          : '当前 Docker 环境中暂无容器');
  content.innerHTML =
    `<div class="grid head">${head}<span class="toolActions">操作</span></div>` +
    rows.map((item, i) => componentRow(item, i, pm, disabled)).join('') +
    (!rows.length && fallback ? empty(fallback) : '');
  if (reset) content.scrollTop = 0;
}
