// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设备 API：注册/更新设备、列出调用方的设备，以及获取
//! 单个设备。每个设备都属于已认证的用户；其他用户的
//! 设备 id 视同「未找到」。
//!
//! `online` 通过匹配 `device_id` 从内存中的 WebSocket 信令目录推导，
//! 而不是来自任何已认证的在线状态声明。WS
//! `register` 仍不需要认证，也不会碰数据库。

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

/// 构建挂载在 9585 监听上的设备路由。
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

/// 面向用户的 API 返回的设备行，带有实时在线状态。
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

/// 未提供该字段时为 `None`；否则经 trim 的名称必须
/// 非空、最多 128 个字符且不含控制字符。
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
