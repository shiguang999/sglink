// SPDX-License-Identifier: AGPL-3.0-or-later
//! 在 9588 监听上提供的管理控制台 API。
//!
//! 接受两种凭据：
//!
//! * **Bearer token** —— `Authorization: Bearer <SGLINK_ADMIN_TOKEN>` 或
//!   `X-Admin-Token: <token>`；供脚本/CI 使用，永远不需要 CSRF。
//! * **Cookie 会话** —— 控制台使用账号/密码登录
//!   `SGLINK_ADMIN_USERNAME`/`SGLINK_ADMIN_PASSWORD` (`POST /api/admin/login`)
//!   并收到不透明的 `sglink_admin_session` Cookie（HttpOnly、
//!   SameSite=Strict）。每个通过 Cookie 认证的写请求还需要
//!   `Content-Type: application/json` 以及该会话的 `X-SGLINK-CSRF` token
//!   （来自 `GET /api/admin/session` 或 `/api/admin/data-session`）。
//!
//! 当既没有配置 token 也没有配置用户名/密码时，所有
//! `/api/admin/*` 路由都会返回 `503 admin_disabled`。缺失或无效的
//! 凭据返回 `401 admin_unauthorized`（带 Bearer 挑战）。
//! 公共页面外壳不含数据，由 `pages.rs` 提供。

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::admin_auth::{
    ADMIN_SESSION_COOKIE, AdminSession, LOGIN_FAILURE_LIMIT_GLOBAL, LOGIN_FAILURE_LIMIT_PER_IP,
    LOGIN_FAILURE_WINDOW,
};
use crate::api;
use crate::config::Role;
use crate::db::{AdminDeviceRecord, AdminUserRecord, AnnouncementWriteError, DeviceRecord};
use crate::state::AppState;
use crate::turn::TURN_RATE_LIMIT;
use crate::unix_secs;

/// 由 `/api/admin/session` 与 `/api/admin/overview` 报告的管理 API 版本。
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 可接受的公告标题最大长度（字节）。
const MAX_ANNOUNCEMENT_TITLE_BYTES: usize = 240;
/// 可接受的公告正文最大长度（字节）。
const MAX_ANNOUNCEMENT_BODY_BYTES: usize = 8000;
/// 可接受的风控规则原因最大长度（字节）。
const MAX_RISK_REASON_BYTES: usize = 500;
/// 设备数据请求可接受的 `request_ref` 最大长度（字节）。
const MAX_REQUEST_REF_BYTES: usize = 128;
/// 概览设备表的默认分页大小。
const OVERVIEW_DEVICE_LIMIT: usize = 50;
/// 任何列表分页大小的硬上限。
const MAX_PAGE_LIMIT: usize = 200;
/// 可接受的最短手动限制时长：1 分钟。
const MIN_RISK_DURATION_SECS: u64 = 60;
/// 可接受的最长手动限制时长：30 天。
const MAX_RISK_DURATION_SECS: u64 = 30 * 24 * 60 * 60;
/// 默认手动限制时长：24 小时。
const DEFAULT_RISK_DURATION_SECS: u64 = 24 * 60 * 60;
/// 本版本执行的风控范围（只有设备规则会在 `register` 时拦截）。
const RISK_SCOPE_DEVICE: &str = "device";

/// 构建管理 API 路由；仅挂载在 9588 监听上。
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/login", post(login))
        .route("/api/admin/logout", post(logout))
        .route("/api/admin/session", get(session_info))
        .route("/api/admin/data-session", get(data_session))
        .route("/api/admin/overview", get(overview))
        .route("/api/admin/resources", get(resources))
        .route("/api/admin/stats", get(stats))
        .route("/api/admin/users", get(users))
        .route("/api/admin/devices", get(devices))
        .route("/api/admin/sessions", get(account_sessions))
        .route("/api/admin/settings", get(settings))
        .route(
            "/api/admin/announcements",
            get(announcements_list).post(announcements_write),
        )
        .route("/api/admin/risk", get(risk_list).post(risk_write))
        .route("/api/admin/device-data/query", post(device_data_query))
        .route("/api/admin/device-data/export", post(device_data_export))
        .route("/api/admin/device-data/cleanup", post(device_data_cleanup))
        .route("/api/admin/audit", get(audit_list))
}

// ---------------------------------------------------------------------------
// 认证与 CSRF
// ---------------------------------------------------------------------------

/// 调用管理端点的主体。
enum AdminPrincipal {
    /// `Authorization: Bearer <token>` 或 `X-Admin-Token: <token>`。
    Bearer,
    /// 由 `POST /api/admin/login` 创建的 Cookie 会话。
    Session(AdminSession),
}

impl AdminPrincipal {
    /// 记录到审计日志的标签。
    fn label(&self) -> &str {
        match self {
            Self::Bearer => "bearer",
            Self::Session(session) => session.username.as_str(),
        }
    }
}

/// 是否至少配置了一种管理凭据。若没有，所有
/// 管理 API 路由都返回 `503 admin_disabled`。
fn admin_configured(state: &AppState) -> bool {
    token_configured(state) || state.admin.password_login_enabled()
}

fn token_configured(state: &AppState) -> bool {
    state
        .admin_token
        .as_deref()
        .is_some_and(|token| !token.is_empty())
}

/// 请求是否携带了已配置的 bearer token（`Authorization: Bearer` 或
/// `X-Admin-Token` 形式）。即使已经匹配，也会检查两个候选，
/// 让耗时与哪个候选命中无关。
fn bearer_matches(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(expected) = state
        .admin_token
        .as_deref()
        .filter(|token| !token.is_empty())
    else {
        return false;
    };
    let mut matched = false;
    if let Some(token) = api::bearer_token(headers) {
        matched |= api::constant_time_eq(token.as_bytes(), expected.as_bytes());
    }
    if let Some(token) = headers
        .get("x-admin-token")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        matched |= api::constant_time_eq(token.as_bytes(), expected.as_bytes());
    }
    matched
}

/// 从 `Cookie` 头读取管理会话 Cookie。
fn session_cookie(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(';') {
            let Some((name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if name.trim() == ADMIN_SESSION_COOKIE {
                let token = value.trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

/// 认证读请求：先试 bearer token，再试有效的 Cookie 会话。
fn authorize(state: &AppState, headers: &HeaderMap) -> Result<AdminPrincipal, Response> {
    if !admin_configured(state) {
        return Err(api::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "admin_disabled",
            "admin API is disabled: set SGLINK_ADMIN_TOKEN or SGLINK_ADMIN_USERNAME + SGLINK_ADMIN_PASSWORD and restart the admin listener",
        ));
    }
    if bearer_matches(state, headers) {
        return Ok(AdminPrincipal::Bearer);
    }
    if let Some(token) = session_cookie(headers)
        && let Some(session) = state.admin.session(&token, unix_secs())
    {
        return Ok(AdminPrincipal::Session(session));
    }
    let mut response = api::error_response(
        StatusCode::UNAUTHORIZED,
        "admin_unauthorized",
        "missing or invalid admin credentials; sign in in the console or send `Authorization: Bearer <token>`",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"sglink-admin\""),
    );
    Err(response)
}

/// 经代理的请求是否通过 HTTPS 到达（`X-Forwarded-Proto`）。
/// 服务端自身在 TLS 终止器后面是明文，因此只能靠该头
/// 判断 Cookie 是否可以标记 `Secure`。
fn request_is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|proto| proto.trim().eq_ignore_ascii_case("https"))
        })
}

fn set_session_cookie(response: &mut Response, token: &str, max_age_secs: u64, secure: bool) {
    let mut cookie = format!(
        "{ADMIN_SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}"
    );
    if secure {
        cookie.push_str("; Secure");
    }
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn clear_session_cookie(response: &mut Response, secure: bool) {
    set_session_cookie(response, "", 0, secure);
}

/// 认证写请求。通过 Cookie 认证的写请求必须携带
/// `Content-Type: application/json` 与该会话的 CSRF token；bearer token
/// 写请求不是环境凭据，两者都不需要（与 crossdesk 对
/// 非浏览器客户端的处理一致）。
fn authorize_write(state: &AppState, headers: &HeaderMap) -> Result<AdminPrincipal, Response> {
    let principal = authorize(state, headers)?;
    if let AdminPrincipal::Session(session) = &principal {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !content_type.starts_with("application/json") {
            return Err(api::error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "invalid_content_type",
                "cookie-authenticated writes require `Content-Type: application/json`",
            ));
        }
        let csrf = headers
            .get("x-sglink-csrf")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .unwrap_or("");
        if csrf.is_empty() || !api::constant_time_eq(csrf.as_bytes(), session.csrf.as_bytes()) {
            return Err(api::error_response(
                StatusCode::FORBIDDEN,
                "invalid_csrf",
                "missing or invalid `X-SGLINK-CSRF` header; fetch it from GET /api/admin/session",
            ));
        }
    }
    Ok(principal)
}

fn store_error(context: &str, error: impl std::fmt::Display) -> Response {
    eprintln!("[sglink-server] admin {context} failed: {error}");
    api::internal_error()
}

// ---------------------------------------------------------------------------
// 查询串辅助函数
// ---------------------------------------------------------------------------

fn param<'a>(params: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn parse_offset(params: &HashMap<String, String>, key: &str) -> Result<usize, Response> {
    match param(params, key) {
        None => Ok(0),
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            api::bad_request(
                "invalid_request",
                format!("`{key}` must be a non-negative integer"),
            )
        }),
    }
}

/// 解析可选的 `limit`：缺省表示「不限」（`None`），存在时必须
/// 在 `1..=max` 范围内。
fn parse_optional_limit(
    params: &HashMap<String, String>,
    key: &str,
    max: usize,
) -> Result<Option<usize>, Response> {
    match param(params, key) {
        None => Ok(None),
        Some(raw) => {
            let value: usize = raw.parse().map_err(|_| {
                api::bad_request("invalid_request", format!("`{key}` must be an integer"))
            })?;
            if value == 0 || value > max {
                return Err(api::bad_request(
                    "invalid_request",
                    format!("`{key}` must be between 1 and {max}"),
                ));
            }
            Ok(Some(value))
        }
    }
}

/// 解析必有值的 `limit`（用于概览设备表）。
fn parse_limit(
    params: &HashMap<String, String>,
    key: &str,
    default: usize,
    max: usize,
) -> Result<usize, Response> {
    match parse_optional_limit(params, key, max)? {
        Some(value) => Ok(value),
        None => Ok(default),
    }
}

fn parse_order(
    params: &HashMap<String, String>,
    key: &str,
    default: &str,
) -> Result<String, Response> {
    match param(params, key) {
        None => Ok(default.to_string()),
        Some("asc") => Ok("asc".to_string()),
        Some("desc") => Ok("desc".to_string()),
        Some(other) => Err(api::bad_request(
            "invalid_request",
            format!("`{key}` must be `asc` or `desc`, got {other:?}"),
        )),
    }
}

fn paginate<T>(items: Vec<T>, offset: usize, limit: Option<usize>) -> Vec<T> {
    match limit {
        Some(limit) => items.into_iter().skip(offset).take(limit).collect(),
        None => items.into_iter().skip(offset).collect(),
    }
}

// ---------------------------------------------------------------------------
// 登录 / 登出 / 会话
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

fn too_many_attempts(retry_after: std::time::Duration) -> Response {
    let seconds = retry_after.as_secs().max(1);
    let mut response = api::json_response(
        StatusCode::TOO_MANY_REQUESTS,
        json!({
            "ok": false,
            "error": "too_many_login_attempts",
            "message": "too many failed login attempts; try again later",
            "retry_after": seconds,
        }),
    );
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.admin.password_login_enabled() {
        return if admin_configured(&state) {
            api::error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "admin_login_disabled",
                "password login is disabled: set both SGLINK_ADMIN_USERNAME and SGLINK_ADMIN_PASSWORD and restart the admin listener; scripts can keep using Authorization: Bearer <SGLINK_ADMIN_TOKEN>",
            )
        } else {
            api::error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "admin_disabled",
                "admin API is disabled: set SGLINK_ADMIN_USERNAME + SGLINK_ADMIN_PASSWORD or SGLINK_ADMIN_TOKEN and restart the admin listener",
            )
        };
    }
    let now = Instant::now();
    if let Some(retry_after) = state.admin.login_retry_after(peer.ip(), now) {
        return too_many_attempts(retry_after);
    }
    if body.len() > 4096 {
        return api::bad_request("invalid_request", "login body is too large");
    }
    let request: LoginRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    if state
        .admin
        .authenticate(&request.username, &request.password)
    {
        let (token, session) = state
            .admin
            .create_session(request.username.trim(), unix_secs());
        let mut response = api::ok_json(json!({
            "ok": true,
            "username": session.username,
            "expires_at": session.expires_at,
            "csrf_token": session.csrf,
        }));
        set_session_cookie(
            &mut response,
            &token,
            state.admin.session_ttl().as_secs(),
            request_is_https(&headers),
        );
        return response;
    }
    state.admin.record_login_failure(peer.ip(), now);
    api::error_response(
        StatusCode::UNAUTHORIZED,
        "invalid_credentials",
        "invalid username or password",
    )
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize_write(&state, &headers) {
        return response;
    }
    if let Some(token) = session_cookie(&headers) {
        state.admin.remove_session(&token);
    }
    let mut response = api::ok_json(json!({"ok": true}));
    clear_session_cookie(&mut response, request_is_https(&headers));
    response
}

fn session_fields(state: &AppState, session: &AdminSession) -> Value {
    json!({
        "ok": true,
        "auth_method": "session",
        "username": session.username,
        "expires_at": session.expires_at,
        "csrf_token": session.csrf,
        "login_enabled": state.admin.password_login_enabled(),
        "token_configured": token_configured(state),
        "server_version": SERVER_VERSION,
        "role": state.role.as_str(),
    })
}

/// `GET /api/admin/session` —— 当前身份 + 供控制台使用的 CSRF token。
/// 有效的 bearer token 得到 `auth_method: "bearer"`，无 CSRF token。
async fn session_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let login_enabled = state.admin.password_login_enabled();
    let token_ok = token_configured(&state);
    if !admin_configured(&state) {
        return api::json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "ok": false,
                "error": "admin_disabled",
                "message": "admin API is disabled: set SGLINK_ADMIN_USERNAME + SGLINK_ADMIN_PASSWORD or SGLINK_ADMIN_TOKEN and restart the admin listener",
                "login_enabled": login_enabled,
                "token_configured": token_ok,
                "server_version": SERVER_VERSION,
                "role": state.role.as_str(),
            }),
        );
    }
    match authorize(&state, &headers) {
        Ok(AdminPrincipal::Session(session)) => api::ok_json(session_fields(&state, &session)),
        Ok(AdminPrincipal::Bearer) => api::ok_json(json!({
            "ok": true,
            "auth_method": "bearer",
            "username": null,
            "expires_at": null,
            "csrf_token": null,
            "login_enabled": login_enabled,
            "token_configured": token_ok,
            "server_version": SERVER_VERSION,
            "role": state.role.as_str(),
        })),
        Err(_) => {
            let mut response = api::json_response(
                StatusCode::UNAUTHORIZED,
                json!({
                    "ok": false,
                    "error": "admin_unauthorized",
                    "message": "not signed in",
                    "login_enabled": login_enabled,
                    "token_configured": token_ok,
                    "server_version": SERVER_VERSION,
                    "role": state.role.as_str(),
                }),
            );
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer realm=\"sglink-admin\""),
            );
            response
        }
    }
}

/// `GET /api/admin/data-session` —— 控制台的 CSRF token（沿用 crossdesk 命名）。
async fn data_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match authorize(&state, &headers) {
        Ok(AdminPrincipal::Session(session)) => api::ok_json(json!({
            "ok": true,
            "csrf_token": session.csrf,
            "username": session.username,
            "expires_at": session.expires_at,
        })),
        Ok(AdminPrincipal::Bearer) => api::ok_json(json!({
            "ok": true,
            "csrf_token": null,
            "username": null,
            "expires_at": null,
        })),
        Err(response) => response,
    }
}

// ---------------------------------------------------------------------------
// 概览与设备数据共用的设备目录
// ---------------------------------------------------------------------------

/// 合并后设备表（SQLite 注册记录 + 实时 SignalHub）的一行。
#[derive(Debug, Clone, Serialize)]
struct DeviceRow {
    device_id: String,
    online: bool,
    connections: usize,
    user_id: Option<i64>,
    owner_username: Option<String>,
    owner_email: Option<String>,
    name: Option<String>,
    platform: Option<String>,
    app_version: Option<String>,
    created_at: Option<u64>,
    updated_at: Option<u64>,
    last_seen_at: Option<u64>,
}

/// 把 SQLite 中已注册的设备与 `SignalHub` 的实时设备合并。
/// 从未注册过的在线设备（匿名 Web id 等）只带有
/// `device_id`/`online`/`connections`；已注册但离线的
/// 设备保留其元数据，且 `connections == 0`。
fn device_rows(state: &AppState) -> Result<Vec<DeviceRow>, Response> {
    let records = state
        .store
        .admin_list_devices()
        .map_err(|error| store_error("device list", error))?;
    let online: HashMap<String, usize> = state.signal.snapshot().into_iter().collect();
    let mut registered = HashSet::with_capacity(records.len());
    let mut rows = Vec::with_capacity(records.len());
    for record in records {
        let device = record.device;
        let connections = online.get(&device.device_id).copied().unwrap_or(0);
        registered.insert(device.device_id.clone());
        rows.push(DeviceRow {
            online: connections > 0,
            connections,
            device_id: device.device_id,
            user_id: Some(device.user_id),
            owner_username: Some(record.username),
            owner_email: Some(record.email),
            name: Some(device.name),
            platform: Some(device.platform),
            app_version: Some(device.app_version),
            created_at: Some(device.created_at),
            updated_at: Some(device.updated_at),
            last_seen_at: Some(device.last_seen_at),
        });
    }
    for (device_id, connections) in online {
        if registered.contains(&device_id) {
            continue;
        }
        rows.push(DeviceRow {
            device_id,
            online: true,
            connections,
            user_id: None,
            owner_username: None,
            owner_email: None,
            name: None,
            platform: None,
            app_version: None,
            created_at: None,
            updated_at: None,
            last_seen_at: None,
        });
    }
    Ok(rows)
}

fn device_row_matches_search(row: &DeviceRow, needle: &str) -> bool {
    row.device_id.to_lowercase().contains(needle)
        || row
            .name
            .as_deref()
            .is_some_and(|value| value.to_lowercase().contains(needle))
        || row
            .owner_username
            .as_deref()
            .is_some_and(|value| value.to_lowercase().contains(needle))
        || row
            .owner_email
            .as_deref()
            .is_some_and(|value| value.to_lowercase().contains(needle))
}

fn sort_device_rows(rows: &mut [DeviceRow], sort: &str, order: &str) {
    rows.sort_by(|left, right| {
        let ordering = match sort {
            "device_id" => left.device_id.cmp(&right.device_id),
            "online" => left
                .online
                .cmp(&right.online)
                .then_with(|| left.last_seen_at.cmp(&right.last_seen_at))
                .then_with(|| left.device_id.cmp(&right.device_id)),
            _ => left
                .last_seen_at
                .unwrap_or(0)
                .cmp(&right.last_seen_at.unwrap_or(0))
                .then_with(|| left.device_id.cmp(&right.device_id)),
        };
        if order == "asc" {
            ordering
        } else {
            ordering.reverse()
        }
    });
}

// ---------------------------------------------------------------------------
// 概览
// ---------------------------------------------------------------------------

async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let now = unix_secs();
    let counts = match state.store.counts(now) {
        Ok(counts) => counts,
        Err(error) => return store_error("counts", error),
    };
    // 「今日新增」使用 UTC 日：服务端没有本地时区数据库，因此
    // 控制台会显式标注截止时间，而不是
    // 悄悄猜测一个时区。
    let day_started_at = now - now % 86_400;
    let new_counts = match state.store.counts_since(day_started_at) {
        Ok(counts) => counts,
        Err(error) => return store_error("new counts", error),
    };
    let signal_available = state.role == Role::All;

    let mut rows = match device_rows(&state) {
        Ok(rows) => rows,
        Err(response) => return response,
    };
    let all_devices = rows.len();
    let online_devices = rows.iter().filter(|row| row.online).count();

    // 下拉选项来自所有已注册设备，而不是当前筛选出的
    // 分页，因此选中的平台筛选永远不会把自身的选项删掉。
    let mut platforms: Vec<String> = rows
        .iter()
        .filter_map(|row| row.platform.as_deref())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    platforms.sort();
    platforms.dedup();
    let mut versions: Vec<String> = rows
        .iter()
        .filter_map(|row| row.app_version.as_deref())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    versions.sort();
    versions.dedup();

    let filter =
        param(&params, "device_filter").unwrap_or(if signal_available { "online" } else { "all" });
    match filter {
        "online" => rows.retain(|row| row.online),
        "offline" => rows.retain(|row| !row.online),
        "all" => {}
        other => {
            return api::bad_request(
                "invalid_request",
                format!("`device_filter` must be online | offline | all, got {other:?}"),
            );
        }
    }
    if let Some(search) = param(&params, "device_search") {
        let needle = search.to_lowercase();
        rows.retain(|row| device_row_matches_search(row, &needle));
    }
    if let Some(platform) = param(&params, "device_platform") {
        rows.retain(|row| row.platform.as_deref() == Some(platform));
    }
    if let Some(version) = param(&params, "device_version") {
        rows.retain(|row| row.app_version.as_deref() == Some(version));
    }
    let sort = param(&params, "device_sort").unwrap_or("last_seen");
    if !matches!(sort, "last_seen" | "device_id" | "online") {
        return api::bad_request(
            "invalid_request",
            format!("`device_sort` must be last_seen | device_id | online, got {sort:?}"),
        );
    }
    let order = match parse_order(&params, "device_order", "desc") {
        Ok(order) => order,
        Err(response) => return response,
    };
    sort_device_rows(&mut rows, sort, &order);
    let total = rows.len();
    let limit = match parse_limit(
        &params,
        "device_limit",
        OVERVIEW_DEVICE_LIMIT,
        MAX_PAGE_LIMIT,
    ) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let offset = match parse_offset(&params, "device_offset") {
        Ok(offset) => offset,
        Err(response) => return response,
    };
    let page = paginate(rows, offset, Some(limit));

    let relay_sessions = state
        .mxpyrd
        .as_ref()
        .map(|runtime| json!({"current": runtime.sessions(), "max": runtime.max_sessions()}));
    let turn = json!({
        "configured": state.turn.secret.is_some(),
        "urls": state.turn.urls.len(),
        "ttl_secs": state.turn.ttl.as_secs(),
        "rate_limit_per_min": TURN_RATE_LIMIT,
    });

    api::ok_json(json!({
        "ok": true,
        "time": now,
        "stats": {
            "online_devices": signal_available.then(|| state.signal.online_devices()),
            "online_connections": signal_available.then(|| state.signal.online_connections()),
            "signal_available": signal_available,
            "relay_sessions": relay_sessions,
            "users": counts.users,
            "devices": counts.devices,
            "active_account_sessions": counts.active_sessions,
            "uptime_secs": state.started_at.elapsed().as_secs(),
            "role": state.role.as_str(),
            "server_version": SERVER_VERSION,
            "turn": turn,
            "today_new_users": new_counts.users,
            "today_new_devices": new_counts.devices,
            "day_started_at": day_started_at,
            "day_timezone": "UTC",
            "daily_active": {"available": false, "today": null, "yesterday": null},
            "connection_quality": {"available": false},
        },
        "device_counts": {
            "online": online_devices,
            "offline": all_devices.saturating_sub(online_devices),
            "all": all_devices,
        },
        "devices": page,
        "devices_page": {"limit": limit, "offset": offset, "total": total},
        "device_client_filters": {"platforms": platforms, "versions": versions},
        "signal_available": signal_available,
    }))
}

// ---------------------------------------------------------------------------
// 资源
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct RelaySessionsView {
    current: usize,
    max: usize,
}

#[derive(Debug, Serialize)]
struct ResourcesResponse {
    ok: bool,
    #[serde(flatten)]
    sample: crate::resources::ResourceSample,
    /// 实时 `/ws` 连接数；本进程没有信令状态时为 `null`。
    connections: Option<usize>,
    /// 本版本的信令没有连接数上限。
    connection_limit: Option<usize>,
    /// 原生中继会话数；mxpyrd 未启用（或没有状态）时为 `null`。
    relay_sessions: Option<RelaySessionsView>,
    signal_available: bool,
    role: &'static str,
    uptime_secs: u64,
}

async fn resources(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let signal_available = state.role == Role::All;
    let relay_sessions = state.mxpyrd.as_ref().map(|runtime| RelaySessionsView {
        current: runtime.sessions(),
        max: runtime.max_sessions(),
    });
    let payload = ResourcesResponse {
        ok: true,
        sample: state.resources.sample(),
        connections: signal_available.then(|| state.signal.online_connections()),
        connection_limit: None,
        relay_sessions,
        signal_available,
        role: state.role.as_str(),
        uptime_secs: state.started_at.elapsed().as_secs(),
    };
    api::ok_json(json!(payload))
}

// ---------------------------------------------------------------------------
// 旧版兼容：stats / users / devices（+ 可选查询参数）
// ---------------------------------------------------------------------------

async fn stats(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let now = unix_secs();
    let counts = match state.store.counts(now) {
        Ok(counts) => counts,
        Err(error) => return store_error("stats", error),
    };
    let signal_available = state.role == Role::All;
    let relay_sessions = state
        .mxpyrd
        .as_ref()
        .map(|runtime| json!({"current": runtime.sessions(), "max": runtime.max_sessions()}));
    api::ok_json(json!({
        "ok": true,
        "users": counts.users,
        "devices": counts.devices,
        "online_devices": state.signal.online_devices(),
        "online_connections": signal_available.then(|| state.signal.online_connections()),
        "active_sessions": counts.active_sessions,
        "relay_sessions": relay_sessions,
        "turn_configured": state.turn.secret.is_some(),
        "admin_configured": true,
        "role": state.role.as_str(),
        "server_version": SERVER_VERSION,
        "time": now,
        "uptime_secs": state.started_at.elapsed().as_secs(),
    }))
}

fn filter_users(
    users: &mut Vec<AdminUserRecord>,
    params: &HashMap<String, String>,
) -> Result<(), Response> {
    if let Some(search) = param(params, "search") {
        let needle = search.to_lowercase();
        users.retain(|user| {
            user.email.to_lowercase().contains(&needle)
                || user.username.to_lowercase().contains(&needle)
                || user.id.to_string() == needle
        });
    }
    let sort = param(params, "sort").unwrap_or("id");
    match sort {
        "id" => users.sort_by_key(|user| user.id),
        "created_at" => users.sort_by_key(|user| user.created_at),
        "email" => users.sort_by(|left, right| {
            left.email
                .to_lowercase()
                .cmp(&right.email.to_lowercase())
                .then_with(|| left.id.cmp(&right.id))
        }),
        "username" => users.sort_by(|left, right| {
            left.username
                .to_lowercase()
                .cmp(&right.username.to_lowercase())
                .then_with(|| left.id.cmp(&right.id))
        }),
        "devices" => users.sort_by(|left, right| {
            left.device_count
                .cmp(&right.device_count)
                .then_with(|| left.id.cmp(&right.id))
        }),
        "sessions" => users.sort_by(|left, right| {
            left.active_sessions
                .cmp(&right.active_sessions)
                .then_with(|| left.id.cmp(&right.id))
        }),
        other => {
            return Err(api::bad_request(
                "invalid_request",
                format!(
                    "`sort` must be id | created_at | email | username | devices | sessions, got {other:?}"
                ),
            ));
        }
    }
    let order = parse_order(params, "order", "asc")?;
    if order == "desc" {
        users.reverse();
    }
    Ok(())
}

async fn users(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let now = unix_secs();
    let mut list = match state.store.admin_list_users(now) {
        Ok(list) => list,
        Err(error) => return store_error("user list", error),
    };
    if let Err(response) = filter_users(&mut list, &params) {
        return response;
    }
    let total = list.len();
    let limit = match parse_optional_limit(&params, "limit", MAX_PAGE_LIMIT) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let offset = match parse_offset(&params, "offset") {
        Ok(offset) => offset,
        Err(response) => return response,
    };
    let page = paginate(list, offset, limit);
    api::ok_json(json!({
        "ok": true,
        "users": page,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
}

/// 旧版设备行：存储字段加上所有者身份与实时在线状态。
#[derive(Debug, Serialize)]
struct AdminDeviceView {
    #[serde(flatten)]
    device: DeviceRecord,
    email: String,
    username: String,
    online: bool,
    connections: usize,
}

impl AdminDeviceView {
    fn new(state: &AppState, record: AdminDeviceRecord) -> Self {
        let connections = state.signal.lookup(&record.device.device_id).unwrap_or(0);
        Self {
            device: record.device,
            email: record.email,
            username: record.username,
            online: connections > 0,
            connections,
        }
    }
}

fn filter_device_views(
    views: &mut Vec<AdminDeviceView>,
    params: &HashMap<String, String>,
) -> Result<(), Response> {
    if let Some(search) = param(params, "search") {
        let needle = search.to_lowercase();
        views.retain(|view| {
            view.device.device_id.to_lowercase().contains(&needle)
                || view.device.name.to_lowercase().contains(&needle)
                || view.username.to_lowercase().contains(&needle)
                || view.email.to_lowercase().contains(&needle)
        });
    }
    if let Some(online) = param(params, "online") {
        let want = match online {
            "true" | "1" => true,
            "false" | "0" => false,
            other => {
                return Err(api::bad_request(
                    "invalid_request",
                    format!("`online` must be true | false, got {other:?}"),
                ));
            }
        };
        views.retain(|view| view.online == want);
    }
    if let Some(platform) = param(params, "platform") {
        views.retain(|view| view.device.platform == platform);
    }
    if let Some(version) = param(params, "version") {
        views.retain(|view| view.device.app_version == version);
    }
    let sort = param(params, "sort").unwrap_or("last_seen");
    if !matches!(sort, "last_seen" | "device_id" | "online") {
        return Err(api::bad_request(
            "invalid_request",
            format!("`sort` must be last_seen | device_id | online, got {sort:?}"),
        ));
    }
    let order = parse_order(params, "order", "desc")?;
    views.sort_by(|left, right| {
        let ordering = match sort {
            "device_id" => left.device.device_id.cmp(&right.device.device_id),
            "online" => left
                .online
                .cmp(&right.online)
                .then_with(|| left.device.last_seen_at.cmp(&right.device.last_seen_at))
                .then_with(|| left.device.device_id.cmp(&right.device.device_id)),
            _ => left
                .device
                .last_seen_at
                .cmp(&right.device.last_seen_at)
                .then_with(|| left.device.device_id.cmp(&right.device.device_id)),
        };
        if order == "asc" {
            ordering
        } else {
            ordering.reverse()
        }
    });
    Ok(())
}

async fn devices(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let records = match state.store.admin_list_devices() {
        Ok(records) => records,
        Err(error) => return store_error("device list", error),
    };
    let mut views: Vec<AdminDeviceView> = records
        .into_iter()
        .map(|record| AdminDeviceView::new(&state, record))
        .collect();
    if let Err(response) = filter_device_views(&mut views, &params) {
        return response;
    }
    let total = views.len();
    let limit = match parse_optional_limit(&params, "limit", MAX_PAGE_LIMIT) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let offset = match parse_offset(&params, "offset") {
        Ok(offset) => offset,
        Err(response) => return response,
    };
    let page = paginate(views, offset, limit);
    api::ok_json(json!({
        "ok": true,
        "devices": page,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
}

/// `GET /api/admin/sessions` —— 账号登录会话（绝不返回 token 哈希）。
async fn account_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let now = unix_secs();
    let mut list = match state.store.admin_list_sessions() {
        Ok(list) => list,
        Err(error) => return store_error("session list", error),
    };
    let user_filter = match param(&params, "user_id") {
        None => None,
        Some(raw) => match raw.parse::<i64>() {
            Ok(user_id) => Some(user_id),
            Err(_) => {
                return api::bad_request("invalid_request", "`user_id` must be an integer");
            }
        },
    };
    if let Some(user_id) = user_filter {
        list.retain(|session| session.user_id == user_id);
    }
    if let Some(status) = param(&params, "status") {
        match status {
            "active" => list.retain(|session| session.expires_at > now),
            "expired" => list.retain(|session| session.expires_at <= now),
            other => {
                return api::bad_request(
                    "invalid_request",
                    format!("`status` must be active | expired, got {other:?}"),
                );
            }
        }
    }
    let total = list.len();
    let limit = match parse_optional_limit(&params, "limit", MAX_PAGE_LIMIT) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let offset = match parse_offset(&params, "offset") {
        Ok(offset) => offset,
        Err(response) => return response,
    };
    let page = paginate(list, offset, limit);
    api::ok_json(json!({
        "ok": true,
        "sessions": page,
        "total": total,
        "limit": limit,
        "offset": offset,
        "now": now,
    }))
}

// ---------------------------------------------------------------------------
// 设置（只读）
// ---------------------------------------------------------------------------

async fn settings(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let endpoints: Vec<String> = state
        .turn
        .ice
        .endpoints()
        .iter()
        .map(|endpoint| endpoint.to_url())
        .collect();
    let relay_sessions = state
        .mxpyrd
        .as_ref()
        .map(|runtime| json!({"current": runtime.sessions(), "max": runtime.max_sessions()}));
    api::ok_json(json!({
        "ok": true,
        "time": unix_secs(),
        "server": {
            "version": SERVER_VERSION,
            "role": state.role.as_str(),
            "uptime_secs": state.started_at.elapsed().as_secs(),
            "legacy_relay": state.legacy_relay,
            "relay_token_ttl_secs": state.relay.token_ttl().as_secs(),
            "relay_pair_timeout_secs": state.relay.pair_timeout().as_secs(),
            "account_session_ttl_secs": state.session_ttl.as_secs(),
        },
        "admin": {
            "token_configured": token_configured(&state),
            "password_login_enabled": state.admin.password_login_enabled(),
            "session_ttl_secs": state.admin.session_ttl().as_secs(),
            "login_limit_per_ip": LOGIN_FAILURE_LIMIT_PER_IP,
            "login_limit_global": LOGIN_FAILURE_LIMIT_GLOBAL,
            "login_window_secs": LOGIN_FAILURE_WINDOW.as_secs(),
        },
        "turn": {
            "configured": state.turn.secret.is_some(),
            "urls": &state.turn.urls,
            "ttl_secs": state.turn.ttl.as_secs(),
            "rate_limit_per_min": TURN_RATE_LIMIT,
            "endpoints": endpoints,
            "warnings": state.turn.ice.warnings(),
        },
        "relay": {
            "enabled": state.mxpyrd.is_some(),
            "sessions": relay_sessions,
        },
        "sources_note": "配置在启动时生效（环境变量或内置默认值）；运行时修改尚未支持，修改后需要重启。",
    }))
}

// ---------------------------------------------------------------------------
// 公告
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct AnnouncementRequest {
    action: String,
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    revision: Option<u64>,
}

fn validate_announcement_title(title: &str) -> Result<String, Response> {
    let title = title.trim();
    if title.is_empty() {
        return Err(api::bad_request(
            "invalid_title",
            "announcement title must not be empty",
        ));
    }
    if title.len() > MAX_ANNOUNCEMENT_TITLE_BYTES {
        return Err(api::bad_request(
            "invalid_title",
            format!("announcement title must be at most {MAX_ANNOUNCEMENT_TITLE_BYTES} bytes"),
        ));
    }
    Ok(title.to_string())
}

fn validate_announcement_body(body: &str) -> Result<String, Response> {
    if body.len() > MAX_ANNOUNCEMENT_BODY_BYTES {
        return Err(api::bad_request(
            "invalid_body",
            format!("announcement body must be at most {MAX_ANNOUNCEMENT_BODY_BYTES} bytes"),
        ));
    }
    Ok(body.to_string())
}

fn validate_announcement_status(status: &str) -> Result<String, Response> {
    match status {
        "draft" | "published" => Ok(status.to_string()),
        other => Err(api::bad_request(
            "invalid_status",
            format!("announcement status must be draft | published, got {other:?}"),
        )),
    }
}

fn announcement_write_error(error: AnnouncementWriteError) -> Response {
    match error {
        AnnouncementWriteError::NotFound => api::error_response(
            StatusCode::NOT_FOUND,
            "announcement_not_found",
            "announcement does not exist (it may have been deleted)",
        ),
        AnnouncementWriteError::RevisionConflict { current_revision } => api::json_response(
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "error": "stale_announcement",
                "message": "announcement was changed by someone else; reload the list and retry",
                "current_revision": current_revision,
            }),
        ),
        AnnouncementWriteError::Store(error) => store_error("announcement write", error),
    }
}

async fn announcements_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    match state.store.admin_list_announcements() {
        Ok(announcements) => {
            let total = announcements.len();
            api::ok_json(json!({"ok": true, "announcements": announcements, "total": total}))
        }
        Err(error) => store_error("announcement list", error),
    }
}

fn required_id_revision(request: &AnnouncementRequest) -> Result<(i64, u64), Response> {
    let id = request
        .id
        .ok_or_else(|| api::bad_request("invalid_request", "`id` is required"))?;
    let revision = request
        .revision
        .ok_or_else(|| api::bad_request("invalid_request", "`revision` is required"))?;
    Ok((id, revision))
}

async fn announcements_write(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let request: AnnouncementRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let now = unix_secs();
    let admin = principal.label();
    let audit = |action: &str, target: &str, detail: &str| {
        if let Err(error) = state
            .store
            .admin_audit(now, admin, action, target, detail, None)
        {
            eprintln!("[sglink-server] admin audit ({action}) failed: {error}");
        }
    };
    match request.action.as_str() {
        "create" => {
            let title = match validate_announcement_title(request.title.as_deref().unwrap_or("")) {
                Ok(title) => title,
                Err(response) => return response,
            };
            let body = match validate_announcement_body(request.body.as_deref().unwrap_or("")) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let status =
                match validate_announcement_status(request.status.as_deref().unwrap_or("draft")) {
                    Ok(status) => status,
                    Err(response) => return response,
                };
            match state
                .store
                .admin_create_announcement(&title, &body, &status, now)
            {
                Ok(announcement) => {
                    audit(
                        "announcement.create",
                        &announcement.id.to_string(),
                        &format!("status={status}"),
                    );
                    api::ok_json(json!({"ok": true, "announcement": announcement}))
                }
                Err(error) => store_error("announcement create", error),
            }
        }
        "update" | "publish" | "unpublish" => {
            let (id, revision) = match required_id_revision(&request) {
                Ok(pair) => pair,
                Err(response) => return response,
            };
            let current = match state.store.admin_get_announcement(id) {
                Ok(Some(current)) => current,
                Ok(None) => {
                    return api::error_response(
                        StatusCode::NOT_FOUND,
                        "announcement_not_found",
                        "announcement does not exist (it may have been deleted)",
                    );
                }
                Err(error) => return store_error("announcement read", error),
            };
            let (title, body_text, status, action) = match request.action.as_str() {
                "update" => {
                    let title = match validate_announcement_title(
                        request.title.as_deref().unwrap_or(&current.title),
                    ) {
                        Ok(title) => title,
                        Err(response) => return response,
                    };
                    let body_text = match validate_announcement_body(
                        request.body.as_deref().unwrap_or(&current.body),
                    ) {
                        Ok(body) => body,
                        Err(response) => return response,
                    };
                    let status = match validate_announcement_status(
                        request.status.as_deref().unwrap_or(&current.status),
                    ) {
                        Ok(status) => status,
                        Err(response) => return response,
                    };
                    (title, body_text, status, "announcement.update")
                }
                "publish" => (
                    current.title.clone(),
                    current.body.clone(),
                    "published".to_string(),
                    "announcement.publish",
                ),
                _ => (
                    current.title.clone(),
                    current.body.clone(),
                    "draft".to_string(),
                    "announcement.unpublish",
                ),
            };
            match state
                .store
                .admin_update_announcement(id, &title, &body_text, &status, revision, now)
            {
                Ok(announcement) => {
                    audit(action, &id.to_string(), &format!("status={status}"));
                    api::ok_json(json!({"ok": true, "announcement": announcement}))
                }
                Err(error) => announcement_write_error(error),
            }
        }
        "delete" => {
            let (id, revision) = match required_id_revision(&request) {
                Ok(pair) => pair,
                Err(response) => return response,
            };
            match state.store.admin_delete_announcement(id, revision) {
                Ok(()) => {
                    audit("announcement.delete", &id.to_string(), "");
                    api::ok_json(json!({"ok": true, "deleted": id}))
                }
                Err(error) => announcement_write_error(error),
            }
        }
        other => api::bad_request(
            "invalid_action",
            format!(
                "unknown announcement action {other:?}; expected create | update | publish | unpublish | delete"
            ),
        ),
    }
}

// ---------------------------------------------------------------------------
// 风控规则（device 范围）+ 登录保护 / TURN 限额总览
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RiskRequest {
    action: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    duration_seconds: Option<u64>,
    #[serde(default)]
    reason: Option<String>,
}

fn risk_scope(scope: Option<&str>) -> Result<String, Response> {
    let scope = scope.unwrap_or(RISK_SCOPE_DEVICE).trim();
    if scope != RISK_SCOPE_DEVICE {
        return Err(api::bad_request(
            "unsupported_scope",
            "this version only enforces `device` risk rules",
        ));
    }
    Ok(scope.to_string())
}

fn risk_target(target: Option<&str>) -> Result<String, Response> {
    let target = target.unwrap_or("").trim();
    if let Err(reason) = api::validate_device_id(target) {
        return Err(api::bad_request(
            "invalid_request",
            format!("`target` is not a valid device id: {reason}"),
        ));
    }
    Ok(target.to_string())
}

fn login_protection_json(state: &AppState) -> Value {
    let protection = state.admin.login_protection(Instant::now());
    json!({
        "failures_in_window": protection.failures_in_window,
        "locked_ips": protection.locked_ips,
        "per_ip_limit": LOGIN_FAILURE_LIMIT_PER_IP,
        "global_limit": LOGIN_FAILURE_LIMIT_GLOBAL,
        "window_secs": LOGIN_FAILURE_WINDOW.as_secs(),
    })
}

async fn risk_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let rules = match state.store.admin_list_risk_rules() {
        Ok(rules) => rules,
        Err(error) => return store_error("risk list", error),
    };
    api::ok_json(json!({
        "ok": true,
        "now": unix_secs(),
        "rules": rules,
        "login_protection": login_protection_json(&state),
        "turn_rate_limit_per_min": TURN_RATE_LIMIT,
        "enforced_scope": RISK_SCOPE_DEVICE,
    }))
}

async fn risk_write(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let request: RiskRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let scope = match risk_scope(request.scope.as_deref()) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let target = match risk_target(request.target.as_deref()) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let now = unix_secs();
    let admin = principal.label();
    match request.action.as_str() {
        "restrict" => {
            let duration = request
                .duration_seconds
                .unwrap_or(DEFAULT_RISK_DURATION_SECS);
            if !(MIN_RISK_DURATION_SECS..=MAX_RISK_DURATION_SECS).contains(&duration) {
                return api::bad_request(
                    "invalid_request",
                    format!(
                        "`duration_seconds` must be between {MIN_RISK_DURATION_SECS} and {MAX_RISK_DURATION_SECS}"
                    ),
                );
            }
            let reason = request.reason.unwrap_or_default().trim().to_string();
            if reason.len() > MAX_RISK_REASON_BYTES {
                return api::bad_request(
                    "invalid_request",
                    format!("`reason` must be at most {MAX_RISK_REASON_BYTES} bytes"),
                );
            }
            let expires_at = now.saturating_add(duration);
            match state.store.admin_upsert_risk_rule(
                &scope,
                &target,
                &reason,
                Some(expires_at),
                admin,
                now,
            ) {
                Ok(rule) => {
                    if let Err(error) = state.store.admin_audit(
                        now,
                        admin,
                        "risk.restrict",
                        &target,
                        &format!(
                            "scope={scope} expires_at={expires_at} reason_len={}",
                            reason.len()
                        ),
                        None,
                    ) {
                        eprintln!("[sglink-server] admin audit (risk.restrict) failed: {error}");
                    }
                    api::ok_json(json!({"ok": true, "rule": rule}))
                }
                Err(error) => store_error("risk upsert", error),
            }
        }
        "clear" => match state.store.admin_delete_risk_rule(&scope, &target) {
            Ok(removed) => {
                if removed
                    && let Err(error) = state.store.admin_audit(
                        now,
                        admin,
                        "risk.clear",
                        &target,
                        &format!("scope={scope}"),
                        None,
                    )
                {
                    eprintln!("[sglink-server] admin audit (risk.clear) failed: {error}");
                }
                api::ok_json(json!({"ok": true, "removed": removed}))
            }
            Err(error) => store_error("risk delete", error),
        },
        other => api::bad_request(
            "invalid_action",
            format!("unknown risk action {other:?}; expected restrict | clear"),
        ),
    }
}

// ---------------------------------------------------------------------------
// 设备数据请求（查询 / 导出 / 清理）
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct DeviceDataRequest {
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    request_ref: Option<String>,
    #[serde(default)]
    admin_password: Option<String>,
    #[serde(default)]
    human_verified: bool,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    confirm_device_id: Option<String>,
}

fn validate_request_ref(request_ref: Option<&str>) -> Result<Option<String>, Response> {
    let Some(raw) = request_ref else {
        return Ok(None);
    };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > MAX_REQUEST_REF_BYTES {
        return Err(api::bad_request(
            "invalid_request",
            format!("`request_ref` must be at most {MAX_REQUEST_REF_BYTES} bytes"),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(api::bad_request(
            "invalid_request",
            "`request_ref` must not contain control characters",
        ));
    }
    Ok(Some(value.to_string()))
}

/// 敏感操作检查：配置了密码登录时，调用方必须
/// 重新输入管理密码。仅用 bearer 的部署没有密码可
/// 校验，token 本身已经是唯一的管理凭据。
fn require_elevation(state: &AppState, password: Option<&str>) -> Result<(), Response> {
    if !state.admin.password_login_enabled() {
        return Ok(());
    }
    let Some(password) = password.filter(|value| !value.is_empty()) else {
        return Err(api::error_response(
            StatusCode::FORBIDDEN,
            "reauth_required",
            "enter the admin password to confirm this action",
        ));
    };
    if !state.admin.verify_password(password) {
        return Err(api::error_response(
            StatusCode::FORBIDDEN,
            "invalid_admin_password",
            "admin password is incorrect",
        ));
    }
    Ok(())
}

/// 服务端为某个设备 id 存储的内容摘要。SgLink 只保留
/// 注册行（name/platform/version/owner/last_seen）；没有
/// 设备侧历史表，payload 中也对此作了说明。
fn device_data_summary(state: &AppState, device_id: &str, now: u64) -> Result<Value, Response> {
    let rows = device_rows(state)?;
    let matching: Vec<&DeviceRow> = rows
        .iter()
        .filter(|row| row.device_id == device_id)
        .collect();
    let online = matching.iter().any(|row| row.online);
    let connections = matching
        .iter()
        .map(|row| row.connections)
        .max()
        .unwrap_or(0);
    let registrations: Vec<Value> = matching
        .iter()
        .filter(|row| row.user_id.is_some())
        .map(|row| {
            json!({
                "user_id": row.user_id,
                "username": row.owner_username,
                "email": row.owner_email,
                "name": row.name,
                "platform": row.platform,
                "app_version": row.app_version,
                "created_at": row.created_at,
                "updated_at": row.updated_at,
                "last_seen_at": row.last_seen_at,
            })
        })
        .collect();
    Ok(json!({
        "device_id": device_id,
        "queried_at": now,
        "found": !registrations.is_empty(),
        "online": online,
        "connections": connections,
        "registrations": registrations,
        "note": "服务器只保存设备的登记信息（名称、平台、版本、归属账号、最近活跃时间）；不保存设备端历史数据或文件。",
    }))
}

fn device_data_request(body: &[u8]) -> Result<(DeviceDataRequest, String), Response> {
    let request: DeviceDataRequest = api::parse_json_body(body)?;
    let device_id = request.device_id.trim().to_string();
    if let Err(reason) = api::validate_device_id(&device_id) {
        return Err(api::bad_request(
            "invalid_request",
            format!("`device_id` is not valid: {reason}"),
        ));
    }
    Ok((request, device_id))
}

async fn device_data_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = authorize_write(&state, &headers) {
        // 该查询是只读的，但仍是 POST：Cookie 会话仍须
        // 证明自己来自控制台（CSRF），而 bearer 调用可直接通过。
        return response;
    }
    let (request, device_id) = match device_data_request(&body) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let request_ref = match validate_request_ref(request.request_ref.as_deref()) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let now = unix_secs();
    let summary = match device_data_summary(&state, &device_id, now) {
        Ok(summary) => summary,
        Err(response) => return response,
    };
    api::ok_json(json!({
        "ok": true,
        "request_ref": request_ref,
        "summary": summary,
    }))
}

async fn device_data_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let (request, device_id) = match device_data_request(&body) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let request_ref = match validate_request_ref(request.request_ref.as_deref()) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !request.human_verified {
        return api::bad_request(
            "human_verification_required",
            "tick the human-verification checkbox before exporting device data",
        );
    }
    if let Err(response) = require_elevation(&state, request.admin_password.as_deref()) {
        return response;
    }
    let now = unix_secs();
    let summary = match device_data_summary(&state, &device_id, now) {
        Ok(summary) => summary,
        Err(response) => return response,
    };
    let admin = principal.label();
    let detail = format!(
        "request_ref={} registrations={}",
        request_ref.as_deref().unwrap_or("-"),
        summary["registrations"].as_array().map_or(0, Vec::len)
    );
    if let Err(error) = state.store.admin_audit(
        now,
        admin,
        "device_data.export",
        &device_id,
        &detail,
        request_ref.as_deref(),
    ) {
        eprintln!("[sglink-server] admin audit (device_data.export) failed: {error}");
    }
    api::ok_json(json!({
        "ok": true,
        "exported_at": now,
        "exported_by": admin,
        "request_ref": request_ref,
        "data": summary,
    }))
}

async fn device_data_cleanup(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let (request, device_id) = match device_data_request(&body) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let request_ref = match validate_request_ref(request.request_ref.as_deref()) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let scope = request.scope.as_deref().unwrap_or("history").trim();
    if !matches!(scope, "history" | "history_and_identity") {
        return api::bad_request(
            "invalid_scope",
            format!("`scope` must be history | history_and_identity, got {scope:?}"),
        );
    }
    if request.confirm_device_id.as_deref().map(str::trim) != Some(device_id.as_str()) {
        return api::bad_request(
            "confirmation_mismatch",
            "type the device id into `confirm_device_id` to confirm the cleanup",
        );
    }
    if let Err(response) = require_elevation(&state, request.admin_password.as_deref()) {
        return response;
    }
    let now = unix_secs();
    let admin = principal.label();
    if scope == "history" {
        if let Err(error) = state.store.admin_audit(
            now,
            admin,
            "device_data.cleanup",
            &device_id,
            "scope=history removed=0",
            request_ref.as_deref(),
        ) {
            eprintln!("[sglink-server] admin audit (device_data.cleanup) failed: {error}");
        }
        return api::ok_json(json!({
            "ok": true,
            "scope": scope,
            "removed_devices": 0,
            "removed_sessions": 0,
            "note": "服务器不保存设备端历史数据（没有历史表），本次没有删除任何记录。要移除设备登记/归属信息，请选择「历史+身份」。",
        }));
    }
    // history_and_identity：只有离线的设备才能被移除。
    if state.signal.lookup(&device_id).is_some() {
        return api::error_response(
            StatusCode::CONFLICT,
            "device_online",
            "device is online (has active signaling connections); disconnect it before cleanup",
        );
    }
    let removed = match state.store.admin_delete_devices_by_device_id(&device_id) {
        Ok(removed) => removed,
        Err(error) => return store_error("device cleanup", error),
    };
    if let Err(error) = state.store.admin_audit(
        now,
        admin,
        "device_data.cleanup",
        &device_id,
        &format!("scope=history_and_identity removed={removed}"),
        request_ref.as_deref(),
    ) {
        eprintln!("[sglink-server] admin audit (device_data.cleanup) failed: {error}");
    }
    api::ok_json(json!({
        "ok": true,
        "scope": scope,
        "removed_devices": removed,
        "removed_sessions": 0,
        "note": "已移除该设备 ID 的全部登记记录（所有归属账号）。账号会话不受影响。",
    }))
}

// ---------------------------------------------------------------------------
// 审计日志
// ---------------------------------------------------------------------------

async fn audit_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let limit = match parse_limit(&params, "limit", 50, MAX_PAGE_LIMIT) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    match state.store.admin_list_audit(limit) {
        Ok(audit) => api::ok_json(json!({"ok": true, "audit": audit})),
        Err(error) => store_error("audit list", error),
    }
}
