// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端审计日志查询端点。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::api;
use crate::state::AppState;

use super::auth::{authorize, store_error};
use super::constants::MAX_PAGE_LIMIT;
use super::query::parse_limit;

// ---------------------------------------------------------------------------
// 审计日志
// ---------------------------------------------------------------------------

pub(super) async fn audit_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let limit = match parse_limit(&params, "limit", 50, MAX_PAGE_LIMIT) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    match state.store.admin_list_audit(limit) {
        Ok(audit) => api::ok_json(json!({"ok": true, "audit": audit})),
        Err(error) => store_error("audit list", error),
    }
}
