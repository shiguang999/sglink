// SPDX-License-Identifier: AGPL-3.0-or-later
//! Placeholder admin (9588/TCP) and web client (9589/TCP) listeners for WP4.
//!
//! Each serves one static HTML page (also on its v5/v7 path alias) plus
//! `/health`. The real admin API and browser client arrive in later sprints.

use std::time::Instant;

use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::Value;

use crate::config::Role;
use crate::health_json;

const ADMIN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SgLink 管理台 — 占位</title>
<style>
body { margin: 0; background: #0f172a; color: #e2e8f0; font-family: system-ui, -apple-system, "Segoe UI", sans-serif; }
main { max-width: 40rem; margin: 4rem auto; padding: 2rem; background: #1e293b; border-radius: 0.75rem; }
h1 { margin-top: 0; font-size: 1.5rem; }
p { line-height: 1.7; }
code { background: #0f172a; padding: 0.1rem 0.35rem; border-radius: 0.25rem; }
a { color: #93c5fd; }
</style>
</head>
<body>
<main>
<h1>SgLink 管理台 — 占位</h1>
<p>WP4 占位页：管理台服务已在 <code>9588/TCP</code> 就绪。账号、设备档案、会话与审计等管理 API / 前端将在后续 Sprint 接入。</p>
<p>健康检查：<a href="/health"><code>/health</code></a></p>
</main>
</body>
</html>
"#;

const WEB_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SgLink Web 客户端 — 占位</title>
<style>
body { margin: 0; background: #0f172a; color: #e2e8f0; font-family: system-ui, -apple-system, "Segoe UI", sans-serif; }
main { max-width: 40rem; margin: 4rem auto; padding: 2rem; background: #1e293b; border-radius: 0.75rem; }
h1 { margin-top: 0; font-size: 1.5rem; }
p { line-height: 1.7; }
code { background: #0f172a; padding: 0.1rem 0.35rem; border-radius: 0.25rem; }
a { color: #93c5fd; }
</style>
</head>
<body>
<main>
<h1>SgLink Web 客户端 — 占位</h1>
<p>WP4 占位页：Web 客户端服务已在 <code>9589/TCP</code> 就绪。浏览器原生 WebRTC 控制端（WP9）将在后续 Sprint 接入。</p>
<p>健康检查：<a href="/health"><code>/health</code></a></p>
</main>
</body>
</html>
"#;

#[derive(Clone, Copy, Debug)]
struct PageState {
    role: Role,
    started_at: Instant,
}

/// Build the router served on the 9588/TCP admin placeholder listener.
pub(crate) fn admin_router(role: Role, started_at: Instant) -> Router {
    Router::new()
        .route("/", get(admin_index))
        .route("/admin", get(admin_index))
        .route("/health", get(admin_health))
        .with_state(PageState { role, started_at })
}

/// Build the router served on the 9589/TCP web placeholder listener.
pub(crate) fn web_router(role: Role, started_at: Instant) -> Router {
    Router::new()
        .route("/", get(web_index))
        .route("/app", get(web_index))
        .route("/health", get(web_health))
        .with_state(PageState { role, started_at })
}

async fn admin_index() -> Html<&'static str> {
    Html(ADMIN_HTML)
}

async fn web_index() -> Html<&'static str> {
    Html(WEB_HTML)
}

async fn admin_health(State(state): State<PageState>) -> Json<Value> {
    Json(health_json("sglink-admin", state.role, state.started_at))
}

async fn web_health(State(state): State<PageState>) -> Json<Value> {
    Json(health_json("sglink-web", state.role, state.started_at))
}
