'use strict';

function closeQuickPicker() {
  const picker = $('quickPicker');
  if (!picker) return;
  picker.remove();
  $('manage').setAttribute('aria-expanded', 'false');
  document.removeEventListener('pointerdown', dismissPickerOutside, true);
  window.removeEventListener('keydown', dismissPickerEscape, true);
}

function dismissPickerOutside(e) {
  if (e.target.closest('#quickPicker, #manage, #showMonitor, #sidebarSizer')) return;
  closeQuickPicker();
}

function dismissPickerEscape(e) {
  if (e.key !== 'Escape' || e.isComposing) return;
  e.preventDefault();
  e.stopPropagation();
  const previous = $('quickPicker').returnFocus;
  closeQuickPicker();
  if (previous?.isConnected) previous.focus({ preventScroll: true });
}

function showHosts() {
  const list = $('hosts');
  if (!list) return;
  const query = $('hostSearch').value.trim().toLowerCase();
  const rows = [];
  profiles.forEach((p, i) => {
    const host = p.host.includes(':') ? '[' + p.host + ']' : p.host;
    const address = p.port === 22 ? p.host : host + ':' + p.port;
    const name = p.name || p.host;
    if (query && ![name, p.host, address, p.user, p.port].join(' ').toLowerCase().includes(query))
      return;
    rows.push(
      `<button type="button" data-id="${i}" title="${esc(name + ' · ' + p.user + '@' + address)}">
        ${icon('Server')}<b>${esc(name)}</b><span>${esc(address)}</span><small>${esc(p.user)}</small>
      </button>`,
    );
  });
  list.innerHTML = rows.join('') ||
    `<p class="dim">${profiles.length ? '无匹配连接' : '暂无连接'}</p>`;
  list.scrollTop = 0;
}

function manager() {
  closeTerminalPanel();
  if ($('quickPicker')) return closeQuickPicker();
  const picker = document.createElement('section');
  picker.id = 'quickPicker';
  picker.returnFocus = document.activeElement;
  picker.setAttribute('aria-label', '服务器列表');
  picker.innerHTML = `<div class="pickerHead">
      <b>服务器列表</b>
      <button type="button" class="push" id="newHost" title="新建连接" aria-label="新建连接">${icon('Plus')}</button>
    </div>
    <label class="filter">${icon('Search')}<input type="search" id="hostSearch" autocomplete="off"
      placeholder="搜索名称、地址或账号" aria-label="搜索连接" spellcheck="false"></label>
    <div id="hosts"></div>`;
  $('manage').parentElement.append(picker);
  $('manage').setAttribute('aria-expanded', 'true');
  const search = $('hostSearch');
  const list = $('hosts');
  $('newHost').onclick = () => {
    closeQuickPicker();
    login();
  };
  search.oninput = showHosts;
  list.onclick = (e) => {
    const row = e.target.closest('[data-id]');
    const profile = row && profiles[row.dataset.id];
    if (!profile) return;
    closeQuickPicker();
    quickConnect(profile);
  };
  list.oncontextmenu = (e) => {
    e.preventDefault();
    const row = e.target.closest('[data-id]');
    const profile = row && profiles[row.dataset.id];
    if (!profile) return;
    closeQuickPicker();
    profileMenu(profile, { x: e.clientX, y: e.clientY });
  };
  picker.onkeydown = (e) => {
    if (e.isComposing) return;
    const first = list.querySelector('[data-id]');
    if (!first) return;
    if (e.key === 'Enter' && e.target === search) {
      e.preventDefault();
      first.click();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const row = e.target.closest('[data-id]');
      if (!row && e.target !== search) return;
      e.preventDefault();
      if (e.key === 'ArrowDown') (row ? row.nextElementSibling || search : first).focus();
      else (row ? row.previousElementSibling || search : list.lastElementChild).focus();
    }
  };
  showHosts();
  document.addEventListener('pointerdown', dismissPickerOutside, true);
  window.addEventListener('keydown', dismissPickerEscape, true);
  search.focus({ preventScroll: true });
}
