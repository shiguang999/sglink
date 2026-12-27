// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTML pages for the admin listener (9588) and the real web client listener
//! (9589), plus their `/health` endpoints.
//!
//! The 9588 page is a small, dependency-free admin console: one inline script
//! asks the operator for the admin token and fetches `/api/admin/stats`,
//! `/api/admin/users` and `/api/admin/devices` with `Authorization: Bearer`.
//! The page itself carries no data, so it is served without auth; every API
//! response behind it is token-protected. No external CDNs or fonts are used.
//!
//! The 9589 listener serves the static SgLink web client from `apps/web-v7/`
//! (`index.html`, `app.js`, `styles.css`, `favicon.svg`). The files are pure
//! static (no build step) and compiled into the binary with `include_str!`, so
//! running the server binary needs no extra files at runtime. The page talks
//! to the 9585 API/WS on the same host; `signal.rs` adds CORS headers for
//! `/api/*` so the cross-origin (9589 -> 9585) browser requests are allowed.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde_json::Value;

use crate::admin;
use crate::health_json;
use crate::state::AppState;

const ADMIN_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SgLink 管理台</title>
<style>
:root { color-scheme: dark; }
* { box-sizing: border-box; }
body { margin: 0; background: #0b1220; color: #e2e8f0; font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif; }
header { display: flex; flex-wrap: wrap; align-items: baseline; gap: 0.75rem; padding: 1.25rem 1.5rem; border-bottom: 1px solid #1f2a3d; }
header h1 { margin: 0; font-size: 1.35rem; }
header .sub { color: #94a3b8; font-size: 0.85rem; }
main { max-width: 78rem; margin: 0 auto; padding: 1.25rem 1.5rem 2.5rem; }
section { background: #111c2e; border: 1px solid #1f2a3d; border-radius: 0.75rem; padding: 1rem 1.25rem; margin-bottom: 1rem; }
.auth { display: flex; flex-wrap: wrap; align-items: center; gap: 0.6rem; }
.auth label { font-weight: 600; }
.auth input { flex: 1 1 18rem; min-width: 12rem; padding: 0.55rem 0.7rem; background: #0b1220; color: #e2e8f0; border: 1px solid #334155; border-radius: 0.45rem; font: inherit; }
button { padding: 0.55rem 0.9rem; border: 1px solid #334155; border-radius: 0.45rem; background: #1e293b; color: #e2e8f0; font: inherit; cursor: pointer; }
button:hover { background: #293548; }
button:disabled { opacity: 0.55; cursor: wait; }
.status { min-height: 1.4rem; margin: 0.55rem 0 0; font-size: 0.88rem; color: #94a3b8; }
.status.error { color: #fca5a5; }
.status.ok { color: #86efac; }
.status.idle { color: #a5b4fc; }
.cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr)); gap: 0.75rem; margin-bottom: 1rem; }
.card { background: #111c2e; border: 1px solid #1f2a3d; border-radius: 0.75rem; padding: 0.9rem 1rem; }
.card .label { color: #94a3b8; font-size: 0.82rem; }
.card .value { font-size: 1.9rem; font-weight: 650; margin-top: 0.2rem; font-variant-numeric: tabular-nums; }
.section-head { display: flex; align-items: baseline; justify-content: space-between; gap: 0.75rem; margin-bottom: 0.65rem; }
.section-head h2 { margin: 0; font-size: 1.05rem; }
.section-head .count { color: #94a3b8; font-size: 0.82rem; }
.table-wrap { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: 0.88rem; }
th, td { text-align: left; padding: 0.5rem 0.6rem; border-bottom: 1px solid #1f2a3d; white-space: nowrap; }
th { color: #94a3b8; font-weight: 600; }
tr:last-child td { border-bottom: none; }
td.empty { color: #64748b; text-align: center; }
.badge { display: inline-block; padding: 0.1rem 0.45rem; border-radius: 999px; font-size: 0.78rem; }
.badge.on { background: #123b27; color: #86efac; }
.badge.off { background: #243044; color: #94a3b8; }
footer { color: #64748b; font-size: 0.8rem; margin-top: 1.25rem; line-height: 1.7; }
code { background: #0b1220; padding: 0.08rem 0.3rem; border-radius: 0.25rem; }
@media (max-width: 40rem) { main { padding: 0.9rem; } header { padding: 0.9rem; } }
</style>
</head>
<body>
<header>
<h1>SgLink 管理台</h1>
<span class="sub">9588/TCP · 用户 · 设备 · 在线状态</span>
</header>
<main>
<section>
<div class="auth">
<label for="admin-token">Admin Token</label>
<input id="admin-token" type="password" autocomplete="off" spellcheck="false" placeholder="SGLINK_ADMIN_TOKEN">
<button id="connect-button" type="button">连接</button>
<button id="refresh-button" type="button" disabled>刷新</button>
</div>
<p id="status" class="status idle" role="status" aria-live="polite">输入 <code>SGLINK_ADMIN_TOKEN</code> 后点击「连接」。</p>
<noscript><p>此管理台需要启用 JavaScript 才能读取 <code>/api/admin/*</code>。</p></noscript>
</section>

<div id="dashboard" hidden>
<div class="cards">
<div class="card"><div class="label">用户数</div><div class="value" id="stat-users">—</div></div>
<div class="card"><div class="label">设备数</div><div class="value" id="stat-devices">—</div></div>
<div class="card"><div class="label">在线设备数</div><div class="value" id="stat-online">—</div></div>
<div class="card"><div class="label">活跃会话</div><div class="value" id="stat-sessions">—</div></div>
</div>

<section>
<div class="section-head"><h2>用户</h2><span class="count" id="users-count"></span></div>
<div class="table-wrap">
<table>
<thead><tr><th>ID</th><th>邮箱</th><th>用户名</th><th>设备数</th><th>活跃会话</th><th>注册时间</th></tr></thead>
<tbody id="users-body"></tbody>
</table>
</div>
</section>

<section>
<div class="section-head"><h2>设备</h2><span class="count" id="devices-count"></span></div>
<div class="table-wrap">
<table>
<thead><tr><th>设备 ID</th><th>名称</th><th>平台</th><th>版本</th><th>所属用户</th><th>在线</th><th>最近活跃</th></tr></thead>
<tbody id="devices-body"></tbody>
</table>
</div>
</section>
</div>

<footer>
数据来自 <code>GET /api/admin/stats</code>、<code>/api/admin/users</code>、<code>/api/admin/devices</code>，页面不保存 token。
在线设备数反映本进程信令 WebSocket 的在线设备；未配置 <code>SGLINK_ADMIN_TOKEN</code> 时管理 API 返回 <code>503 admin_disabled</code>。
</footer>
</main>
<script>
(function () {
  'use strict';
  var token = '';
  var dashboard = document.getElementById('dashboard');

  function byId(id) { return document.getElementById(id); }
  function setStatus(text, kind) {
    var node = byId('status');
    node.textContent = text;
    node.className = 'status ' + (kind || '');
  }
  function setBusy(busy) {
    byId('connect-button').disabled = busy;
    byId('refresh-button').disabled = busy || !token;
  }
  function formatTime(seconds) {
    if (!seconds) { return '—'; }
    var date = new Date(seconds * 1000);
    if (isNaN(date.getTime())) { return '—'; }
    return date.toLocaleString();
  }
  function clear(node) {
    while (node.firstChild) { node.removeChild(node.firstChild); }
  }
  function addCell(row, value) {
    var cell = document.createElement('td');
    cell.textContent = (value === null || value === undefined || value === '') ? '—' : String(value);
    row.appendChild(cell);
    return cell;
  }
  function addBadge(row, online) {
    var cell = document.createElement('td');
    var badge = document.createElement('span');
    badge.className = 'badge ' + (online ? 'on' : 'off');
    badge.textContent = online ? '在线' : '离线';
    cell.appendChild(badge);
    row.appendChild(cell);
  }
  function emptyRow(body, columns, text) {
    var row = document.createElement('tr');
    var cell = document.createElement('td');
    cell.colSpan = columns;
    cell.className = 'empty';
    cell.textContent = text;
    row.appendChild(cell);
    body.appendChild(row);
  }
  function renderStats(stats) {
    byId('stat-users').textContent = String(stats.users);
    byId('stat-devices').textContent = String(stats.devices);
    byId('stat-online').textContent = String(stats.online_devices);
    byId('stat-sessions').textContent = String(stats.active_sessions);
  }
  function renderUsers(users) {
    var body = byId('users-body');
    clear(body);
    byId('users-count').textContent = '共 ' + users.length + ' 个';
    if (!users.length) { emptyRow(body, 6, '暂无用户'); return; }
    users.forEach(function (user) {
      var row = document.createElement('tr');
      addCell(row, user.id);
      addCell(row, user.email);
      addCell(row, user.username);
      addCell(row, user.device_count);
      addCell(row, user.active_sessions);
      addCell(row, formatTime(user.created_at));
      body.appendChild(row);
    });
  }
  function renderDevices(devices) {
    var body = byId('devices-body');
    clear(body);
    byId('devices-count').textContent = '共 ' + devices.length + ' 台';
    if (!devices.length) { emptyRow(body, 7, '暂无设备'); return; }
    devices.forEach(function (device) {
      var row = document.createElement('tr');
      addCell(row, device.device_id);
      addCell(row, device.name);
      addCell(row, device.platform);
      addCell(row, device.app_version);
      addCell(row, device.username + ' <' + device.email + '>');
      addBadge(row, device.online);
      addCell(row, formatTime(device.last_seen_at));
      body.appendChild(row);
    });
  }
  function request(path) {
    return fetch(path, {
      headers: { 'Authorization': 'Bearer ' + token, 'Accept': 'application/json' },
      cache: 'no-store'
    }).then(function (response) {
      return response.text().then(function (text) {
        var payload = null;
        try { payload = JSON.parse(text); } catch (ignore) { payload = null; }
        if (!response.ok || !payload || payload.ok !== true) {
          var message = (payload && (payload.message || payload.error)) || ('HTTP ' + response.status);
          var error = new Error(message);
          error.status = response.status;
          throw error;
        }
        return payload;
      });
    });
  }
  function refresh() {
    if (!token) { setStatus('请输入 admin token。', 'error'); return; }
    setBusy(true);
    setStatus('正在加载…', 'idle');
    Promise.all([
      request('/api/admin/stats'),
      request('/api/admin/users'),
      request('/api/admin/devices')
    ]).then(function (results) {
      renderStats(results[0]);
      renderUsers(results[1].users || []);
      renderDevices(results[2].devices || []);
      dashboard.hidden = false;
      setStatus('已刷新 ' + new Date().toLocaleTimeString(), 'ok');
    }).catch(function (error) {
      dashboard.hidden = true;
      if (error.status === 401) {
        setStatus('认证失败：' + error.message, 'error');
      } else if (error.status === 503) {
        setStatus('管理 API 未启用：' + error.message, 'error');
      } else {
        setStatus('加载失败：' + error.message, 'error');
      }
    }).then(function () {
      setBusy(false);
    });
  }
  function connect() {
    token = byId('admin-token').value.trim();
    if (!token) {
      setStatus('请输入 admin token。', 'error');
      byId('admin-token').focus();
      return;
    }
    refresh();
  }
  byId('connect-button').addEventListener('click', connect);
  byId('refresh-button').addEventListener('click', refresh);
  byId('admin-token').addEventListener('keydown', function (event) {
    if (event.key === 'Enter') { connect(); }
  });
})();
</script>
</body>
</html>
"##;

/// The SgLink web client (WP9a) is maintained as plain files in
/// `apps/web-v7/` and embedded at compile time; there is no frontend build.
const WEB_INDEX_HTML: &str = include_str!("../../../../apps/web-v7/index.html");
const WEB_APP_JS: &str = include_str!("../../../../apps/web-v7/app.js");
const WEB_APP_CSS: &str = include_str!("../../../../apps/web-v7/styles.css");
const WEB_FAVICON_SVG: &str = include_str!("../../../../apps/web-v7/favicon.svg");

/// Content-Security-Policy for the self-contained 9588 admin console: inline
/// scripts and styles only, fetches limited to this origin, no framing.
const PAGE_CSP: &str = "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Content-Security-Policy for the 9589 web client: scripts/styles are the
/// same-origin `/app.js` and `/app.css`. `connect-src` must allow the 9585
/// API/WS on the same host and any `?server=host:port` override, hence
/// `http:`/`https:`/`ws:`/`wss:` in addition to `'self'`.
const WEB_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' http: https: ws: wss:; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Build the router served on the 9588/TCP admin listener: console page,
/// `/health`, and the token-protected `/api/admin/*` API.
pub(crate) fn admin_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(admin_index))
        .route("/admin", get(admin_index))
        .route("/health", get(admin_health))
        .merge(admin::routes())
        .with_state(state)
}

/// Build the router served on the 9589/TCP web client listener.
///
/// `/` and `/app` serve the client HTML; `/app.js`, `/app.css` and
/// `/favicon.svg` serve the static assets (`/styles.css` is an alias for the
/// CSS file); `/health` stays a JSON health check. Every other path is a 404.
pub(crate) fn web_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(web_index))
        .route("/app", get(web_index))
        .route("/app.js", get(web_app_js))
        .route("/app.css", get(web_app_css))
        .route("/styles.css", get(web_app_css))
        .route("/favicon.svg", get(web_favicon))
        .route("/health", get(web_health))
        .with_state(state)
}

fn html_page(body: &'static str, csp: &'static str) -> Response {
    let mut response = Html(body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Response for one embedded static asset: explicit content type plus the
/// hardening headers that make sense for a script/style/image. Assets are
/// revalidated (`no-cache`) so a rebuilt binary is picked up on reload.
fn web_asset(body: &'static str, content_type: &'static str) -> Response {
    let mut response = Response::new(axum::body::Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn admin_index() -> Response {
    html_page(ADMIN_HTML, PAGE_CSP)
}

async fn web_index() -> Response {
    html_page(WEB_INDEX_HTML, WEB_CSP)
}

async fn web_app_js() -> Response {
    web_asset(WEB_APP_JS, "text/javascript; charset=utf-8")
}

async fn web_app_css() -> Response {
    web_asset(WEB_APP_CSS, "text/css; charset=utf-8")
}

async fn web_favicon() -> Response {
    web_asset(WEB_FAVICON_SVG, "image/svg+xml; charset=utf-8")
}

async fn admin_health(State(state): State<AppState>) -> axum::Json<Value> {
    axum::Json(health_json("sglink-admin", state.role, state.started_at))
}

async fn web_health(State(state): State<AppState>) -> axum::Json<Value> {
    axum::Json(health_json("sglink-web", state.role, state.started_at))
}
