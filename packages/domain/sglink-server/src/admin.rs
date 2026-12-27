// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admin API served on the 9588 listener.
//!
//! Every `/api/admin/*` route requires the shared admin token from
//! `SGLINK_ADMIN_TOKEN`, supplied either as `Authorization: Bearer <token>`
//! or `X-Admin-Token: <token>`. When no token is configured the API answers
//! `503 admin_disabled` (the static console page and `/health` stay up).
//! The static HTML console itself is public because it contains no data; the
//! browser asks the operator for the token and sends it from the input box.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use serde::Serialize;
use serde_json::json;

use crate::api;
use crate::db::{AdminDeviceRecord, DeviceRecord};
use crate::state::AppState;
use crate::unix_secs;

/// Build the admin API routes; mounted on the 9588 listener only.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/stats", get(stats))
        .route("/api/admin/users", get(users))
        .route("/api/admin/devices", get(devices))
}

/// Check that the request carries the configured admin token.
fn check_admin(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(expected) = state
        .admin_token
        .as_deref()
        .filter(|token| !token.is_empty())
    else {
        return Err(api::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "admin_disabled",
            "admin API is disabled: set SGLINK_ADMIN_TOKEN and restart the admin listener",
        ));
    };
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(token) = api::bearer_token(headers) {
        candidates.push(token);
    }
    if let Some(token) = headers
        .get("x-admin-token")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        candidates.push(token);
    }
    if candidates
        .iter()
        .any(|token| api::constant_time_eq(token.as_bytes(), expected.as_bytes()))
    {
        return Ok(());
    }
    let mut response = api::error_response(
        StatusCode::UNAUTHORIZED,
        "admin_unauthorized",
        "missing or invalid admin token; send `Authorization: Bearer <token>` or `X-Admin-Token: <token>`",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"sglink-admin\""),
    );
    Err(response)
}

async fn stats(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = check_admin(&state, &headers) {
        return response;
    }
    let now = unix_secs();
    let counts = match state.store.counts(now) {
        Ok(counts) => counts,
        Err(error) => {
            eprintln!("[sglink-server] admin stats failed: {error}");
            return api::internal_error();
        }
    };
    api::ok_json(json!({
        "ok": true,
        "users": counts.users,
        "devices": counts.devices,
        "online_devices": state.signal.online_devices(),
        "active_sessions": counts.active_sessions,
        "turn_configured": state.turn.secret.is_some(),
        "admin_configured": true,
        "role": state.role.as_str(),
        "time": now,
        "uptime_secs": state.started_at.elapsed().as_secs(),
    }))
}

async fn users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = check_admin(&state, &headers) {
        return response;
    }
    match state.store.admin_list_users(unix_secs()) {
        Ok(users) => api::ok_json(json!({"ok": true, "users": users})),
        Err(error) => {
            eprintln!("[sglink-server] admin user list failed: {error}");
            api::internal_error()
        }
    }
}

/// Admin device row: storage fields plus owner identity and live presence.
#[derive(Debug, Serialize)]
struct AdminDeviceView {
    #[serde(flatten)]
    device: DeviceRecord,
    email: String,
    username: String,
    online: bool,
}

impl AdminDeviceView {
    fn new(state: &AppState, record: AdminDeviceRecord) -> Self {
        let online = state.signal.lookup(&record.device.device_id).is_some();
        Self {
            device: record.device,
            email: record.email,
            username: record.username,
            online,
        }
    }
}

async fn devices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = check_admin(&state, &headers) {
        return response;
    }
    match state.store.admin_list_devices() {
        Ok(devices) => {
            let views: Vec<AdminDeviceView> = devices
                .into_iter()
                .map(|record| AdminDeviceView::new(&state, record))
                .collect();
            api::ok_json(json!({"ok": true, "devices": views}))
        }
        Err(error) => {
            eprintln!("[sglink-server] admin device list failed: {error}");
            api::internal_error()
        }
    }
}
