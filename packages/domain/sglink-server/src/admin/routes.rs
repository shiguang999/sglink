// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理 API 路由表：把各能力模块的处理器挂到 `/api/admin/*`。

use axum::Router;
use axum::routing::{get, post};

use crate::state::AppState;

use super::accounts::{account_sessions, users};
use super::announcements::{announcements_list, announcements_write};
use super::audit::audit_list;
use super::auth::{data_session, login, logout, session_info};
use super::device_data::{device_data_cleanup, device_data_export, device_data_query};
use super::devices::devices;
use super::overview::{overview, stats};
use super::resources::resources;
use super::risk::{risk_list, risk_write};
use super::settings::settings;

/// 构建管理 API 路由；仅挂载在 9588 监听上。
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/login", post(login))
        .route("/api/admin/logout", post(logout))
        .route("/api/admin/session", get(session_info))
        .route("/api/admin/data-session", get(data_session))
        .route("/api/admin/overview", get(overview))
        .route("/api/admin/resources", get(resources))
        .route("/api/admin/stats", get(stats))
        .route("/api/admin/users", get(users))
        .route("/api/admin/devices", get(devices))
        .route("/api/admin/sessions", get(account_sessions))
        .route("/api/admin/settings", get(settings))
        .route(
            "/api/admin/announcements",
            get(announcements_list).post(announcements_write),
        )
        .route("/api/admin/risk", get(risk_list).post(risk_write))
        .route("/api/admin/device-data/query", post(device_data_query))
        .route("/api/admin/device-data/export", post(device_data_export))
        .route("/api/admin/device-data/cleanup", post(device_data_cleanup))
        .route("/api/admin/audit", get(audit_list))
}
