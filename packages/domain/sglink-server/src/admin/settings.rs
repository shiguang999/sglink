// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端只读设置端点：服务端、管理认证、TURN 与中继配置摘要。

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::admin_auth::{
    LOGIN_FAILURE_LIMIT_GLOBAL, LOGIN_FAILURE_LIMIT_PER_IP, LOGIN_FAILURE_WINDOW,
};
use crate::api;
use crate::state::AppState;
use crate::turn::TURN_RATE_LIMIT;
use crate::unix_secs;

use super::auth::{authorize, token_configured};
use super::constants::SERVER_VERSION;

// ---------------------------------------------------------------------------
// 设置（只读）
// ---------------------------------------------------------------------------

pub(super) async fn settings(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
