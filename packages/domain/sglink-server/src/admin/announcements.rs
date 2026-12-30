// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端公告：列表与 create / update / publish / unpublish / delete 写入。

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;

use crate::api;
use crate::db::AnnouncementWriteError;
use crate::state::AppState;
use crate::unix_secs;

use super::auth::{authorize, authorize_write, store_error};
use super::constants::{MAX_ANNOUNCEMENT_BODY_BYTES, MAX_ANNOUNCEMENT_TITLE_BYTES};

// ---------------------------------------------------------------------------
// 公告
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct AnnouncementRequest {
    action: String,
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    revision: Option<u64>,
}

fn validate_announcement_title(title: &str) -> Result<String, Response> {
    let title = title.trim();
    if title.is_empty() {
        return Err(api::bad_request(
            "invalid_title",
            "announcement title must not be empty",
        ));
    }
    if title.len() > MAX_ANNOUNCEMENT_TITLE_BYTES {
        return Err(api::bad_request(
            "invalid_title",
            format!("announcement title must be at most {MAX_ANNOUNCEMENT_TITLE_BYTES} bytes"),
        ));
    }
    Ok(title.to_string())
}

fn validate_announcement_body(body: &str) -> Result<String, Response> {
    if body.len() > MAX_ANNOUNCEMENT_BODY_BYTES {
        return Err(api::bad_request(
            "invalid_body",
            format!("announcement body must be at most {MAX_ANNOUNCEMENT_BODY_BYTES} bytes"),
        ));
    }
    Ok(body.to_string())
}

fn validate_announcement_status(status: &str) -> Result<String, Response> {
    match status {
        "draft" | "published" => Ok(status.to_string()),
        other => Err(api::bad_request(
            "invalid_status",
            format!("announcement status must be draft | published, got {other:?}"),
        )),
    }
}

fn announcement_write_error(error: AnnouncementWriteError) -> Response {
    match error {
        AnnouncementWriteError::NotFound => api::error_response(
            StatusCode::NOT_FOUND,
            "announcement_not_found",
            "announcement does not exist (it may have been deleted)",
        ),
        AnnouncementWriteError::RevisionConflict { current_revision } => api::json_response(
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "error": "stale_announcement",
                "message": "announcement was changed by someone else; reload the list and retry",
                "current_revision": current_revision,
            }),
        ),
        AnnouncementWriteError::Store(error) => store_error("announcement write", error),
    }
}

pub(super) async fn announcements_list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    match state.store.admin_list_announcements() {
        Ok(announcements) => {
            let total = announcements.len();
            api::ok_json(json!({"ok": true, "announcements": announcements, "total": total}))
        }
        Err(error) => store_error("announcement list", error),
    }
}

fn required_id_revision(request: &AnnouncementRequest) -> Result<(i64, u64), Response> {
    let id = request
        .id
        .ok_or_else(|| api::bad_request("invalid_request", "`id` is required"))?;
    let revision = request
        .revision
        .ok_or_else(|| api::bad_request("invalid_request", "`revision` is required"))?;
    Ok((id, revision))
}

pub(super) async fn announcements_write(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let request: AnnouncementRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let now = unix_secs();
    let admin = principal.label();
    let audit = |action: &str, target: &str, detail: &str| {
        if let Err(error) = state
            .store
            .admin_audit(now, admin, action, target, detail, None)
        {
            eprintln!("[sglink-server] admin audit ({action}) failed: {error}");
        }
    };
    match request.action.as_str() {
        "create" => {
            let title = match validate_announcement_title(request.title.as_deref().unwrap_or("")) {
                Ok(title) => title,
                Err(response) => return response,
            };
            let body = match validate_announcement_body(request.body.as_deref().unwrap_or("")) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let status =
                match validate_announcement_status(request.status.as_deref().unwrap_or("draft")) {
                    Ok(status) => status,
                    Err(response) => return response,
                };
            match state
                .store
                .admin_create_announcement(&title, &body, &status, now)
            {
                Ok(announcement) => {
                    audit(
                        "announcement.create",
                        &announcement.id.to_string(),
                        &format!("status={status}"),
                    );
                    api::ok_json(json!({"ok": true, "announcement": announcement}))
                }
                Err(error) => store_error("announcement create", error),
            }
        }
        "update" | "publish" | "unpublish" => {
            let (id, revision) = match required_id_revision(&request) {
                Ok(pair) => pair,
                Err(response) => return response,
            };
            let current = match state.store.admin_get_announcement(id) {
                Ok(Some(current)) => current,
                Ok(None) => {
                    return api::error_response(
                        StatusCode::NOT_FOUND,
                        "announcement_not_found",
                        "announcement does not exist (it may have been deleted)",
                    );
                }
                Err(error) => return store_error("announcement read", error),
            };
            let (title, body_text, status, action) = match request.action.as_str() {
                "update" => {
                    let title = match validate_announcement_title(
                        request.title.as_deref().unwrap_or(&current.title),
                    ) {
                        Ok(title) => title,
                        Err(response) => return response,
                    };
                    let body_text = match validate_announcement_body(
                        request.body.as_deref().unwrap_or(&current.body),
                    ) {
                        Ok(body) => body,
                        Err(response) => return response,
                    };
                    let status = match validate_announcement_status(
                        request.status.as_deref().unwrap_or(&current.status),
                    ) {
                        Ok(status) => status,
                        Err(response) => return response,
                    };
                    (title, body_text, status, "announcement.update")
                }
                "publish" => (
                    current.title.clone(),
                    current.body.clone(),
                    "published".to_string(),
                    "announcement.publish",
                ),
                _ => (
                    current.title.clone(),
                    current.body.clone(),
                    "draft".to_string(),
                    "announcement.unpublish",
                ),
            };
            match state
                .store
                .admin_update_announcement(id, &title, &body_text, &status, revision, now)
            {
                Ok(announcement) => {
                    audit(action, &id.to_string(), &format!("status={status}"));
                    api::ok_json(json!({"ok": true, "announcement": announcement}))
                }
                Err(error) => announcement_write_error(error),
            }
        }
        "delete" => {
            let (id, revision) = match required_id_revision(&request) {
                Ok(pair) => pair,
                Err(response) => return response,
            };
            match state.store.admin_delete_announcement(id, revision) {
                Ok(()) => {
                    audit("announcement.delete", &id.to_string(), "");
                    api::ok_json(json!({"ok": true, "deleted": id}))
                }
                Err(error) => announcement_write_error(error),
            }
        }
        other => api::bad_request(
            "invalid_action",
            format!(
                "unknown announcement action {other:?}; expected create | update | publish | unpublish | delete"
            ),
        ),
    }
}
