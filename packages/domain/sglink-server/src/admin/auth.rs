// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端认证与 CSRF：Bearer token、Cookie 会话、写请求保护，
//! 以及登录 / 登出 / 会话信息端点。

use std::net::SocketAddr;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::admin_auth::{ADMIN_SESSION_COOKIE, AdminSession};
use crate::api;
use crate::state::AppState;
use crate::unix_secs;

use super::constants::SERVER_VERSION;

// ---------------------------------------------------------------------------
// 认证与 CSRF
// ---------------------------------------------------------------------------

/// 调用管理端点的主体。
pub(super) enum AdminPrincipal {
    /// `Authorization: Bearer <token>` 或 `X-Admin-Token: <token>`。
    Bearer,
    /// 由 `POST /api/admin/login` 创建的 Cookie 会话。
    Session(AdminSession),
}

impl AdminPrincipal {
    /// 记录到审计日志的标签。
    pub(super) fn label(&self) -> &str {
        match self {
            Self::Bearer => "bearer",
            Self::Session(session) => session.username.as_str(),
        }
    }
}

/// 是否至少配置了一种管理凭据。若没有，所有
/// 管理 API 路由都返回 `503 admin_disabled`。
pub(super) fn admin_configured(state: &AppState) -> bool {
    token_configured(state) || state.admin.password_login_enabled()
}

pub(super) fn token_configured(state: &AppState) -> bool {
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
pub(super) fn authorize(state: &AppState, headers: &HeaderMap) -> Result<AdminPrincipal, Response> {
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
pub(super) fn authorize_write(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminPrincipal, Response> {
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

pub(super) fn store_error(context: &str, error: impl std::fmt::Display) -> Response {
    eprintln!("[sglink-server] admin {context} failed: {error}");
    api::internal_error()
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

pub(super) async fn login(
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

pub(super) async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
pub(super) async fn session_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
pub(super) async fn data_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
