// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端资源端点：本进程资源采样、实时信令连接数与中继会话数。

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Serialize;
use serde_json::json;

use crate::api;
use crate::config::Role;
use crate::state::AppState;

use super::auth::authorize;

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

pub(super) async fn resources(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
