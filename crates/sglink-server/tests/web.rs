// SPDX-License-Identifier: AGPL-3.0-or-later
//! WP9a: the real 9589 web client (static page + embedded assets) and the
//! 9585 `/api/*` CORS layer that lets the 9589 origin call the API from a
//! browser (same host, different port).
//!
//! Every test binds its own listeners on `127.0.0.1:0` with an in-memory
//! SQLite database, so tests stay independent and parallel-safe.

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::{Value, json};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const RECV_TIMEOUT: Duration = Duration::from_secs(10);

fn base_config(role: Role) -> ServerConfig {
    ServerConfig {
        role,
        bind_signal: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_admin: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_web: "127.0.0.1:0".parse().expect("valid test bind address"),
        relay_token_ttl: Duration::from_secs(10),
        relay_pair_timeout: Duration::from_secs(5),
    }
}

fn memory_options() -> ServerOptions {
    ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    }
}

// ---------------------------------------------------------------------------
// Tiny HTTP/1.1 client (Connection: close) — no extra HTTP dependency.
// ---------------------------------------------------------------------------

struct HttpReply {
    status: u16,
    headers: Vec<String>,
    body: String,
}

impl HttpReply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("expected a JSON body ({error}), got: {:?}", self.body))
    }

    /// Value of a response header; `name` is matched case-insensitively.
    fn header(&self, name: &str) -> Option<&str> {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        self.headers
            .iter()
            .find_map(|line| line.strip_prefix(&prefix).map(str::trim))
    }
}

async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpReply {
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            raw.push_str("Content-Type: application/json\r\n");
        }
        raw.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    } else {
        raw.push_str("\r\n");
    }
    let exchange = async {
        let mut stream = TcpStream::connect(addr).await.expect("connect to server");
        stream
            .write_all(raw.as_bytes())
            .await
            .expect("write HTTP request");
        stream.flush().await.expect("flush HTTP request");
        let mut buffer = Vec::new();
        stream
            .read_to_end(&mut buffer)
            .await
            .expect("read HTTP response");
        String::from_utf8(buffer).expect("HTTP response is UTF-8")
    };
    let response = tokio::time::timeout(RECV_TIMEOUT, exchange)
        .await
        .expect("HTTP request timed out");
    parse_http_response(&response)
}

async fn get(addr: SocketAddr, path: &str) -> HttpReply {
    request(addr, "GET", path, &[], None).await
}

fn parse_http_response(raw: &str) -> HttpReply {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {raw:?}"));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("malformed HTTP status line: {status_line:?}"));
    HttpReply {
        status,
        headers: lines.map(str::to_ascii_lowercase).collect(),
        body: body.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 9589: real SgLink web client
// ---------------------------------------------------------------------------

#[tokio::test]
async fn web_client_serves_real_page_and_embedded_assets() {
    let server = RunningServer::start_with(base_config(Role::Web), memory_options())
        .await
        .expect("start web server");
    let web = server.web_addr().expect("web listener");

    // `/` and `/app` serve the same real client page (not the old placeholder).
    for path in ["/", "/app"] {
        let reply = get(web, path).await;
        assert_eq!(reply.status, 200, "GET web {path}");
        let content_type = reply.header("content-type").unwrap_or("");
        assert!(
            content_type.contains("text/html"),
            "web {path} content-type: {content_type:?}"
        );
        assert_eq!(
            reply.header("cache-control"),
            Some("no-store"),
            "web {path}"
        );
        assert_eq!(
            reply.header("x-content-type-options"),
            Some("nosniff"),
            "web {path}"
        );
        assert_eq!(
            reply.header("referrer-policy"),
            Some("no-referrer"),
            "web {path}"
        );
        let csp = reply.header("content-security-policy").unwrap_or("");
        assert!(
            csp.contains("default-src 'self'"),
            "web CSP missing at {path}: {csp}"
        );
        assert!(
            csp.contains("script-src 'self'"),
            "web CSP must only allow same-origin scripts at {path}: {csp}"
        );
        assert!(
            csp.contains("style-src 'self'"),
            "web CSP must only allow same-origin styles at {path}: {csp}"
        );
        assert!(
            csp.contains("connect-src 'self'") && csp.contains("ws:"),
            "web CSP must allow the 9585 API/WS at {path}: {csp}"
        );
        assert!(
            csp.contains("frame-ancestors 'none'"),
            "web CSP missing frame-ancestors at {path}: {csp}"
        );

        for needle in [
            "<title>SgLink · Web 客户端</title>",
            "SgLink",
            "href=\"/app.css\"",
            "src=\"/app.js\"",
            "href=\"/favicon.svg\"",
            "id=\"device-id\"",
            "id=\"peer-id\"",
            "id=\"message-log\"",
            "id=\"btn-connect\"",
            "id=\"btn-disconnect\"",
            "id=\"login-form\"",
            "id=\"register-form\"",
            "?server=",
            "登录",
            "注册",
            "rtc_offer",
            "rtc_answer",
        ] {
            assert!(
                reply.body.contains(needle),
                "web {path} does not contain {needle:?}"
            );
        }
        assert!(
            !reply.body.contains("占位"),
            "web {path} still contains the old placeholder text"
        );
        assert!(
            !reply.body.contains("<style"),
            "web {path} must externalise CSS to /app.css"
        );
        assert!(
            !reply.body.contains("<script>"),
            "web {path} must externalise JS to /app.js"
        );
        assert!(
            !reply.body.contains("https://"),
            "web {path} must not reference external resources"
        );
    }

    // The JavaScript is the real client: WS protocol + WebRTC flow + REST API.
    let js = get(web, "/app.js").await;
    assert_eq!(js.status, 200);
    let js_type = js.header("content-type").unwrap_or("");
    assert!(
        js_type.contains("javascript"),
        "/app.js content-type: {js_type:?}"
    );
    assert_eq!(js.header("cache-control"), Some("no-cache"));
    assert_eq!(js.header("x-content-type-options"), Some("nosniff"));
    for needle in [
        "RTCPeerConnection",
        "createDataChannel('sglink'",
        "'rtc_offer'",
        "'rtc_answer'",
        "level === 'turn'",
        "iceTransportPolicy: 'relay'",
        "iceServers",
        "type: 'register'",
        "type: 'lookup'",
        "type: 'signal'",
        "/api/auth/login",
        "/api/auth/register",
        "/api/devices",
        "/api/turn-credentials",
    ] {
        assert!(
            js.body.contains(needle),
            "/app.js does not contain {needle:?}"
        );
    }

    // CSS is served under /app.css and as the /styles.css alias.
    let css = get(web, "/app.css").await;
    assert_eq!(css.status, 200);
    let css_type = css.header("content-type").unwrap_or("");
    assert!(
        css_type.contains("text/css"),
        "/app.css content-type: {css_type:?}"
    );
    assert!(css.body.contains("--accent:"));
    assert!(css.body.contains(".message-log"));
    assert_eq!(css.header("x-content-type-options"), Some("nosniff"));
    let alias = get(web, "/styles.css").await;
    assert_eq!(alias.status, 200, "GET /styles.css alias");
    assert_eq!(alias.body, css.body, "/styles.css alias body");

    let icon = get(web, "/favicon.svg").await;
    assert_eq!(icon.status, 200);
    assert!(
        icon.header("content-type")
            .unwrap_or("")
            .contains("image/svg+xml"),
        "/favicon.svg content-type: {:?}",
        icon.header("content-type")
    );
    assert!(icon.body.contains("<svg"));

    // /health stays a public JSON health check on 9589.
    let health = get(web, "/health").await;
    assert_eq!(health.status, 200);
    let body = health.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["service"], json!("sglink-web"));
    assert_eq!(body["role"], json!("web"));

    // Anything not matched by the routes above is a 404.
    for path in [
        "/does-not-exist",
        "/app.js.map",
        "/app/extra",
        "/index.html",
    ] {
        assert_eq!(get(web, path).await.status, 404, "GET web {path}");
    }

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 9585: CORS for the 9589 origin
// ---------------------------------------------------------------------------

#[tokio::test]
async fn api_cors_allows_browser_preflight_and_cross_origin_requests() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start signal server");
    let signal = server.signal_addr().expect("signal listener");
    let page_origin = "http://127.0.0.1:9589";

    // Browsers send an OPTIONS preflight before a JSON POST with Authorization.
    // The middleware answers it with 204 before route matching.
    for (path, method) in [
        ("/api/auth/register", "POST"),
        ("/api/auth/login", "POST"),
        ("/api/devices", "GET"),
        ("/api/turn-credentials", "POST"),
    ] {
        let reply = request(
            signal,
            "OPTIONS",
            path,
            &[
                ("Origin", page_origin),
                ("Access-Control-Request-Method", method),
                (
                    "Access-Control-Request-Headers",
                    "authorization, content-type",
                ),
            ],
            None,
        )
        .await;
        assert_eq!(reply.status, 204, "preflight {method} {path}");
        assert!(
            reply.body.is_empty(),
            "preflight {method} {path} should have an empty body"
        );
        assert_eq!(
            reply.header("access-control-allow-origin"),
            Some("*"),
            "preflight {method} {path}"
        );
        let allowed_methods = reply.header("access-control-allow-methods").unwrap_or("");
        assert!(
            allowed_methods
                .to_ascii_lowercase()
                .contains(&method.to_ascii_lowercase()),
            "preflight {method} {path}: allow-methods={allowed_methods:?}"
        );
        let allowed_headers = reply
            .header("access-control-allow-headers")
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            allowed_headers.contains("authorization"),
            "preflight {method} {path}: allow-headers={allowed_headers:?}"
        );
        assert!(
            allowed_headers.contains("content-type"),
            "preflight {method} {path}: allow-headers={allowed_headers:?}"
        );
        assert_eq!(
            reply.header("access-control-max-age"),
            Some("600"),
            "preflight {method} {path}"
        );
    }

    // Actual (non-preflight) requests get the allow-origin header, including
    // error responses: an unauthenticated /api/devices call is a 401.
    let unauthenticated = request(
        signal,
        "GET",
        "/api/devices",
        &[("Origin", page_origin)],
        None,
    )
    .await;
    assert_eq!(unauthenticated.status, 401);
    assert_eq!(
        unauthenticated.header("access-control-allow-origin"),
        Some("*")
    );
    assert!(
        unauthenticated.header("www-authenticate").is_some(),
        "401 must keep WWW-Authenticate"
    );

    // Cross-origin JSON registration works (Content-Type is in the allow list).
    let register_body = json!({
        "email": "web-cors@example.com",
        "username": "webcors",
        "password": "correct-horse-1"
    })
    .to_string();
    let register = request(
        signal,
        "POST",
        "/api/auth/register",
        &[("Origin", page_origin)],
        Some(&register_body),
    )
    .await;
    assert_eq!(
        register.status, 201,
        "cross-origin register failed: {}",
        register.body
    );
    assert_eq!(register.header("access-control-allow-origin"), Some("*"));
    let token = register.json()["token"]
        .as_str()
        .expect("register response returns a token")
        .to_string();

    // Authorization Bearer + JSON body from the 9589 origin: device upsert/list.
    let authorization = format!("Bearer {token}");
    let device_body = json!({
        "device_id": "WEBCORS01",
        "name": "SgLink Web 客户端",
        "platform": "web",
        "app_version": "web-v7"
    })
    .to_string();
    let upsert = request(
        signal,
        "POST",
        "/api/devices",
        &[("Origin", page_origin), ("Authorization", &authorization)],
        Some(&device_body),
    )
    .await;
    assert_eq!(
        upsert.status, 200,
        "cross-origin device upsert failed: {}",
        upsert.body
    );
    assert_eq!(upsert.header("access-control-allow-origin"), Some("*"));
    assert_eq!(upsert.json()["device"]["device_id"], json!("WEBCORS01"));

    let list = request(
        signal,
        "GET",
        "/api/devices",
        &[("Origin", page_origin), ("Authorization", &authorization)],
        None,
    )
    .await;
    assert_eq!(
        list.status, 200,
        "cross-origin device list failed: {}",
        list.body
    );
    assert_eq!(list.header("access-control-allow-origin"), Some("*"));
    let devices = list.json()["devices"]
        .as_array()
        .cloned()
        .expect("devices array");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["device_id"], json!("WEBCORS01"));
    assert_eq!(
        devices[0]["online"],
        json!(false),
        "no WS register was made in this test"
    );

    // CORS is scoped to /api/*: HTML, /health and unknown paths stay untouched.
    for path in ["/", "/health", "/does-not-exist"] {
        let reply = request(signal, "GET", path, &[("Origin", page_origin)], None).await;
        assert!(
            reply.header("access-control-allow-origin").is_none(),
            "unexpected CORS header on {path}"
        );
    }

    server.shutdown().await;
}
