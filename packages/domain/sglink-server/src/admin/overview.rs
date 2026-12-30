// SPDX-License-Identifier: AGPL-3.0-or-later
//! 概览与旧版统计端点：合并设备目录、实时信令与 TURN 状态。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::api;
use crate::config::Role;
use crate::state::AppState;
use crate::turn::TURN_RATE_LIMIT;
use crate::unix_secs;

use super::auth::{authorize, store_error};
use super::constants::{MAX_PAGE_LIMIT, OVERVIEW_DEVICE_LIMIT, SERVER_VERSION};
use super::devices::{device_row_matches_search, device_rows, sort_device_rows};
use super::query::{paginate, param, parse_limit, parse_offset, parse_order};

// ---------------------------------------------------------------------------
// 概览
// ---------------------------------------------------------------------------

pub(super) async fn overview(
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
// 旧版兼容：stats（+ 可选查询参数）
// ---------------------------------------------------------------------------

pub(super) async fn stats(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
