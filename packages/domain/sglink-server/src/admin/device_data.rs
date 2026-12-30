// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端设备数据请求：查询 / 导出 / 清理，含再认证与审计记录。

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;
use crate::state::AppState;
use crate::unix_secs;

use super::auth::{authorize_write, store_error};
use super::constants::MAX_REQUEST_REF_BYTES;
use super::devices::{DeviceRow, device_rows};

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

pub(super) async fn device_data_query(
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

pub(super) async fn device_data_export(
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

pub(super) async fn device_data_cleanup(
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
