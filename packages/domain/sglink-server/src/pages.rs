// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTML pages for the admin listener (9588) and the real web client listener
//! (9589), plus their `/health` endpoints.
//!
//! The 9588 console is a dependency-free single-page app split across
//! `src/admin/web/{index.html,admin.css,admin.js}` and embedded with
//! `include_str!`. The shell is public and carries no data; every API response
//! behind it needs a login cookie (account/password from the environment) or
//! the admin bearer token. No external CDNs, fonts or inline scripts are used.
//!
//! The 9589 listener serves the static SgLink web client from `apps/web-v7/`
//! (`index.html`, `app.js`, `styles.css`, `favicon.svg`). The files are pure
//! static (no build step) and compiled into the binary with `include_str!`, so
//! running the server binary needs no extra files at runtime. The page talks
//! to the 9585 API/WS on the same host; `signal.rs` adds CORS headers for
//! `/api/*` so the cross-origin (9589 -> 9585) browser requests are allowed.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde_json::Value;

use crate::admin;
use crate::health_json;
use crate::state::AppState;

/// Admin console static files, embedded at compile time. They are plain
/// HTML/CSS/JS with no build step and no external resources; the page shell
/// carries no data and all `/api/admin/*` routes stay authenticated.
const ADMIN_INDEX_HTML: &str = include_str!("admin/web/index.html");
const ADMIN_CSS: &str = include_str!("admin/web/admin.css");
const ADMIN_JS: &str = include_str!("admin/web/admin.js");
const ADMIN_FAVICON_SVG: &str = include_str!("admin/web/favicon.svg");

/// The SgLink web client is maintained as plain files in
/// `apps/web-v7/` and embedded at compile time; there is no frontend build.
const WEB_INDEX_HTML: &str = include_str!("../../../../apps/web-v7/index.html");
const WEB_APP_JS: &str = include_str!("../../../../apps/web-v7/app.js");
const WEB_APP_CSS: &str = include_str!("../../../../apps/web-v7/styles.css");
const WEB_FAVICON_SVG: &str = include_str!("../../../../apps/web-v7/favicon.svg");

/// Content-Security-Policy for the 9588 admin console: scripts/styles are the
/// same-origin `/admin/assets/*` files (no `'unsafe-inline'`), fetches limited
/// to this origin, no framing.
const PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Content-Security-Policy for the 9589 web client: scripts/styles are the
/// same-origin `/app.js` and `/app.css`. `connect-src` must allow the 9585
/// API/WS on the same host and any `?server=host:port` override, hence
/// `http:`/`https:`/`ws:`/`wss:` in addition to `'self'`.
const WEB_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' http: https: ws: wss:; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Build the router served on the 9588/TCP admin listener: the public console
/// shell (all 7 page routes return the same HTML, the client picks the page
/// from `location.pathname`), its embedded static assets, `/health`, and the
/// authenticated `/api/admin/*` API.
pub(crate) fn admin_router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/", get(admin_index))
        .route("/admin", get(admin_index))
        .route("/admin/", get(admin_index))
        .route("/admin/assets/admin.css", get(admin_css))
        .route("/admin/assets/admin.js", get(admin_js))
        .route("/admin/assets/favicon.svg", get(admin_favicon))
        .route("/health", get(admin_health));
    for page in [
        "login",
        "overview",
        "resources",
        "data",
        "risk",
        "announcements",
        "settings",
        "about",
    ] {
        router = router.route(&format!("/admin/{page}"), get(admin_index));
    }
    router.merge(admin::routes()).with_state(state)
}

/// Build the router served on the 9589/TCP web client listener.
///
/// `/` and `/app` serve the client HTML; `/app.js`, `/app.css` and
/// `/favicon.svg` serve the static assets (`/styles.css` is an alias for the
/// CSS file); `/health` stays a JSON health check. Every other path is a 404.
pub(crate) fn web_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(web_index))
        .route("/app", get(web_index))
        .route("/app.js", get(web_app_js))
        .route("/app.css", get(web_app_css))
        .route("/styles.css", get(web_app_css))
        .route("/favicon.svg", get(web_favicon))
        .route("/health", get(web_health))
        .with_state(state)
}

fn html_page(body: &'static str, csp: &'static str) -> Response {
    let mut response = Html(body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Response for one embedded static asset: explicit content type plus the
/// hardening headers that make sense for a script/style/image. Assets are
/// revalidated (`no-cache`) so a rebuilt binary is picked up on reload.
fn web_asset(body: &'static str, content_type: &'static str) -> Response {
    let mut response = Response::new(axum::body::Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn admin_index() -> Response {
    html_page(ADMIN_INDEX_HTML, PAGE_CSP)
}

async fn admin_css() -> Response {
    web_asset(ADMIN_CSS, "text/css; charset=utf-8")
}

async fn admin_js() -> Response {
    web_asset(ADMIN_JS, "text/javascript; charset=utf-8")
}

async fn admin_favicon() -> Response {
    web_asset(ADMIN_FAVICON_SVG, "image/svg+xml; charset=utf-8")
}

async fn web_index() -> Response {
    html_page(WEB_INDEX_HTML, WEB_CSP)
}

async fn web_app_js() -> Response {
    web_asset(WEB_APP_JS, "text/javascript; charset=utf-8")
}

async fn web_app_css() -> Response {
    web_asset(WEB_APP_CSS, "text/css; charset=utf-8")
}

async fn web_favicon() -> Response {
    web_asset(WEB_FAVICON_SVG, "image/svg+xml; charset=utf-8")
}

async fn admin_health(State(state): State<AppState>) -> axum::Json<Value> {
    axum::Json(health_json("sglink-admin", state.role, state.started_at))
}

async fn web_health(State(state): State<AppState>) -> axum::Json<Value> {
    axum::Json(health_json("sglink-web", state.role, state.started_at))
}
