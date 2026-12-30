// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端设备目录：SQLite 注册记录与实时 `SignalHub` 在线状态的合并，
//! 以及旧版设备列表端点（支持筛选/排序/分页）。

use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Serialize;
use serde_json::json;

use crate::api;
use crate::db::{AdminDeviceRecord, DeviceRecord};
use crate::state::AppState;

use super::auth::{authorize, store_error};
use super::constants::MAX_PAGE_LIMIT;
use super::query::{paginate, param, parse_offset, parse_optional_limit, parse_order};

// ---------------------------------------------------------------------------
// 概览与设备数据共用的设备目录
// ---------------------------------------------------------------------------

/// 合并后设备表（SQLite 注册记录 + 实时 SignalHub）的一行。
#[derive(Debug, Clone, Serialize)]
pub(super) struct DeviceRow {
    pub(super) device_id: String,
    pub(super) online: bool,
    pub(super) connections: usize,
    pub(super) user_id: Option<i64>,
    pub(super) owner_username: Option<String>,
    pub(super) owner_email: Option<String>,
    pub(super) name: Option<String>,
    pub(super) platform: Option<String>,
    pub(super) app_version: Option<String>,
    pub(super) created_at: Option<u64>,
    pub(super) updated_at: Option<u64>,
    pub(super) last_seen_at: Option<u64>,
}

/// 把 SQLite 中已注册的设备与 `SignalHub` 的实时设备合并。
/// 从未注册过的在线设备（匿名 Web id 等）只带有
/// `device_id`/`online`/`connections`；已注册但离线的
/// 设备保留其元数据，且 `connections == 0`。
pub(super) fn device_rows(state: &AppState) -> Result<Vec<DeviceRow>, Response> {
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

pub(super) fn device_row_matches_search(row: &DeviceRow, needle: &str) -> bool {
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

pub(super) fn sort_device_rows(rows: &mut [DeviceRow], sort: &str, order: &str) {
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

pub(super) async fn devices(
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
