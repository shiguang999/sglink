// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device API: register/update a device, list the caller's devices and fetch
//! one device. Every device is owned by the authenticated user; another user's
//! device id behaves as "not found".
//!
//! `online` is derived from the in-memory WebSocket signaling directory by
//! matching `device_id`, not from any authenticated presence statement. WS
//! `register` remains unauthenticated and does not touch the database.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;

use crate::api;
use crate::auth::require_user;
use crate::db::{DeviceRecord, DeviceUpsert};
use crate::state::AppState;
use crate::unix_secs;

/// Build the device routes mounted on the 9585 listener.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/devices", get(list_devices).post(upsert_device))
        .route("/api/devices/{id}", get(get_device))
}

#[derive(Debug, Deserialize)]
struct DeviceRequest {
    #[serde(alias = "id")]
    device_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    app_version: Option<String>,
}

/// A device row as returned by the user-facing API, with live presence.
#[derive(Debug, Serialize)]
struct DeviceView {
    #[serde(flatten)]
    device: DeviceRecord,
    online: bool,
}

impl DeviceView {
    fn new(state: &AppState, device: DeviceRecord) -> Self {
        let online = state.signal.lookup(&device.device_id).is_some();
        Self { device, online }
    }
}

async fn upsert_device(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let request: DeviceRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    if let Err(message) = api::validate_device_id(&request.device_id) {
        return api::bad_request("invalid_device_id", message);
    }
    let name = match request
        .name
        .as_deref()
        .map(validate_optional_name)
        .transpose()
    {
        Ok(name) => name,
        Err(message) => return api::bad_request("invalid_name", message),
    };
    let platform = match request
        .platform
        .as_deref()
        .map(|value| validate_optional_text("platform", value, 64))
        .transpose()
    {
        Ok(platform) => platform,
        Err(message) => return api::bad_request("invalid_platform", message),
    };
    let app_version = match request
        .app_version
        .as_deref()
        .map(|value| validate_optional_text("app_version", value, 32))
        .transpose()
    {
        Ok(app_version) => app_version,
        Err(message) => return api::bad_request("invalid_app_version", message),
    };

    let update = DeviceUpsert {
        device_id: request.device_id,
        name,
        platform,
        app_version,
    };
    match state.store.upsert_device(user.id, &update, unix_secs()) {
        Ok((device, created)) => {
            let view = DeviceView::new(&state, device);
            api::ok_json(json!({
                "ok": true,
                "created": created,
                "device": view,
            }))
        }
        Err(error) => {
            eprintln!("[sglink-server] device upsert failed: {error}");
            api::internal_error()
        }
    }
}

async fn list_devices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    match state.store.list_devices(user.id) {
        Ok(devices) => {
            let views: Vec<DeviceView> = devices
                .into_iter()
                .map(|device| DeviceView::new(&state, device))
                .collect();
            api::ok_json(json!({"ok": true, "devices": views}))
        }
        Err(error) => {
            eprintln!("[sglink-server] device list failed: {error}");
            api::internal_error()
        }
    }
}

async fn get_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(user) => user,
        Err(response) => return response,
    };
    match state.store.get_device(user.id, &device_id) {
        Ok(Some(device)) => {
            let view = DeviceView::new(&state, device);
            api::ok_json(json!({"ok": true, "device": view}))
        }
        Ok(None) => api::error_response(
            StatusCode::NOT_FOUND,
            "device_not_found",
            format!("device `{device_id}` is not registered for this account"),
        ),
        Err(error) => {
            eprintln!("[sglink-server] device lookup failed: {error}");
            api::internal_error()
        }
    }
}

/// `None` when the field was not supplied; otherwise the trimmed name must be
/// non-empty, at most 128 characters and control-character free.
fn validate_optional_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("name must not be empty when supplied");
    }
    if name.chars().count() > 128 {
        return Err("name must be at most 128 characters");
    }
    if name.chars().any(char::is_control) {
        return Err("name must not contain control characters");
    }
    Ok(name.to_string())
}

fn validate_optional_text(
    field: &str,
    raw: &str,
    max_chars: usize,
) -> Result<String, &'static str> {
    let value = raw.trim();
    if value.chars().count() > max_chars {
        return Err(match field {
            "platform" => "platform must be at most 64 characters",
            _ => "app_version must be at most 32 characters",
        });
    }
    if value.chars().any(char::is_control) {
        return Err(match field {
            "platform" => "platform must not contain control characters",
            _ => "app_version must not contain control characters",
        });
    }
    Ok(value.to_string())
}
