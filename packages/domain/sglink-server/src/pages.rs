// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理监听（9588）与真正的 Web 客户端监听（9589）的 HTML 页面，
//! 以及两者的 `/health` 端点。
//!
//! 9588 控制台是一个无依赖的单页应用，拆分为
//! `src/admin/web/{index.html,admin.css,admin.js}` 并用
//! `include_str!` 嵌入。页面外壳是公开的且不含数据；其后的每个 API 响应
//! 都需要登录 Cookie（环境中的账号/密码）或
//! 管理 bearer token。不使用外部 CDN、字体或内联脚本。
//!
//! 9589 监听从 `apps/web-v7/` 提供静态的 SgLink Web 客户端
//! （`index.html`、`app.js`、`styles.css`、`favicon.svg`）。这些文件是纯
//! 静态文件（无构建步骤），通过 `include_str!` 编译进二进制，因此
//! 运行服务端二进制时不需要额外文件。页面调用
//! 同主机上的 9585 API/WS；`signal.rs` 为
//! `/api/*` 添加 CORS 头，允许跨源（9589 -> 9585）的浏览器请求。

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde_json::Value;

use crate::admin;
use crate::health_json;
use crate::state::AppState;

/// 管理控制台静态文件，在编译时嵌入。它们是纯
/// HTML/CSS/JS，无构建步骤、无外部资源；页面外壳
/// 不含数据，所有 `/api/admin/*` 路由仍需要认证。
const ADMIN_INDEX_HTML: &str = include_str!("admin/web/index.html");
const ADMIN_CSS: &str = include_str!("admin/web/admin.css");
const ADMIN_JS: &str = include_str!("admin/web/admin.js");
const ADMIN_FAVICON_SVG: &str = include_str!("admin/web/favicon.svg");

/// SgLink Web 客户端以纯文件形式维护在
/// `apps/web-v7/` 中，并在编译时嵌入；没有前端构建。
const WEB_INDEX_HTML: &str = include_str!("../../../../apps/web-v7/index.html");
const WEB_APP_JS: &str = include_str!("../../../../apps/web-v7/app.js");
const WEB_APP_CSS: &str = include_str!("../../../../apps/web-v7/styles.css");
const WEB_FAVICON_SVG: &str = include_str!("../../../../apps/web-v7/favicon.svg");

/// 9588 管理控制台的 Content-Security-Policy：脚本/样式来自
/// 同源的 `/admin/assets/*` 文件（无 `'unsafe-inline'`），fetch 限于
/// 本源头，不允许被嵌入 frame。
const PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// 9589 Web 客户端的 Content-Security-Policy：脚本/样式来自
/// 同源的 `/app.js` 与 `/app.css`。`connect-src` 必须允许同主机上的 9585
/// API/WS 以及任意 `?server=host:port` 覆盖，因此
/// 除 `'self'` 外还要包含 `http:`/`https:`/`ws:`/`wss:`。
const WEB_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' http: https: ws: wss:; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 构建在 9588/TCP 管理监听上提供的路由：公开的控制台
/// 外壳（所有 7 个页面路由都返回同一份 HTML，客户端根据
/// `location.pathname` 选择页面）、内嵌的静态资源、`/health`，以及
/// 需要认证的 `/api/admin/*` API。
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

/// 构建在 9589/TCP Web 客户端监听上提供的路由。
///
/// `/` 与 `/app` 提供客户端 HTML；`/app.js`、`/app.css` 与
/// `/favicon.svg` 提供静态资源（`/styles.css` 是 CSS 文件的别名）；
/// `/health` 仍是 JSON 健康检查。其余路径均返回 404。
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

/// 一个内嵌静态资源的响应：显式内容类型以及适合
/// 脚本/样式/图片的加固响应头。资源需要重新校验
/// （`no-cache`），这样重新构建的二进制会在刷新时生效。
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
