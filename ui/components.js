'use strict';
const componentCatalog = Object.create(null);
const loadedPlugins = new Map();
let pluginDirectory = '';
window.installLocalPlugin = (meta, css, install) => {
  if (loadedPlugins.has(meta.id)) return;
  const pane = 'extra-' + meta.tab;
  let api;
  try {
    install((handlers) => { api = handlers; }, meta.id);
    if (typeof api?.render !== 'function' || typeof api?.receive !== 'function') throw Error('missing handlers');
    const el = document.createElement('style');
    el.textContent = css;
    document.head.append(el);
    componentCatalog[pane] = [meta.name, meta.icon, meta.title, meta.id, meta.description];
    loadedPlugins.set(meta.id, api);
  } catch {
    toast(meta.name + ' 加载失败，请检查插件版本');
  }
};
function pluginDirectoryUpdated(m) {
  pluginDirectory = m.path || '';
  if (!m.interactive) return;
  if ($('componentPanel')) closeTerminalPanel();
  if (m.changed) {
    loadedPlugins.clear();
    for (const id of Object.keys(componentCatalog)) delete componentCatalog[id];
    for (const s of sessions.values()) {
      if (!s.pane.startsWith('extra-')) continue;
      if (s === active) showPane('files');
      else s.pane = 'files';
    }
    options.components = [];
    renderComponentTabs();
    toast('插件目录已更新，重启后生效');
    return;
  }
  initComponents();
  if (!modal.open && active && !options.lowLoad) pickComponents();
  else toast('已加载 ' + loadedPlugins.size + ' 个插件');
}
function receiveComponent(s,m) {
  loadedPlugins.get(m.tool)?.receive(s,m);
}
function renderComponent(s,reset=false) {
  if(options.lowLoad || !isComponent(s.pane))return;
  loadedPlugins.get(componentCatalog[s.pane][3])?.render(s,reset);
}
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
    button.innerHTML = icon(glyph) + esc(name);
    tabs.append(button);
  }
}

function pickComponents() {
  if ($('componentPanel')) return closeTerminalPanel();
  if (!active || modal.open || options.lowLoad) return;
  const trigger = $('addComponent');
  const panel = openTerminalPanel('componentPanel', '添加组件', trigger, [trigger]);
  const choices = Object.entries(componentCatalog).map(([pane, [name, glyph, label, , hint]]) => {
    const installed = options.components.includes(pane);
    return `<div class="componentChoice">
      <button type="button" data-${installed ? 'open' : 'pick'}="${pane}">${icon(glyph)}
        <span title="${esc(hint)}"><b>${esc(name)}</b> ${esc(label)}</span></button>
      ${
        installed
          ? `<button type="button" data-remove="${pane}" title="从底栏移除，不删除数据">${icon('X')}移除</button>`
          : `<button type="button" data-add="${pane}">${icon('Plus')}添加</button>`
      }
    </div>`;
  });
  panel.innerHTML = `<div class="panelHeading">
      ${icon('LayoutGrid')}<b>添加组件</b>
      <button type="button" class="push" id="closeComponents" title="收起" aria-label="收起组件列表">${icon('ChevronDown')}</button>
    </div>
    <div class="componentChoices">${choices.join('') || '<p class="dim">未加载插件</p>'}</div>
    <div class="pluginActions">
      <button type="button" id="choosePlugins" title="${esc(pluginDirectory || '选择插件目录')}">${icon('FolderOpen')}选择插件目录</button>
      ${pluginDirectory ? '<button type="button" class="push" id="removePlugins">断开目录</button>' : ''}
    </div>`;
  panel.onclick = (e) => {
    const button = e.target.closest('button');
    if (!button) return;
    const { id, dataset: action } = button;
    closeTerminalPanel(true);
    if (id === 'closeComponents') return;
    if (id === 'choosePlugins' || id === 'removePlugins') return bridge(id);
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
  $('closeComponents').focus({ preventScroll: true });
}

function componentState(s, tool) {
  s.toolViews ??= Object.create(null);
  return (s.toolViews[tool] ??= {
    items: [],
    sort: { key: 'name', dir: 1 },
    query: '',
    filter: '',
    busy: '',
    error: '',
    updated: 0,
  });
}
