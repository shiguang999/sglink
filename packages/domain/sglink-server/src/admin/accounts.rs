// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号目录：用户列表与账号登录会话查询端点（旧版兼容）。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::api;
use crate::db::AdminUserRecord;
use crate::state::AppState;
use crate::unix_secs;

use super::auth::{authorize, store_error};
use super::constants::MAX_PAGE_LIMIT;
use super::query::{paginate, param, parse_offset, parse_optional_limit, parse_order};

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

pub(super) async fn users(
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

/// `GET /api/admin/sessions` —— 账号登录会话（绝不返回 token 哈希）。
pub(super) async fn account_sessions(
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
