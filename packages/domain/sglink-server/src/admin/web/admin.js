/* SPDX-License-Identifier: AGPL-3.0-or-later */
/* SgLink admin console — plain ES5+ IIFE, no build step, no framework. */
(function () {
  'use strict';

  var PAGES = ['overview', 'resources', 'data', 'risk', 'announcements', 'settings', 'about'];
  var PAGE_TITLES = {
    overview: '运行概览',
    resources: '服务器资源',
    data: '数据管理',
    risk: '风控管理',
    announcements: '公告管理',
    settings: '设置',
    about: '关于'
  };
  var AUTO_REFRESH_PAGES = ['overview', 'resources', 'data', 'risk', 'announcements'];
  var PREFS_KEY = 'sglink.admin.prefs';
  var REFRESH_INTERVALS = [5, 10, 15, 30, 60];

  var state = {
    page: 'overview',
    session: null,
    loginEnabled: true,
    tokenConfigured: false,
    version: null,
    role: null,
    prefs: { refresh: false, interval: 15 },
    refreshTimer: null,
    uptime: null,
    overview: { filter: 'online', search: '', platform: '', version: '', sort: 'last_seen', order: 'desc', limit: 50, offset: 0 },
    dataTab: 'users',
    users: { search: '', limit: 50, offset: 0 },
    dataDevices: { search: '', online: '', platform: '', version: '', limit: 50, offset: 0 },
    sessions: { status: '', limit: 50, offset: 0 },
    announcements: { list: [], selectedId: null, editingNew: true, initialized: false, revision: null, status: 'draft', dirty: false }
  };

  // ------------------------------------------------------------------ helpers

  function $(id) {
    return document.getElementById(id);
  }

  function clear(node) {
    while (node && node.firstChild) {
      node.removeChild(node.firstChild);
    }
  }

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text !== undefined && text !== null) {
      node.textContent = text;
    }
    return node;
  }

  function setText(id, value) {
    var node = $(id);
    if (node) {
      node.textContent = value === null || value === undefined ? '' : String(value);
    }
  }

  function badge(text, className) {
    return el('span', 'badge ' + (className || ''), text);
  }

  function dash(value) {
    return value === null || value === undefined || value === '' ? '—' : String(value);
  }

  function pad2(value) {
    return value < 10 ? '0' + value : String(value);
  }

  function fmtNumber(value) {
    if (value === null || value === undefined || value === '' || isNaN(Number(value))) {
      return '—';
    }
    return Number(value).toLocaleString('zh-CN');
  }

  function fmtTime(seconds) {
    if (seconds === null || seconds === undefined || seconds === '' || !Number(seconds)) {
      return '—';
    }
    var date = new Date(Number(seconds) * 1000);
    if (isNaN(date.getTime())) {
      return '—';
    }
    return date.getFullYear() + '-' + pad2(date.getMonth() + 1) + '-' + pad2(date.getDate()) +
      ' ' + pad2(date.getHours()) + ':' + pad2(date.getMinutes()) + ':' + pad2(date.getSeconds());
  }

  function fmtClock(date) {
    return pad2(date.getHours()) + ':' + pad2(date.getMinutes()) + ':' + pad2(date.getSeconds());
  }

  function fmtDuration(seconds) {
    if (seconds === null || seconds === undefined || seconds === '' || isNaN(Number(seconds))) {
      return '—';
    }
    var total = Math.max(0, Math.floor(Number(seconds)));
    var days = Math.floor(total / 86400);
    total %= 86400;
    var hours = Math.floor(total / 3600);
    total %= 3600;
    var minutes = Math.floor(total / 60);
    var secs = total % 60;
    var parts = [];
    if (days) {
      parts.push(days + ' 天');
    }
    if (hours) {
      parts.push(hours + ' 小时');
    }
    if (minutes) {
      parts.push(minutes + ' 分');
    }
    if (!days && !hours) {
      parts.push(secs + ' 秒');
    }
    return parts.join(' ');
  }

  function fmtMinutes(seconds) {
    if (seconds === null || seconds === undefined || isNaN(Number(seconds))) {
      return '—';
    }
    var minutes = Number(seconds) / 60;
    if (minutes >= 60) {
      return (minutes / 60).toFixed(minutes % 60 === 0 ? 0 : 1) + ' 小时';
    }
    return Math.round(minutes) + ' 分钟';
  }

  function fmtBytes(bytes) {
    if (bytes === null || bytes === undefined || bytes === '') {
      return '—';
    }
    var value = Number(bytes);
    if (!isFinite(value)) {
      return '—';
    }
    var units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    var index = 0;
    while (value >= 1024 && index < units.length - 1) {
      value /= 1024;
      index += 1;
    }
    return (index === 0 ? value.toFixed(0) : value.toFixed(2)) + ' ' + units[index];
  }

  function fmtRate(bitsPerSecond) {
    if (bitsPerSecond === null || bitsPerSecond === undefined || bitsPerSecond === '') {
      return '—';
    }
    var value = Number(bitsPerSecond);
    if (!isFinite(value)) {
      return '—';
    }
    if (value >= 1e9) {
      return (value / 1e9).toFixed(2) + ' Gbps';
    }
    if (value >= 1e6) {
      return (value / 1e6).toFixed(2) + ' Mbps';
    }
    if (value >= 1e3) {
      return (value / 1e3).toFixed(1) + ' Kbps';
    }
    return value.toFixed(0) + ' bps';
  }

  function fmtPercent(value) {
    if (value === null || value === undefined || value === '') {
      return '—';
    }
    var number = Number(value);
    return isFinite(number) ? number.toFixed(1) + '%' : '—';
  }

  function fmtBool(value, yes, no) {
    return value ? (yes || '是') : (no || '否');
  }

  function kvRow(label, value) {
    var row = el('div');
    row.appendChild(el('span', '', label));
    if (value instanceof Node) {
      row.appendChild(value);
    } else {
      row.appendChild(el('strong', '', dash(value)));
    }
    return row;
  }

  function setKv(id, rows) {
    var node = $(id);
    if (!node) {
      return;
    }
    clear(node);
    rows.forEach(function (pair) {
      node.appendChild(kvRow(pair[0], pair[1]));
    });
  }

  function setList(id, items, emptyText) {
    var node = $(id);
    if (!node) {
      return;
    }
    clear(node);
    if (!items.length) {
      if (emptyText) {
        node.appendChild(el('li', 'muted', emptyText));
      }
      return;
    }
    items.forEach(function (item) {
      node.appendChild(el('li', '', item));
    });
  }

  function emptyTableRow(body, colspan, text) {
    clear(body);
    var row = el('tr');
    var cell = el('td', 'empty', text);
    cell.colSpan = colspan;
    row.appendChild(cell);
    body.appendChild(row);
  }

  function pageInfo(total, offset, limit) {
    if (!total) {
      return '共 0 条';
    }
    var from = Math.min(offset + 1, total);
    var to = Math.min(offset + limit, total);
    return '第 ' + from + '–' + to + ' 条 / 共 ' + fmtNumber(total) + ' 条';
  }

  function setPager(prefix, total, offset, limit) {
    var info = $(prefix + '-info');
    if (info) {
      info.textContent = pageInfo(total, offset, limit);
    }
    var prev = $(prefix + '-prev');
    var next = $(prefix + '-next');
    if (prev) {
      prev.disabled = offset <= 0;
    }
    if (next) {
      next.disabled = offset + limit >= total;
    }
  }

  function debounce(key, fn) {
    clearTimeout(debounce.timers[key]);
    debounce.timers[key] = setTimeout(fn, 300);
  }
  debounce.timers = {};

  // ---------------------------------------------------------------------- API

  function api(method, path, body, options) {
    options = options || {};
    var headers = { Accept: 'application/json' };
    var init = {
      method: method,
      credentials: 'same-origin',
      cache: 'no-store',
      headers: headers
    };
    if (typeof AbortSignal !== 'undefined' && AbortSignal.timeout) {
      init.signal = AbortSignal.timeout(15000);
    }
    if (body !== undefined && body !== null) {
      headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(body);
      if (state.session && state.session.authMethod === 'session' && state.session.csrf) {
        headers['X-SGLINK-CSRF'] = state.session.csrf;
      }
    }
    return fetch(path, init).then(function (response) {
      return response.text().then(function (text) {
        var payload = null;
        try {
          payload = text ? JSON.parse(text) : null;
        } catch (ignore) {
          payload = null;
        }
        if (!response.ok || !payload || payload.ok !== true) {
          var error = new Error((payload && (payload.message || payload.error)) || ('HTTP ' + response.status));
          error.status = response.status;
          error.code = payload && payload.error;
          error.payload = payload;
          if (response.status === 401 && options.authRedirect !== false) {
            onUnauthorized();
          }
          throw error;
        }
        return payload;
      });
    });
  }

  function onUnauthorized() {
    if (!state.session) {
      return;
    }
    showLogin('会话已过期或尚未登录，请重新登录。', {
      login_enabled: state.loginEnabled,
      token_configured: state.tokenConfigured
    });
  }

  // ----------------------------------------------------------- views / routing

  function pageFromPath(pathname) {
    var path = pathname.replace(/\/+$/, '');
    if (path === '' || path === '/' || path === '/admin' || path === '/admin/index.html') {
      return 'overview';
    }
    var match = /^\/admin\/([a-z0-9-]+)$/.exec(path);
    if (match) {
      if (match[1] === 'login') {
        return 'login';
      }
      if (PAGES.indexOf(match[1]) >= 0) {
        return match[1];
      }
    }
    return 'overview';
  }

  function showBootView(id) {
    ['loading-view', 'fatal-view', 'login-view', 'dashboard-view'].forEach(function (view) {
      var node = $(view);
      if (node) {
        node.hidden = view !== id;
      }
    });
  }

  function showFatal(message) {
    setText('fatal-message', message || '未知错误');
    showBootView('fatal-view');
  }

  function applyPage(page) {
    setText('page-title', PAGE_TITLES[page] || '运行概览');
    Array.prototype.forEach.call(document.querySelectorAll('#dashboard-view .page'), function (section) {
      section.hidden = section.getAttribute('data-page') !== page;
    });
    Array.prototype.forEach.call(document.querySelectorAll('#sidebar-nav a[data-page-link]'), function (link) {
      if (link.getAttribute('data-page-link') === page) {
        link.setAttribute('aria-current', 'page');
      } else {
        link.removeAttribute('aria-current');
      }
    });
  }

  function showLogin(message, payload) {
    state.session = null;
    stopAutoRefresh();
    showBootView('login-view');
    $('sidebar-nav').hidden = true;
    $('refresh-button').hidden = true;
    $('logout-button').hidden = true;
    $('session-user').hidden = true;
    setText('page-title', '管理员登录');
    setRefreshStatus('', false);
    var loginEnabled = !(payload && payload.login_enabled === false);
    state.loginEnabled = loginEnabled;
    $('login-username').disabled = !loginEnabled;
    $('login-password').disabled = !loginEnabled;
    $('login-submit').disabled = !loginEnabled;
    $('login-error').textContent = message || '';
    var hint = '账号密码由服务端环境变量 SGLINK_ADMIN_USERNAME / SGLINK_ADMIN_PASSWORD 配置。脚本与 CI 请直接使用 Bearer token 调用 /api/admin/*。';
    if (!loginEnabled) {
      hint = '账号密码登录未启用：请同时设置 SGLINK_ADMIN_USERNAME 与 SGLINK_ADMIN_PASSWORD 并重启服务端；脚本与 CI 仍可使用 Bearer token 调用 /api/admin/*。';
    } else if (payload && payload.token_configured === false) {
      hint = '当前只启用了账号密码登录；如需脚本访问，可设置 SGLINK_ADMIN_TOKEN 并重启服务端。';
    }
    $('login-hint').textContent = hint;
    if (loginEnabled) {
      setTimeout(function () {
        $('login-username').focus();
      }, 0);
    }
  }

  function showDashboard() {
    showBootView('dashboard-view');
    $('sidebar-nav').hidden = false;
    $('refresh-button').hidden = false;
    $('logout-button').hidden = false;
    var user = $('session-user');
    user.hidden = false;
    user.textContent = state.session && state.session.authMethod === 'session'
      ? '管理员：' + (state.session.username || 'admin')
      : 'Bearer 认证';
    if (state.page === 'login') {
      state.page = 'overview';
      history.replaceState(null, '', '/admin/overview');
    }
    applyPage(state.page);
    refreshCurrentPage();
    startAutoRefresh();
  }

  function exposeRuntime(payload) {
    if (!payload) {
      return;
    }
    if (payload.server_version) {
      state.version = payload.server_version;
    }
    if (payload.role) {
      state.role = payload.role;
    }
    if (state.version) {
      setText('sidebar-version', 'SgLink Server · v' + state.version);
    }
  }

  function setRefreshStatus(text, isError) {
    var node = $('refresh-status');
    node.textContent = text || '';
    if (isError) {
      node.classList.add('error');
    } else {
      node.classList.remove('error');
    }
  }

  function refreshCurrentPage() {
    if (!state.session) {
      return Promise.resolve();
    }
    var loader = PAGE_LOADERS[state.page];
    if (!loader) {
      return Promise.resolve();
    }
    var button = $('refresh-button');
    if (button) {
      button.disabled = true;
    }
    setRefreshStatus('正在刷新…', false);
    return loader().then(function () {
      setRefreshStatus('最近刷新：' + fmtClock(new Date()), false);
    }).catch(function (error) {
      if (error && error.status === 401) {
        return;
      }
      setRefreshStatus('刷新失败：' + (error && error.message ? error.message : '未知错误'), true);
    }).then(function () {
      if (button) {
        button.disabled = false;
      }
    });
  }

  function startAutoRefresh() {
    stopAutoRefresh();
    if (!state.prefs.refresh || !state.session || AUTO_REFRESH_PAGES.indexOf(state.page) < 0) {
      return;
    }
    state.refreshTimer = setInterval(function () {
      if (document.visibilityState === 'visible' && state.session) {
        refreshCurrentPage();
      }
    }, state.prefs.interval * 1000);
  }

  function stopAutoRefresh() {
    if (state.refreshTimer) {
      clearInterval(state.refreshTimer);
      state.refreshTimer = null;
    }
  }

  // --------------------------------------------------------------- uptime tick

  function setUptime(seconds) {
    if (seconds === null || seconds === undefined || isNaN(Number(seconds))) {
      state.uptime = null;
      return;
    }
    state.uptime = { base: Number(seconds), at: Date.now() };
    var node = $('ov-uptime');
    if (node) {
      node.textContent = fmtDuration(Number(seconds));
    }
  }

  function tickUptime() {
    if (!state.uptime) {
      return;
    }
    var seconds = state.uptime.base + Math.floor((Date.now() - state.uptime.at) / 1000);
    var node = $('ov-uptime');
    if (node && !node.closest('[hidden]')) {
      node.textContent = fmtDuration(seconds);
    }
  }

  // ------------------------------------------------------------------- prefs

  function loadPrefs() {
    var refresh = false;
    var interval = 15;
    try {
      var raw = window.localStorage.getItem(PREFS_KEY);
      if (raw) {
        var parsed = JSON.parse(raw);
        refresh = parsed.refresh === true;
        var value = Number(parsed.interval);
        if (REFRESH_INTERVALS.indexOf(value) >= 0) {
          interval = value;
        }
      }
    } catch (ignore) {
      // localStorage can be unavailable (private mode); fall back to defaults.
    }
    state.prefs = { refresh: refresh, interval: interval };
  }

  function savePrefs() {
    try {
      window.localStorage.setItem(PREFS_KEY, JSON.stringify(state.prefs));
    } catch (ignore) {
      // Preferences are optional; ignore storage failures.
    }
  }

  function applyPrefsToControls() {
    $('pref-refresh').checked = state.prefs.refresh;
    $('pref-interval').value = String(state.prefs.interval);
  }

  // ------------------------------------------------------------------- login

  function doLogin(event) {
    event.preventDefault();
    var username = $('login-username').value.trim();
    var password = $('login-password').value;
    if (!username || !password) {
      $('login-error').textContent = '请输入用户名和密码。';
      return;
    }
    var submit = $('login-submit');
    submit.disabled = true;
    $('login-error').textContent = '';
    api('POST', '/api/admin/login', { username: username, password: password }, { authRedirect: false })
      .then(function (payload) {
        state.session = {
          authMethod: 'session',
          username: payload.username,
          csrf: payload.csrf_token,
          expiresAt: payload.expires_at
        };
        state.loginEnabled = true;
        $('login-password').value = '';
        // A second GET fills in version/role for the about & sidebar blocks.
        return api('GET', '/api/admin/session', null, { authRedirect: false }).then(function (sessionPayload) {
          exposeRuntime(sessionPayload);
          if (state.page === 'login') {
            state.page = 'overview';
            history.replaceState(null, '', '/admin/overview');
          }
          showDashboard();
        });
      })
      .catch(function (error) {
        submit.disabled = false;
        if (error.status === 429) {
          var retry = (error.payload && error.payload.retry_after) || 0;
          $('login-error').textContent = '登录失败次数过多，请在 ' + retry + ' 秒后重试。';
        } else if (error.status === 401) {
          $('login-error').textContent = '用户名或密码错误。';
        } else {
          $('login-error').textContent = error.message || '登录失败。';
        }
      });
  }

  function doLogout() {
    api('POST', '/api/admin/logout', {}).catch(function () {
      // Even if the session already expired, reset the local view.
    }).then(function () {
      state.session = null;
      $('login-password').value = '';
      history.replaceState(null, '', '/admin/login');
      showLogin('', { login_enabled: state.loginEnabled, token_configured: state.tokenConfigured });
    });
  }

  // ----------------------------------------------------------------- overview

  function overviewQuery() {
    var view = state.overview;
    var params = new URLSearchParams();
    params.set('device_filter', view.filter);
    if (view.search) {
      params.set('device_search', view.search);
    }
    if (view.platform) {
      params.set('device_platform', view.platform);
    }
    if (view.version) {
      params.set('device_version', view.version);
    }
    params.set('device_sort', view.sort);
    params.set('device_order', view.order);
    params.set('device_limit', String(view.limit));
    params.set('device_offset', String(view.offset));
    return params.toString();
  }

  function syncSelect(id, values, selected) {
    var select = $(id);
    var list = (values || []).slice();
    if (selected && list.indexOf(selected) < 0) {
      list.push(selected);
    }
    clear(select);
    var all = el('option', '', '全部');
    all.value = '';
    select.appendChild(all);
    list.forEach(function (value) {
      var option = el('option', '', value);
      option.value = value;
      select.appendChild(option);
    });
    select.value = selected || '';
  }

  function loadOverview() {
    return api('GET', '/api/admin/overview?' + overviewQuery()).then(renderOverview);
  }

  function renderOverview(payload) {
    var stats = payload.stats;
    var onlineAvailable = stats.signal_available === true;
    exposeRuntime({ server_version: stats.server_version, role: stats.role });

    setText('ov-online-devices', onlineAvailable && stats.online_devices !== null && stats.online_devices !== undefined
      ? fmtNumber(stats.online_devices) : '—');
    setText('ov-online-connections', onlineAvailable
      ? '在线连接 ' + fmtNumber(stats.online_connections)
      : '此进程未接入信令状态（需 --role all）');
    var relay = stats.relay_sessions;
    setText('ov-relay', relay ? fmtNumber(relay.current) : '—');
    setText('ov-relay-sub', relay ? (relay.max > 0 ? '上限 ' + fmtNumber(relay.max) : '未设上限') : '中继未启用');
    setText('ov-users', fmtNumber(stats.users));
    setText('ov-users-sub', '今日新增 ' + fmtNumber(stats.today_new_users) + '（UTC 日）');
    setText('ov-devices', fmtNumber(stats.devices));
    setText('ov-devices-sub', '今日新增 ' + fmtNumber(stats.today_new_devices) + '（UTC 日）');
    setText('ov-account-sessions', fmtNumber(stats.active_account_sessions));
    setUptime(stats.uptime_secs);
    setText('ov-version-info', 'v' + stats.server_version + ' · 角色 ' + stats.role);

    var signalNote = $('ov-signal-note');
    signalNote.hidden = onlineAvailable;
    if (!onlineAvailable) {
      signalNote.textContent = '此进程未接入信令状态（--role admin / web）：在线设备、在线连接与中继负载不可见；请用 --role all 让信令与管理台在同一进程。';
    }

    setText('ov-count-online', fmtNumber(payload.device_counts.online));
    setText('ov-count-offline', fmtNumber(payload.device_counts.offline));
    setText('ov-count-all', fmtNumber(payload.device_counts.all));

    Array.prototype.forEach.call($('ov-filter').querySelectorAll('button[data-filter]'), function (button) {
      button.setAttribute('aria-pressed', button.getAttribute('data-filter') === state.overview.filter ? 'true' : 'false');
    });
    syncSelect('ov-platform', payload.device_client_filters.platforms, state.overview.platform);
    syncSelect('ov-version', payload.device_client_filters.versions, state.overview.version);
    $('ov-sort').value = state.overview.sort;
    $('ov-order').setAttribute('data-order', state.overview.order);
    $('ov-order').textContent = state.overview.order === 'asc' ? '升序 ↑' : '降序 ↓';

    var body = $('ov-devices-body');
    clear(body);
    if (!payload.devices.length) {
      emptyTableRow(body, 7, '没有匹配的设备');
    } else {
      payload.devices.forEach(function (device) {
        var row = el('tr');

        var deviceCell = el('td');
        var deviceWrap = el('div', 'cell-device');
        deviceWrap.appendChild(el('span', 'mono', device.device_id));
        var bits = [];
        if (device.name) {
          bits.push(device.name);
        }
        if (device.platform) {
          bits.push(device.platform);
        }
        if (device.app_version) {
          bits.push('v' + device.app_version);
        }
        deviceWrap.appendChild(el('small', 'muted', bits.length ? bits.join(' · ') : '未登记设备'));
        deviceCell.appendChild(deviceWrap);
        row.appendChild(deviceCell);

        var statusCell = el('td');
        if (!onlineAvailable) {
          statusCell.appendChild(badge('未知', 'muted'));
        } else {
          statusCell.appendChild(badge(device.online ? '在线' : '离线', device.online ? 'on' : 'off'));
        }
        row.appendChild(statusCell);

        var ownerCell = el('td');
        var ownerWrap = el('div', 'cell-owner');
        if (device.owner_username) {
          ownerWrap.appendChild(el('span', '', device.owner_username));
          ownerWrap.appendChild(el('small', 'muted', device.owner_email || ''));
        } else {
          ownerWrap.appendChild(el('span', 'muted', '—'));
          ownerWrap.appendChild(el('small', 'muted', '未登记'));
        }
        ownerCell.appendChild(ownerWrap);
        row.appendChild(ownerCell);

        row.appendChild(el('td', '', onlineAvailable ? fmtNumber(device.connections) : '—'));
        row.appendChild(el('td', '', '—'));
        row.appendChild(el('td', '', fmtTime(device.last_seen_at)));

        var detailCell = el('td');
        var toggle = el('button', 'btn link', '详情');
        toggle.type = 'button';
        toggle.setAttribute('data-detail', '1');
        toggle.setAttribute('aria-expanded', 'false');
        detailCell.appendChild(toggle);
        row.appendChild(detailCell);
        body.appendChild(row);

        var detailRow = el('tr', 'detail-row');
        detailRow.hidden = true;
        var detailInner = el('td');
        detailInner.colSpan = 7;
        detailInner.appendChild(setKvNode([
          ['设备 ID', device.device_id],
          ['名称', device.name || '—'],
          ['平台', device.platform || '—'],
          ['客户端版本', device.app_version || '—'],
          ['用户 ID', device.user_id !== null && device.user_id !== undefined ? String(device.user_id) : '—'],
          ['归属账号', device.owner_username || '—'],
          ['邮箱', device.owner_email || '—'],
          ['连接数', onlineAvailable ? String(device.connections) : '—'],
          ['登记时间', fmtTime(device.created_at)],
          ['最后更新', fmtTime(device.updated_at)],
          ['最近活跃', fmtTime(device.last_seen_at)]
        ]));
        detailRow.appendChild(detailInner);
        body.appendChild(detailRow);
      });
    }

    var page = payload.devices_page;
    var from = page.total === 0 ? 0 : Math.min(page.offset + 1, page.total);
    var to = Math.min(page.offset + page.limit, page.total);
    setText('ov-page-info', page.total ? '第 ' + from + '–' + to + ' 条 / 共 ' + fmtNumber(page.total) + ' 条' : '共 0 条');
    $('ov-prev').disabled = page.offset <= 0;
    $('ov-next').disabled = page.offset + page.limit >= page.total;

    var relayText = relay
      ? '当前中继会话 ' + relay.current + ' 个' + (relay.max > 0 ? '（上限 ' + relay.max + '）' : '')
      : '中继未启用';
    setText('ov-session-note', 'SgLink 的 P2P / LAN 直连不经过服务器，暂不可见；' + relayText + '。');
    setText('ov-relay-note', relay ? '仅中继可见：' + relay.current + ' 个中继会话' : '—');
  }

  function setKvNode(rows) {
    var node = el('div', 'kv detail-kv');
    rows.forEach(function (pair) {
      node.appendChild(kvRow(pair[0], pair[1]));
    });
    return node;
  }

  // ---------------------------------------------------------------- resources

  function loadResources() {
    return api('GET', '/api/admin/resources').then(renderResources);
  }

  function renderResources(payload) {
    $('rs-unsupported').hidden = payload.supported === true;
    $('rs-signal').hidden = payload.signal_available === true;

    var cpuValue = typeof payload.cpu_percent === 'number' ? payload.cpu_percent : null;
    setText('rs-cpu', fmtPercent(cpuValue));
    $('rs-cpu-bar').hidden = cpuValue === null;
    $('rs-cpu-bar').value = cpuValue === null ? 0 : cpuValue;
    setText('rs-proc-cpu', fmtPercent(payload.process_cpu_percent));

    var total = payload.memory_total_bytes;
    var available = payload.memory_available_bytes;
    var hasMemory = typeof total === 'number' && total > 0 && typeof available === 'number';
    setText('rs-memory', hasMemory ? fmtBytes(available) + ' 可用 / ' + fmtBytes(total) : '—');
    var memoryPercent = 0;
    if (hasMemory) {
      memoryPercent = Math.max(0, Math.min(100, (total - available) / total * 100));
    }
    $('rs-memory-bar').hidden = !hasMemory;
    $('rs-memory-bar').value = memoryPercent;
    setText('rs-memory-sub', hasMemory ? '可用 / 总量（已用 ' + memoryPercent.toFixed(1) + '%）' : '可用 / 总量');
    setText('rs-rss', fmtBytes(payload.process_rss_bytes));

    setText('rs-network', '↓ ' + fmtRate(payload.network_rx_bps) + ' · ↑ ' + fmtRate(payload.network_tx_bps));
    setText('rs-rx', fmtRate(payload.network_rx_bps));
    setText('rs-tx', fmtRate(payload.network_tx_bps));
    setText('rs-interface', dash(payload.interface));

    setText('rs-connections', payload.connections === null || payload.connections === undefined ? '—' : fmtNumber(payload.connections));
    var connBar = $('rs-connections-bar');
    connBar.hidden = !(payload.connections !== null && payload.connections !== undefined && payload.connection_limit);
    connBar.value = 0;
    setText('rs-connections-sub', '当前连接 / 上限：' + (payload.connection_limit ? fmtNumber(payload.connection_limit) : '未设'));
    setText('rs-fd', payload.fd_open === null || payload.fd_open === undefined ? '—' : fmtNumber(payload.fd_open));
    setText('rs-fd-limit', payload.fd_limit === null || payload.fd_limit === undefined ? '—' : fmtNumber(payload.fd_limit));

    var relay = payload.relay_sessions;
    setKv('rs-info', [
      ['中继会话', relay ? (relay.current + ' / ' + (relay.max > 0 ? relay.max : '不限')) : '—'],
      ['信令连接上限', payload.connection_limit ? String(payload.connection_limit) : '未设'],
      ['运行时长', fmtDuration(payload.uptime_secs)],
      ['进程角色', payload.role],
      ['采样平台', payload.platform],
      ['采样时间', fmtTime(payload.sampled_at)]
    ]);
    setUptime(payload.uptime_secs);
  }

  // --------------------------------------------------------------------- data

  function loadData() {
    var tasks = [
      api('GET', '/api/admin/stats').then(renderDataSummary),
      loadDataTab(state.dataTab),
      api('GET', '/api/admin/audit?limit=20').then(function (payload) {
        renderAudit(payload.audit || []);
      })
    ];
    return Promise.all(tasks);
  }

  function renderDataSummary(payload) {
    setText('data-users', fmtNumber(payload.users));
    setText('data-devices', fmtNumber(payload.devices));
    setText('data-online', payload.online_connections === null || payload.online_connections === undefined ? '—' : fmtNumber(payload.online_devices));
    setText('data-sessions', fmtNumber(payload.active_sessions));
  }

  function loadDataTab(tab) {
    if (tab === 'users') {
      return loadUsersTab();
    }
    if (tab === 'devices') {
      return loadDevicesTab();
    }
    if (tab === 'sessions') {
      return loadSessionsTab();
    }
    return Promise.resolve();
  }

  function renderAudit(list) {
    var body = $('audit-body');
    clear(body);
    if (!list.length) {
      emptyTableRow(body, 5, '暂无审计记录');
      return;
    }
    list.forEach(function (item) {
      var row = el('tr');
      row.appendChild(el('td', '', fmtTime(item.ts)));
      row.appendChild(el('td', '', item.admin));
      row.appendChild(el('td', 'mono', item.action));
      row.appendChild(el('td', 'mono', item.target));
      row.appendChild(el('td', '', (item.detail || '—') + (item.request_ref ? '（请求 ' + item.request_ref + '）' : '')));
      body.appendChild(row);
    });
  }

  function loadUsersTab() {
    var query = state.users;
    var params = new URLSearchParams();
    if (query.search) {
      params.set('search', query.search);
    }
    params.set('limit', String(query.limit));
    params.set('offset', String(query.offset));
    return api('GET', '/api/admin/users?' + params.toString()).then(function (payload) {
      var body = $('du-body');
      clear(body);
      var users = payload.users || [];
      if (!users.length) {
        emptyTableRow(body, 6, '没有匹配的用户');
      } else {
        users.forEach(function (user) {
          var row = el('tr');
          row.appendChild(el('td', '', String(user.id)));
          row.appendChild(el('td', '', user.email));
          row.appendChild(el('td', '', user.username));
          row.appendChild(el('td', '', fmtNumber(user.device_count)));
          row.appendChild(el('td', '', fmtNumber(user.active_sessions)));
          row.appendChild(el('td', '', fmtTime(user.created_at)));
          body.appendChild(row);
        });
      }
      setPager('du', payload.total || 0, query.offset, query.limit);
    });
  }

  function loadDevicesTab() {
    var query = state.dataDevices;
    var params = new URLSearchParams();
    if (query.search) {
      params.set('search', query.search);
    }
    if (query.online) {
      params.set('online', query.online);
    }
    if (query.platform) {
      params.set('platform', query.platform);
    }
    if (query.version) {
      params.set('version', query.version);
    }
    params.set('limit', String(query.limit));
    params.set('offset', String(query.offset));
    return api('GET', '/api/admin/devices?' + params.toString()).then(function (payload) {
      var body = $('dd-body');
      clear(body);
      var devices = payload.devices || [];
      if (!devices.length) {
        emptyTableRow(body, 7, '没有匹配的登记设备');
      } else {
        devices.forEach(function (device) {
          var row = el('tr');
          row.appendChild(el('td', 'mono', device.device_id));
          row.appendChild(el('td', '', device.name));
          row.appendChild(el('td', '', device.platform || '—'));
          row.appendChild(el('td', '', device.app_version || '—'));
          var owner = el('td');
          var ownerWrap = el('div', 'cell-owner');
          ownerWrap.appendChild(el('span', '', device.username));
          ownerWrap.appendChild(el('small', 'muted', device.email));
          owner.appendChild(ownerWrap);
          row.appendChild(owner);
          var online = el('td');
          online.appendChild(badge(device.online ? '在线' : '离线', device.online ? 'on' : 'off'));
          row.appendChild(online);
          row.appendChild(el('td', '', fmtTime(device.last_seen_at)));
          body.appendChild(row);
        });
      }
      setPager('dd', payload.total || 0, query.offset, query.limit);
    });
  }

  function loadSessionsTab() {
    var query = state.sessions;
    var params = new URLSearchParams();
    if (query.status) {
      params.set('status', query.status);
    }
    params.set('limit', String(query.limit));
    params.set('offset', String(query.offset));
    return api('GET', '/api/admin/sessions?' + params.toString()).then(function (payload) {
      var body = $('ds-body');
      clear(body);
      var sessions = payload.sessions || [];
      var now = payload.now || 0;
      if (!sessions.length) {
        emptyTableRow(body, 7, '没有匹配的账号会话');
      } else {
        sessions.forEach(function (session) {
          var active = session.expires_at > now;
          var row = el('tr');
          row.appendChild(el('td', '', String(session.user_id)));
          row.appendChild(el('td', '', session.username));
          row.appendChild(el('td', '', session.email));
          row.appendChild(el('td', '', fmtTime(session.created_at)));
          row.appendChild(el('td', '', fmtTime(session.last_used_at)));
          row.appendChild(el('td', '', fmtTime(session.expires_at)));
          var status = el('td');
          status.appendChild(badge(active ? '有效' : '已过期', active ? 'on' : 'off'));
          row.appendChild(status);
          body.appendChild(row);
        });
      }
      setPager('ds', payload.total || 0, query.offset, query.limit);
    });
  }

  function ddataError(message) {
    $('ddata-error').textContent = message || '';
  }

  function renderDeviceDataResult(payload) {
    $('ddata-result').hidden = false;
    var summary = payload.data || payload.summary || null;
    var rows = [];
    if (summary) {
      rows.push(['设备 ID', summary.device_id]);
      rows.push(['查询时间', fmtTime(summary.queried_at)]);
      rows.push(['已登记', summary.found ? '是' : '否']);
      rows.push(['在线', summary.online ? '是（' + summary.connections + ' 个连接）' : '否']);
      rows.push(['登记条数', String((summary.registrations || []).length)]);
      if (payload.exported_at) {
        rows.push(['导出时间', fmtTime(payload.exported_at)]);
      }
      if (payload.request_ref) {
        rows.push(['请求编号', payload.request_ref]);
      }
    } else {
      if (payload.scope) {
        rows.push(['清理范围', payload.scope === 'history_and_identity' ? '历史 + 身份' : '仅历史']);
      }
      if (payload.removed_devices !== undefined) {
        rows.push(['移除登记记录', fmtNumber(payload.removed_devices)]);
      }
      if (payload.note) {
        rows.push(['说明', payload.note]);
      }
    }
    setKv('ddata-summary', rows);
    setText('ddata-json', JSON.stringify(payload, null, 2));
  }

  function downloadJson(filename, payload) {
    try {
      var blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' });
      var url = URL.createObjectURL(blob);
      var link = document.createElement('a');
      link.href = url;
      link.download = filename;
      document.body.appendChild(link);
      link.click();
      document.body.removeChild(link);
      setTimeout(function () {
        URL.revokeObjectURL(url);
      }, 1000);
    } catch (ignore) {
      // The payload is also printed on the page when a download is blocked.
    }
  }

  function runDeviceDataRequest(kind) {
    ddataError('');
    var deviceId = $('ddata-device').value.trim();
    if (!deviceId) {
      ddataError('请填写设备 ID。');
      $('ddata-device').focus();
      return;
    }
    var body = { device_id: deviceId };
    var requestRef = $('ddata-ref').value.trim();
    if (requestRef) {
      body.request_ref = requestRef;
    }
    var password = $('ddata-password').value;
    if (password) {
      body.admin_password = password;
    }
    var request;
    if (kind === 'query') {
      request = api('POST', '/api/admin/device-data/query', body);
    } else if (kind === 'export') {
      if (!$('ddata-verified').checked) {
        ddataError('导出前请勾选「我已人工核验该数据请求」。');
        return;
      }
      body.human_verified = true;
      request = api('POST', '/api/admin/device-data/export', body);
    } else {
      var scope = $('ddata-scope').value;
      var confirmId = $('ddata-confirm').value.trim();
      if (!confirmId) {
        ddataError('请在确认框中再次输入设备 ID。');
        return;
      }
      if (confirmId !== deviceId) {
        ddataError('确认框中的设备 ID 与上方不一致。');
        return;
      }
      if (!window.confirm('确定清理设备 ' + deviceId + ' 的数据吗？该操作不可撤销。')) {
        return;
      }
      body.scope = scope;
      body.confirm_device_id = confirmId;
      request = api('POST', '/api/admin/device-data/cleanup', body);
    }
    request.then(function (payload) {
      renderDeviceDataResult(payload);
      if (kind === 'export') {
        var stamp = new Date().toISOString().replace(/[:.]/g, '-');
        var safeId = deviceId.replace(/[^A-Za-z0-9._-]/g, '_');
        downloadJson('sglink-device-' + safeId + '-' + stamp + '.json', payload);
      }
      if (kind === 'cleanup') {
        refreshCurrentPage();
      }
    }).catch(function (error) {
      if (error.code === 'reauth_required') {
        ddataError('此操作需要再次输入管理员密码。');
      } else if (error.code === 'invalid_admin_password') {
        ddataError('管理员密码不正确。');
      } else if (error.code === 'device_online') {
        ddataError('设备当前在线，请先断开该设备的连接再清理。');
      } else {
        ddataError(error.message || '请求失败。');
      }
    });
  }

  // --------------------------------------------------------------------- risk

  function loadRisk() {
    return api('GET', '/api/admin/risk').then(renderRisk);
  }

  function renderRisk(payload) {
    var rules = payload.rules || [];
    var now = payload.now || 0;
    var active = 0;
    rules.forEach(function (rule) {
      if (!rule.expires_at || rule.expires_at > now) {
        active += 1;
      }
    });
    setText('rk-total', fmtNumber(rules.length));
    setText('rk-active', fmtNumber(active));
    var protection = payload.login_protection || {};
    setText('rk-failures', fmtNumber(protection.failures_in_window));
    setText('rk-failures-sub', '统计窗口 ' + fmtMinutes(protection.window_secs));
    setText('rk-locked', fmtNumber(protection.locked_ips));
    setText('rk-locked-sub', '单 IP ' + protection.per_ip_limit + ' 次 / 全站 ' + protection.global_limit + ' 次');
    setText('rk-updated', '数据时间 ' + fmtTime(now));
    setText('rk-login-info', '同一来源 IP 在 ' + fmtMinutes(protection.window_secs) +
      ' 内失败 ' + protection.per_ip_limit + ' 次，或全站失败 ' + protection.global_limit +
      ' 次后，登录请求返回 429 并冷却。窗口内当前失败 ' + protection.failures_in_window +
      ' 次，已锁定 ' + protection.locked_ips + ' 个来源 IP。');
    setText('rk-turn-info', 'POST /api/turn-credentials 每来源 IP 每分钟最多 ' +
      payload.turn_rate_limit_per_min + ' 次（超出返回 429 + Retry-After）。');

    var body = $('rk-body');
    clear(body);
    if (!rules.length) {
      emptyTableRow(body, 7, '暂无设备限制规则');
      return;
    }
    rules.forEach(function (rule) {
      var isActive = !rule.expires_at || rule.expires_at > now;
      var row = el('tr');
      row.appendChild(el('td', 'mono', rule.target));
      var status = el('td');
      status.appendChild(badge(isActive ? '生效中' : '已过期', isActive ? 'warn' : 'off'));
      row.appendChild(status);
      row.appendChild(el('td', '', rule.expires_at ? fmtTime(rule.expires_at) : '永久'));
      row.appendChild(el('td', '', rule.reason || '—'));
      row.appendChild(el('td', '', rule.created_by || '—'));
      row.appendChild(el('td', '', fmtTime(rule.created_at)));
      var op = el('td');
      var button = el('button', 'btn link', '解除');
      button.type = 'button';
      button.setAttribute('data-clear', rule.target);
      op.appendChild(button);
      row.appendChild(op);
      body.appendChild(row);
    });
  }

  function submitRiskForm(event) {
    event.preventDefault();
    $('rk-error').textContent = '';
    var target = $('rk-target').value.trim();
    if (!target) {
      $('rk-error').textContent = '请填写设备 ID。';
      $('rk-target').focus();
      return;
    }
    var body = {
      action: 'restrict',
      scope: 'device',
      target: target,
      duration_seconds: Number($('rk-duration').value)
    };
    var reason = $('rk-reason').value.trim();
    if (reason) {
      body.reason = reason;
    }
    var submit = $('rk-add-submit');
    submit.disabled = true;
    api('POST', '/api/admin/risk', body).then(function () {
      $('rk-target').value = '';
      $('rk-reason').value = '';
      return loadRisk();
    }).catch(function (error) {
      $('rk-error').textContent = '添加失败：' + (error.message || '未知错误');
    }).then(function () {
      submit.disabled = false;
    });
  }

  // ------------------------------------------------------------ announcements

  function findAnnouncement(id) {
    var list = state.announcements.list;
    for (var i = 0; i < list.length; i += 1) {
      if (list[i].id === id) {
        return list[i];
      }
    }
    return null;
  }

  function renderAnnouncementList() {
    var listNode = $('an-list');
    clear(listNode);
    var list = state.announcements.list;
    if (!list.length) {
      listNode.appendChild(el('p', 'empty', '还没有公告，点击「新建公告」开始。'));
      return;
    }
    list.forEach(function (item) {
      var button = el('button', 'announcement-item');
      button.type = 'button';
      button.setAttribute('data-id', String(item.id));
      button.setAttribute('aria-pressed', state.announcements.selectedId === item.id ? 'true' : 'false');
      button.appendChild(el('span', 'announcement-item-title', item.title));
      button.appendChild(el('small', '', (item.status === 'published' ? '已发布' : '草稿') +
        ' · 修订 ' + item.revision + ' · 更新于 ' + fmtTime(item.updated_at)));
      listNode.appendChild(button);
    });
  }

  function fillAnnouncementEditor(item) {
    var ann = state.announcements;
    ann.selectedId = item.id;
    ann.editingNew = false;
    ann.revision = item.revision;
    ann.status = item.status;
    ann.dirty = false;
    $('an-title').value = item.title;
    $('an-body').value = item.body;
    setText('an-editor-title', '编辑公告 #' + item.id);
    var stateBadge = $('an-state-badge');
    stateBadge.textContent = item.status === 'published' ? '已发布' : '草稿';
    stateBadge.className = 'badge ' + (item.status === 'published' ? 'on' : 'muted');
    $('an-save').textContent = '保存修改';
    $('an-unpublish').disabled = item.status !== 'published';
    $('an-delete').disabled = false;
    setText('an-meta', '修订 ' + item.revision + ' · 创建 ' + fmtTime(item.created_at) +
      ' · 更新 ' + fmtTime(item.updated_at) +
      (item.published_at ? ' · 发布 ' + fmtTime(item.published_at) : ''));
    $('an-error').textContent = '';
    renderAnnouncementList();
  }

  function startNewAnnouncement() {
    var ann = state.announcements;
    ann.selectedId = null;
    ann.editingNew = true;
    ann.revision = null;
    ann.status = 'draft';
    ann.dirty = false;
    $('an-title').value = '';
    $('an-body').value = '';
    setText('an-editor-title', '新建公告');
    var stateBadge = $('an-state-badge');
    stateBadge.textContent = '草稿';
    stateBadge.className = 'badge muted';
    $('an-save').textContent = '保存草稿';
    $('an-unpublish').disabled = true;
    $('an-delete').disabled = true;
    $('an-meta').textContent = '';
    $('an-error').textContent = '';
    renderAnnouncementList();
  }

  function loadAnnouncements() {
    return api('GET', '/api/admin/announcements').then(function (payload) {
      var ann = state.announcements;
      ann.list = payload.announcements || [];
      renderAnnouncementList();
      if (!ann.initialized) {
        ann.initialized = true;
        if (ann.list.length) {
          fillAnnouncementEditor(ann.list[0]);
        }
        return;
      }
      if (ann.selectedId !== null) {
        var current = findAnnouncement(ann.selectedId);
        if (current) {
          if (!ann.dirty) {
            fillAnnouncementEditor(current);
          }
        } else {
          startNewAnnouncement();
        }
      } else if (!ann.dirty) {
        // A "new announcement" draft being typed must not be overwritten.
        $('an-unpublish').disabled = true;
        $('an-delete').disabled = true;
      }
    });
  }

  function submitAnnouncement(kind, statusOverride) {
    var ann = state.announcements;
    $('an-error').textContent = '';
    if (kind === 'delete') {
      if (ann.selectedId === null) {
        return;
      }
      if (!window.confirm('确定删除这条公告吗？该操作不可撤销。')) {
        return;
      }
    }
    var title = $('an-title').value.trim();
    var bodyText = $('an-body').value;
    var payload;
    if (kind === 'delete') {
      payload = { action: 'delete', id: ann.selectedId, revision: ann.revision };
    } else if (ann.editingNew) {
      if (!title) {
        $('an-error').textContent = '请填写公告标题。';
        $('an-title').focus();
        return;
      }
      payload = { action: 'create', title: title, body: bodyText, status: statusOverride || 'draft' };
    } else {
      if (!title) {
        $('an-error').textContent = '请填写公告标题。';
        $('an-title').focus();
        return;
      }
      payload = {
        action: 'update',
        id: ann.selectedId,
        revision: ann.revision,
        title: title,
        body: bodyText,
        status: statusOverride || ann.status
      };
    }
    api('POST', '/api/admin/announcements', payload).then(function (result) {
      ann.dirty = false;
      if (kind === 'delete') {
        startNewAnnouncement();
        return loadAnnouncements();
      }
      return loadAnnouncements().then(function () {
        if (result.announcement) {
          var saved = findAnnouncement(result.announcement.id);
          if (saved) {
            fillAnnouncementEditor(saved);
          }
        }
      });
    }).catch(function (error) {
      if (error.code === 'stale_announcement') {
        ann.dirty = false;
        $('an-error').textContent = '公告已被其他管理员修改（当前修订 ' +
          (error.payload && error.payload.current_revision) + '），已刷新列表，请重新编辑。';
        loadAnnouncements().then(function () {
          var current = findAnnouncement(ann.selectedId);
          if (current) {
            fillAnnouncementEditor(current);
          }
        });
      } else {
        $('an-error').textContent = '保存失败：' + (error.message || '未知错误');
      }
    });
  }

  // ----------------------------------------------------------------- settings

  function loadSettings() {
    return api('GET', '/api/admin/settings').then(renderSettings);
  }

  function renderSettings(payload) {
    exposeRuntime({ server_version: payload.server.version, role: payload.server.role });
    setKv('set-server', [
      ['服务端版本', 'v' + payload.server.version],
      ['进程角色', payload.server.role],
      ['运行时长', fmtDuration(payload.server.uptime_secs)],
      ['旧版 WS /relay 中继', payload.server.legacy_relay ? '已启用' : '已关闭'],
      ['旧版中继令牌有效期', payload.server.relay_token_ttl_secs + ' 秒'],
      ['中继配对超时', payload.server.relay_pair_timeout_secs + ' 秒'],
      ['用户登录会话有效期', fmtDuration(payload.server.account_session_ttl_secs)]
    ]);
    setKv('set-admin', [
      ['Bearer token（SGLINK_ADMIN_TOKEN）', payload.admin.token_configured ? '已配置' : '未配置'],
      ['账号密码登录', payload.admin.password_login_enabled ? '已启用' : '未启用'],
      ['管理会话有效期', fmtDuration(payload.admin.session_ttl_secs)],
      ['登录失败阈值', '单 IP ' + payload.admin.login_limit_per_ip + ' 次 / 全站 ' +
        payload.admin.login_limit_global + ' 次 / ' + fmtMinutes(payload.admin.login_window_secs)]
    ]);
    setKv('set-turn', [
      ['凭据签发', payload.turn.configured ? '已启用（secret 已配置）' : '未启用（未配置 secret）'],
      ['TURN URL 数量', String((payload.turn.urls || []).length)],
      ['凭据有效期', fmtDuration(payload.turn.ttl_secs)],
      ['限速', payload.turn.rate_limit_per_min + ' 次 / 分钟 / IP']
    ]);
    setList('set-turn-endpoints', payload.turn.endpoints || [], '（没有可对外公布的端点）');
    setList('set-turn-urls', payload.turn.urls || [], '（未配置）');
    var warnings = payload.turn.warnings || [];
    $('set-turn-warnings-title').hidden = warnings.length === 0;
    setList('set-turn-warnings', warnings, '');
    var relayRows = [['原生 mxpyrd 中继', payload.relay.enabled ? '已启用' : '未启用']];
    if (payload.relay.sessions) {
      relayRows.push(['中继会话', payload.relay.sessions.current + ' / ' +
        (payload.relay.sessions.max > 0 ? payload.relay.sessions.max : '不限')]);
    }
    setKv('set-relay', relayRows);
    setText('set-sources-note', payload.sources_note || '');
    setUptime(payload.server.uptime_secs);
  }

  // -------------------------------------------------------------------- about

  function loadAbout() {
    var version = state.version || '—';
    setText('about-version', 'v' + version + ' · 角色 ' + (state.role || '—'));
    var rows = [
      ['服务端版本', 'v' + version],
      ['进程角色', state.role || '—'],
      ['运行时长', state.uptime
        ? fmtDuration(state.uptime.base + Math.floor((Date.now() - state.uptime.at) / 1000))
        : '—'],
      ['浏览器会话', state.session && state.session.authMethod === 'session'
        ? ('账号密码（' + (state.session.username || 'admin') + '）')
        : 'Bearer token'],
      ['管理台地址', location.origin + '/admin/overview']
    ];
    setKv('about-runtime', rows);
    return Promise.resolve();
  }

  // ------------------------------------------------------------------ events

  var PAGE_LOADERS = {
    overview: loadOverview,
    resources: loadResources,
    data: loadData,
    risk: loadRisk,
    announcements: loadAnnouncements,
    settings: loadSettings,
    about: loadAbout
  };

  function bindEvents() {
    $('login-form').addEventListener('submit', doLogin);
    $('logout-button').addEventListener('click', doLogout);
    $('refresh-button').addEventListener('click', function () {
      refreshCurrentPage();
    });

    // ---- overview
    $('ov-filter').addEventListener('click', function (event) {
      var button = event.target.closest('button[data-filter]');
      if (!button) {
        return;
      }
      state.overview.filter = button.getAttribute('data-filter');
      state.overview.offset = 0;
      refreshCurrentPage();
    });
    $('ov-search').addEventListener('input', function () {
      debounce('ov-search', function () {
        state.overview.search = $('ov-search').value.trim();
        state.overview.offset = 0;
        refreshCurrentPage();
      });
    });
    ['ov-platform', 'ov-version'].forEach(function (id) {
      $(id).addEventListener('change', function () {
        if (id === 'ov-platform') {
          state.overview.platform = $('ov-platform').value;
        } else {
          state.overview.version = $('ov-version').value;
        }
        state.overview.offset = 0;
        refreshCurrentPage();
      });
    });
    $('ov-sort').addEventListener('change', function () {
      state.overview.sort = $('ov-sort').value;
      state.overview.offset = 0;
      refreshCurrentPage();
    });
    $('ov-order').addEventListener('click', function () {
      state.overview.order = state.overview.order === 'asc' ? 'desc' : 'asc';
      state.overview.offset = 0;
      refreshCurrentPage();
    });
    $('ov-page-size').addEventListener('change', function () {
      state.overview.limit = Number($('ov-page-size').value) || 50;
      state.overview.offset = 0;
      refreshCurrentPage();
    });
    $('ov-prev').addEventListener('click', function () {
      state.overview.offset = Math.max(0, state.overview.offset - state.overview.limit);
      refreshCurrentPage();
    });
    $('ov-next').addEventListener('click', function () {
      state.overview.offset += state.overview.limit;
      refreshCurrentPage();
    });
    $('ov-devices-body').addEventListener('click', function (event) {
      var button = event.target.closest('button[data-detail]');
      if (!button) {
        return;
      }
      var row = button.closest('tr');
      var detail = row ? row.nextElementSibling : null;
      if (detail && detail.classList.contains('detail-row')) {
        detail.hidden = !detail.hidden;
        button.setAttribute('aria-expanded', detail.hidden ? 'false' : 'true');
        button.textContent = detail.hidden ? '详情' : '收起';
      }
    });

    // ---- data tabs
    $('data-tabs').addEventListener('click', function (event) {
      var button = event.target.closest('button[data-tab]');
      if (!button) {
        return;
      }
      state.dataTab = button.getAttribute('data-tab');
      Array.prototype.forEach.call($('data-tabs').querySelectorAll('button[data-tab]'), function (tab) {
        tab.setAttribute('aria-selected', tab === button ? 'true' : 'false');
      });
      Array.prototype.forEach.call(document.querySelectorAll('[data-tab-panel]'), function (panel) {
        panel.hidden = panel.getAttribute('data-tab-panel') !== state.dataTab;
      });
      refreshCurrentPage();
    });

    // users tab
    $('du-search').addEventListener('input', function () {
      debounce('du-search', function () {
        state.users.search = $('du-search').value.trim();
        state.users.offset = 0;
        refreshCurrentPage();
      });
    });
    $('du-prev').addEventListener('click', function () {
      state.users.offset = Math.max(0, state.users.offset - state.users.limit);
      refreshCurrentPage();
    });
    $('du-next').addEventListener('click', function () {
      state.users.offset += state.users.limit;
      refreshCurrentPage();
    });

    // devices tab
    $('dd-search').addEventListener('input', function () {
      debounce('dd-search', function () {
        state.dataDevices.search = $('dd-search').value.trim();
        state.dataDevices.offset = 0;
        refreshCurrentPage();
      });
    });
    $('dd-online').addEventListener('change', function () {
      state.dataDevices.online = $('dd-online').value;
      state.dataDevices.offset = 0;
      refreshCurrentPage();
    });
    ['dd-platform', 'dd-version'].forEach(function (id) {
      $(id).addEventListener('input', function () {
        debounce(id, function () {
          state.dataDevices[id === 'dd-platform' ? 'platform' : 'version'] = $(id).value.trim();
          state.dataDevices.offset = 0;
          refreshCurrentPage();
        });
      });
    });
    $('dd-prev').addEventListener('click', function () {
      state.dataDevices.offset = Math.max(0, state.dataDevices.offset - state.dataDevices.limit);
      refreshCurrentPage();
    });
    $('dd-next').addEventListener('click', function () {
      state.dataDevices.offset += state.dataDevices.limit;
      refreshCurrentPage();
    });

    // sessions tab
    $('ds-status').addEventListener('change', function () {
      state.sessions.status = $('ds-status').value;
      state.sessions.offset = 0;
      refreshCurrentPage();
    });
    $('ds-prev').addEventListener('click', function () {
      state.sessions.offset = Math.max(0, state.sessions.offset - state.sessions.limit);
      refreshCurrentPage();
    });
    $('ds-next').addEventListener('click', function () {
      state.sessions.offset += state.sessions.limit;
      refreshCurrentPage();
    });

    // device-data request tab
    $('ddata-query').addEventListener('click', function () {
      runDeviceDataRequest('query');
    });
    $('ddata-export').addEventListener('click', function () {
      runDeviceDataRequest('export');
    });
    $('ddata-cleanup').addEventListener('click', function () {
      runDeviceDataRequest('cleanup');
    });

    // ---- risk
    $('rk-add-form').addEventListener('submit', submitRiskForm);
    $('rk-body').addEventListener('click', function (event) {
      var button = event.target.closest('button[data-clear]');
      if (!button) {
        return;
      }
      var target = button.getAttribute('data-clear');
      if (!window.confirm('解除设备 ' + target + ' 的限制？')) {
        return;
      }
      button.disabled = true;
      $('rk-error').textContent = '';
      api('POST', '/api/admin/risk', { action: 'clear', scope: 'device', target: target })
        .then(function () {
          return loadRisk();
        })
        .catch(function (error) {
          $('rk-error').textContent = '解除失败：' + (error.message || '未知错误');
          button.disabled = false;
        });
    });

    // ---- announcements
    $('an-new').addEventListener('click', startNewAnnouncement);
    $('an-list').addEventListener('click', function (event) {
      var button = event.target.closest('button[data-id]');
      if (!button) {
        return;
      }
      var id = Number(button.getAttribute('data-id'));
      var item = findAnnouncement(id);
      if (item) {
        fillAnnouncementEditor(item);
      }
    });
    ['an-title', 'an-body'].forEach(function (id) {
      $(id).addEventListener('input', function () {
        state.announcements.dirty = true;
      });
    });
    $('an-save').addEventListener('click', function () {
      if (state.announcements.editingNew) {
        submitAnnouncement('create', 'draft');
      } else {
        submitAnnouncement('update', state.announcements.status);
      }
    });
    $('an-publish').addEventListener('click', function () {
      if (state.announcements.editingNew) {
        submitAnnouncement('create', 'published');
      } else {
        submitAnnouncement('update', 'published');
      }
    });
    $('an-unpublish').addEventListener('click', function () {
      if (!state.announcements.editingNew) {
        submitAnnouncement('update', 'draft');
      }
    });
    $('an-delete').addEventListener('click', function () {
      submitAnnouncement('delete');
    });

    // ---- settings prefs
    $('pref-refresh').addEventListener('change', function () {
      state.prefs.refresh = $('pref-refresh').checked;
      savePrefs();
      startAutoRefresh();
    });
    $('pref-interval').addEventListener('change', function () {
      var value = Number($('pref-interval').value);
      if (REFRESH_INTERVALS.indexOf(value) >= 0) {
        state.prefs.interval = value;
      }
      savePrefs();
      startAutoRefresh();
    });
  }

  // -------------------------------------------------------------------- boot

  function init() {
    state.page = pageFromPath(location.pathname);
    loadPrefs();
    applyPrefsToControls();
    bindEvents();
    showBootView('loading-view');
    setInterval(tickUptime, 1000);

    api('GET', '/api/admin/session', null, { authRedirect: false }).then(function (payload) {
      state.loginEnabled = payload.login_enabled !== false;
      state.tokenConfigured = payload.token_configured === true;
      if (payload.auth_method === 'session') {
        state.session = {
          authMethod: 'session',
          username: payload.username,
          csrf: payload.csrf_token,
          expiresAt: payload.expires_at
        };
      } else if (payload.auth_method === 'bearer') {
        state.session = { authMethod: 'bearer', username: null, csrf: null, expiresAt: null };
      } else {
        state.session = null;
      }
      exposeRuntime(payload);
      if (!state.session) {
        showLogin('', payload);
        return;
      }
      if (state.page === 'login') {
        state.page = 'overview';
        history.replaceState(null, '', '/admin/overview');
      }
      showDashboard();
    }).catch(function (error) {
      var payload = error.payload || {};
      state.loginEnabled = payload.login_enabled !== false;
      state.tokenConfigured = payload.token_configured === true;
      if (error.status === 401) {
        exposeRuntime(payload);
        showLogin('', payload);
      } else if (error.status === 503) {
        exposeRuntime(payload);
        showLogin(error.message || '管理 API 未启用。', payload);
      } else {
        showFatal(error.message || '无法连接管理 API，请确认服务端正在运行。');
      }
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
