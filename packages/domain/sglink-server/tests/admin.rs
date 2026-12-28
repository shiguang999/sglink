// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for the redesigned admin console API on the 9588 listener:
//! password login → cookie session → CSRF, the overview/resources/settings
//! read models, announcements/risk CRUD, device-data requests, login rate
//! limiting and backward compatibility with the bearer token.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const RECV_TIMEOUT: Duration = Duration::from_secs(10);
const ADMIN_TOKEN: &str = "test-admin-token";
const ADMIN_USER: &str = "root";
const ADMIN_PASSWORD: &str = "correct-horse-battery-staple";

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_secs()
}

fn base_config() -> ServerConfig {
    ServerConfig {
        role: Role::All,
        bind_signal: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_admin: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_web: "127.0.0.1:0".parse().expect("valid test bind address"),
        relay_token_ttl: Duration::from_secs(10),
        relay_pair_timeout: Duration::from_secs(5),
    }
}

/// Admin token + account password login, in-memory DB, 1h admin sessions.
fn admin_options() -> ServerOptions {
    ServerOptions {
        db_path: ":memory:".into(),
        admin_token: Some(ADMIN_TOKEN.to_string()),
        admin_username: Some(ADMIN_USER.to_string()),
        admin_password: Some(ADMIN_PASSWORD.to_string()),
        admin_session_ttl: Duration::from_secs(3600),
        ..ServerOptions::default()
    }
}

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

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn set_cookie(&self) -> String {
        self.header("set-cookie")
            .unwrap_or_else(|| panic!("missing set-cookie header: {}", self.body))
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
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
        headers: lines.map(str::to_string).collect(),
        body: body.to_string(),
    }
}

async fn get(addr: SocketAddr, path: &str) -> HttpReply {
    request(addr, "GET", path, &[], None).await
}

async fn get_bearer(addr: SocketAddr, path: &str, token: &str) -> HttpReply {
    let authorization = format!("Bearer {token}");
    request(
        addr,
        "GET",
        path,
        &[("Authorization", &authorization)],
        None,
    )
    .await
}

async fn post_bearer(addr: SocketAddr, path: &str, token: &str, body: &str) -> HttpReply {
    let authorization = format!("Bearer {token}");
    request(
        addr,
        "POST",
        path,
        &[("Authorization", &authorization)],
        Some(body),
    )
    .await
}

async fn post_json(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> HttpReply {
    request(addr, "POST", path, headers, Some(body)).await
}

async fn register(addr: SocketAddr, email: &str, username: &str, password: &str) -> HttpReply {
    let body = json!({"email": email, "username": username, "password": password});
    post_json(addr, "/api/auth/register", &[], &body.to_string()).await
}

fn token_of(reply: &HttpReply) -> String {
    reply.json()["token"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a token, got: {}", reply.body))
        .to_string()
}

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect_ws(addr: SocketAddr, path: &str) -> WsClient {
    let url = format!("ws://{addr}{path}");
    let (stream, response) = connect_async(url.as_str())
        .await
        .unwrap_or_else(|error| panic!("WebSocket connect to {url} failed: {error}"));
    assert_eq!(response.status().as_u16(), 101, "expected 101 from {url}");
    stream
}

async fn ws_send(ws: &mut WsClient, payload: Value) {
    ws.send(WsMessage::text(payload.to_string()))
        .await
        .expect("send JSON text frame");
}

async fn ws_recv(ws: &mut WsClient) -> Value {
    let frame = tokio::time::timeout(RECV_TIMEOUT, ws.next())
        .await
        .expect("timed out waiting for a WebSocket frame")
        .expect("WebSocket closed while waiting for a frame")
        .expect("WebSocket error while waiting for a frame");
    match frame {
        WsMessage::Text(text) => serde_json::from_str(text.as_str())
            .unwrap_or_else(|error| panic!("text frame is not JSON ({error}): {text:?}")),
        other => panic!("expected a JSON text frame, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Cookie-session helpers
// ---------------------------------------------------------------------------

struct AdminSession {
    cookie: String,
    csrf: String,
}

fn login_body(username: &str, password: &str) -> String {
    json!({"username": username, "password": password}).to_string()
}

async fn login_request(addr: SocketAddr, username: &str, password: &str) -> HttpReply {
    post_json(
        addr,
        "/api/admin/login",
        &[],
        &login_body(username, password),
    )
    .await
}

async fn admin_login(addr: SocketAddr) -> AdminSession {
    let reply = login_request(addr, ADMIN_USER, ADMIN_PASSWORD).await;
    assert_eq!(reply.status, 200, "login: {}", reply.body);
    let body = reply.json();
    AdminSession {
        cookie: reply.set_cookie(),
        csrf: body["csrf_token"]
            .as_str()
            .expect("csrf_token in login response")
            .to_string(),
    }
}

async fn admin_get(addr: SocketAddr, path: &str, session: &AdminSession) -> HttpReply {
    request(addr, "GET", path, &[("Cookie", &session.cookie)], None).await
}

async fn admin_post(addr: SocketAddr, path: &str, session: &AdminSession, body: &str) -> HttpReply {
    post_json(
        addr,
        path,
        &[
            ("Cookie", &session.cookie),
            ("X-SGLINK-CSRF", &session.csrf),
        ],
        body,
    )
    .await
}

// ---------------------------------------------------------------------------
// Login, session, overview, resources, settings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_password_login_session_overview_and_read_models() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let signal = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    // Seed one account + one registered device, plus one live (unregistered)
    // WebSocket device so the overview has real, non-zero data to report.
    let alice = token_of(&register(signal, "alice@example.com", "alice", "alice-password").await);
    let device_body = json!({
        "device_id": "dev-reg",
        "name": "Alice Mac",
        "platform": "macos",
        "app_version": "1.2.3",
    });
    let created = post_bearer(signal, "/api/devices", &alice, &device_body.to_string()).await;
    assert_eq!(created.status, 200, "device upsert: {}", created.body);
    let mut ws = connect_ws(signal, "/ws").await;
    ws_send(
        &mut ws,
        json!({"type": "register", "device_id": "dev-live"}),
    )
    .await;
    let ack = ws_recv(&mut ws).await;
    assert_eq!(ack["type"], json!("ack"), "register ack: {ack}");

    // --- unauthenticated reads are rejected without leaking data.
    let anonymous = get(admin, "/api/admin/overview").await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.json()["error"], json!("admin_unauthorized"));

    // --- invalid JSON / wrong credentials.
    let bad_json = request(
        admin,
        "POST",
        "/api/admin/login",
        &[("Content-Type", "application/json")],
        Some("{not json"),
    )
    .await;
    assert_eq!(bad_json.status, 400);
    let wrong = login_request(admin, ADMIN_USER, "not-the-password").await;
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.json()["error"], json!("invalid_credentials"));

    // --- successful login: cookie attributes + CSRF token, no secret echoed.
    let reply = login_request(admin, ADMIN_USER, ADMIN_PASSWORD).await;
    assert_eq!(reply.status, 200, "login: {}", reply.body);
    let set_cookie = reply.header("set-cookie").expect("Set-Cookie header");
    assert!(
        set_cookie.starts_with("sglink_admin_session="),
        "{set_cookie}"
    );
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    assert!(set_cookie.contains("Path=/"), "{set_cookie}");
    assert!(
        !set_cookie.contains("Secure"),
        "plain HTTP login must not set Secure: {set_cookie}"
    );
    let body = reply.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["username"], json!(ADMIN_USER));
    let expires_at = body["expires_at"].as_u64().expect("expires_at");
    assert!(expires_at > unix_secs() + 3000, "expires_at: {expires_at}");
    let csrf = body["csrf_token"].as_str().expect("csrf_token");
    assert_eq!(csrf.len(), 64, "32 random bytes as hex");
    assert!(
        !reply.body.contains(ADMIN_PASSWORD) && !reply.body.contains(ADMIN_TOKEN),
        "login response must not echo credentials"
    );
    let cookie_token = reply.set_cookie();
    let cookie_value = cookie_token.trim_start_matches("sglink_admin_session=");
    assert_ne!(
        cookie_value, csrf,
        "session token and CSRF token are distinct"
    );
    let session = AdminSession {
        cookie: cookie_token,
        csrf: csrf.to_string(),
    };

    // Login over a TLS-terminating proxy marks the cookie Secure.
    let https_login = request(
        admin,
        "POST",
        "/api/admin/login",
        &[
            ("X-Forwarded-Proto", "https"),
            ("Content-Type", "application/json"),
        ],
        Some(&login_body(ADMIN_USER, ADMIN_PASSWORD)),
    )
    .await;
    assert_eq!(https_login.status, 200);
    assert!(
        https_login
            .header("set-cookie")
            .is_some_and(|value| value.contains("; Secure")),
        "X-Forwarded-Proto: https should add Secure: {:?}",
        https_login.header("set-cookie")
    );

    // --- /api/admin/session with the cookie.
    let session_reply = admin_get(admin, "/api/admin/session", &session).await;
    assert_eq!(session_reply.status, 200, "session: {}", session_reply.body);
    let session_body = session_reply.json();
    assert_eq!(session_body["auth_method"], json!("session"));
    assert_eq!(session_body["username"], json!(ADMIN_USER));
    assert_eq!(session_body["csrf_token"], json!(csrf));
    assert_eq!(session_body["login_enabled"], json!(true));
    assert_eq!(session_body["token_configured"], json!(true));
    assert_eq!(
        session_body["server_version"],
        json!(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(session_body["role"], json!("all"));
    let data_session = admin_get(admin, "/api/admin/data-session", &session).await;
    assert_eq!(data_session.status, 200);
    assert_eq!(data_session.json()["csrf_token"], json!(csrf));

    // --- overview: metric cards, real counts, honest "not collected" fields.
    let overview = admin_get(admin, "/api/admin/overview", &session).await;
    assert_eq!(overview.status, 200, "overview: {}", overview.body);
    assert_eq!(overview.header("cache-control"), Some("no-store"));
    let overview = overview.json();
    let stats = &overview["stats"];
    assert_eq!(stats["online_devices"], json!(1));
    assert_eq!(stats["online_connections"], json!(1));
    assert_eq!(stats["signal_available"], json!(true));
    assert_eq!(stats["users"], json!(1));
    assert_eq!(stats["devices"], json!(1));
    assert_eq!(stats["active_account_sessions"], json!(1));
    assert_eq!(stats["today_new_users"], json!(1));
    assert_eq!(stats["today_new_devices"], json!(1));
    assert_eq!(stats["day_timezone"], json!("UTC"));
    assert_eq!(stats["role"], json!("all"));
    assert_eq!(stats["server_version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(stats["relay_sessions"], Value::Null);
    assert_eq!(stats["turn"]["configured"], json!(false));
    assert_eq!(stats["daily_active"]["available"], json!(false));
    assert_eq!(stats["connection_quality"]["available"], json!(false));
    assert!(stats["uptime_secs"].as_u64().is_some());
    assert_eq!(overview["signal_available"], json!(true));

    // Default filter = online: only the live WS device, with no owner.
    assert_eq!(overview["device_counts"]["online"], json!(1));
    assert_eq!(overview["device_counts"]["offline"], json!(1));
    assert_eq!(overview["device_counts"]["all"], json!(2));
    assert_eq!(overview["devices_page"]["total"], json!(1));
    assert_eq!(overview["devices"].as_array().map(Vec::len), Some(1));
    let live = &overview["devices"][0];
    assert_eq!(live["device_id"], json!("dev-live"));
    assert_eq!(live["online"], json!(true));
    assert_eq!(live["connections"], json!(1));
    assert_eq!(live["owner_username"], Value::Null);
    assert_eq!(live["last_seen_at"], Value::Null);
    assert_eq!(
        overview["device_client_filters"]["platforms"],
        json!(["macos"])
    );
    assert_eq!(
        overview["device_client_filters"]["versions"],
        json!(["1.2.3"])
    );

    // All devices, sorted by id ascending: the registered device carries owner metadata.
    let all = admin_get(
        admin,
        "/api/admin/overview?device_filter=all&device_sort=device_id&device_order=asc",
        &session,
    )
    .await;
    assert_eq!(all.status, 200, "all devices: {}", all.body);
    let all = all.json();
    assert_eq!(all["devices_page"]["total"], json!(2));
    assert_eq!(all["devices"][0]["device_id"], json!("dev-live"));
    assert_eq!(all["devices"][1]["device_id"], json!("dev-reg"));
    assert_eq!(all["devices"][1]["online"], json!(false));
    assert_eq!(all["devices"][1]["connections"], json!(0));
    assert_eq!(all["devices"][1]["owner_username"], json!("alice"));
    assert_eq!(all["devices"][1]["owner_email"], json!("alice@example.com"));
    assert_eq!(all["devices"][1]["platform"], json!("macos"));
    assert_eq!(all["devices"][1]["app_version"], json!("1.2.3"));
    assert!(all["devices"][1]["last_seen_at"].as_u64().is_some());

    // Search, pagination, platform filter and bad parameters.
    let searched = admin_get(
        admin,
        "/api/admin/overview?device_filter=all&device_search=alice",
        &session,
    )
    .await;
    assert_eq!(searched.json()["devices_page"]["total"], json!(1));
    assert_eq!(searched.json()["devices"][0]["device_id"], json!("dev-reg"));
    let page = admin_get(
        admin,
        "/api/admin/overview?device_filter=all&device_sort=device_id&device_order=asc&device_limit=1&device_offset=1",
        &session,
    )
    .await;
    assert_eq!(page.status, 200);
    let page = page.json();
    assert_eq!(page["devices_page"]["limit"], json!(1));
    assert_eq!(page["devices_page"]["offset"], json!(1));
    assert_eq!(page["devices_page"]["total"], json!(2));
    assert_eq!(page["devices"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["devices"][0]["device_id"], json!("dev-reg"));
    let macos = admin_get(
        admin,
        "/api/admin/overview?device_filter=all&device_platform=macos",
        &session,
    )
    .await;
    assert_eq!(macos.json()["devices_page"]["total"], json!(1));
    for bad in [
        "device_filter=bogus",
        "device_limit=0",
        "device_limit=201",
        "device_offset=-1",
        "device_sort=bogus",
        "device_order=sideways",
    ] {
        let reply = admin_get(admin, &format!("/api/admin/overview?{bad}"), &session).await;
        assert_eq!(reply.status, 400, "overview?{bad}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!("invalid_request"));
    }

    // --- resources: numeric fields present (or honest nulls off Linux).
    let resources = admin_get(admin, "/api/admin/resources", &session).await;
    assert_eq!(resources.status, 200, "resources: {}", resources.body);
    let resources = resources.json();
    assert_eq!(resources["ok"], json!(true));
    assert_eq!(resources["role"], json!("all"));
    assert_eq!(resources["signal_available"], json!(true));
    assert_eq!(resources["connections"], json!(1));
    assert!(resources["connection_limit"].is_null());
    assert!(resources["relay_sessions"].is_null());
    assert!(resources["uptime_secs"].as_u64().is_some());
    assert!(
        resources["sampled_at"]
            .as_u64()
            .is_some_and(|t| t > 1_600_000_000)
    );
    assert!(resources["supported"].is_boolean());
    assert!(resources.get("cpu_percent").is_some());
    assert!(resources.get("memory_total_bytes").is_some());
    assert!(resources.get("process_rss_bytes").is_some());
    assert!(resources.get("fd_open").is_some());

    // --- settings: read-only effective configuration, secret flags only.
    let settings = admin_get(admin, "/api/admin/settings", &session).await;
    assert_eq!(settings.status, 200, "settings: {}", settings.body);
    let settings = settings.json();
    assert_eq!(
        settings["server"]["version"],
        json!(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(settings["server"]["role"], json!("all"));
    assert_eq!(settings["admin"]["token_configured"], json!(true));
    assert_eq!(settings["admin"]["password_login_enabled"], json!(true));
    assert_eq!(settings["admin"]["session_ttl_secs"], json!(3600));
    assert_eq!(settings["admin"]["login_limit_per_ip"], json!(5));
    assert_eq!(settings["admin"]["login_limit_global"], json!(20));
    assert_eq!(settings["turn"]["configured"], json!(false));
    assert_eq!(settings["turn"]["rate_limit_per_min"], json!(30));
    assert_eq!(settings["relay"]["enabled"], json!(false));
    assert!(
        settings["sources_note"]
            .as_str()
            .is_some_and(|note| !note.is_empty())
    );
    let settings_text = settings.to_string();
    assert!(
        !settings_text.contains(ADMIN_PASSWORD) && !settings_text.contains(ADMIN_TOKEN),
        "settings must never echo credentials"
    );

    // --- legacy endpoints keep their old fields (and gain a few additive ones).
    let stats = admin_get(admin, "/api/admin/stats", &session).await;
    assert_eq!(stats.status, 200, "stats: {}", stats.body);
    let stats = stats.json();
    assert_eq!(stats["users"], json!(1));
    assert_eq!(stats["devices"], json!(1));
    assert_eq!(stats["online_devices"], json!(1));
    assert_eq!(stats["online_connections"], json!(1));
    assert_eq!(stats["active_sessions"], json!(1));
    assert_eq!(stats["turn_configured"], json!(false));
    assert_eq!(stats["admin_configured"], json!(true));
    assert_eq!(stats["role"], json!("all"));

    let users = admin_get(admin, "/api/admin/users?search=ali", &session).await;
    assert_eq!(users.status, 200, "users: {}", users.body);
    let users = users.json();
    assert_eq!(users["total"], json!(1));
    assert_eq!(users["users"][0]["username"], json!("alice"));
    assert_eq!(users["users"][0]["device_count"], json!(1));
    assert_eq!(users["users"][0]["active_sessions"], json!(1));
    assert!(users["users"][0].get("password_hash").is_none());
    let beyond = admin_get(admin, "/api/admin/users?limit=1&offset=1", &session).await;
    assert_eq!(beyond.json()["total"], json!(1));
    assert_eq!(beyond.json()["users"].as_array().map(Vec::len), Some(0));
    let users_bad = admin_get(admin, "/api/admin/users?sort=nope", &session).await;
    assert_eq!(users_bad.status, 400);

    let offline = admin_get(admin, "/api/admin/devices?online=false", &session).await;
    assert_eq!(offline.status, 200, "devices: {}", offline.body);
    let offline = offline.json();
    assert_eq!(offline["total"], json!(1));
    assert_eq!(offline["devices"][0]["device_id"], json!("dev-reg"));
    assert_eq!(offline["devices"][0]["online"], json!(false));
    assert_eq!(offline["devices"][0]["connections"], json!(0));
    let plat = admin_get(
        admin,
        "/api/admin/devices?platform=macos&version=1.2.3",
        &session,
    )
    .await;
    assert_eq!(plat.json()["total"], json!(1));
    // This legacy endpoint lists registered devices only (the live,
    // unregistered WS device appears in the overview, not here).
    let all_devices = admin_get(admin, "/api/admin/devices?limit=1", &session).await;
    assert_eq!(all_devices.json()["total"], json!(1));
    assert_eq!(
        all_devices.json()["devices"].as_array().map(Vec::len),
        Some(1)
    );
    let devices_bad = admin_get(admin, "/api/admin/devices?online=maybe", &session).await;
    assert_eq!(devices_bad.status, 400);

    let sessions = admin_get(admin, "/api/admin/sessions?status=active", &session).await;
    assert_eq!(sessions.status, 200, "sessions: {}", sessions.body);
    let sessions = sessions.json();
    assert_eq!(sessions["total"], json!(1));
    assert_eq!(sessions["sessions"][0]["username"], json!("alice"));
    assert!(sessions["sessions"][0].get("token_hash").is_none());
    let expired = admin_get(admin, "/api/admin/sessions?status=expired", &session).await;
    assert_eq!(expired.json()["total"], json!(0));

    // Close the live WS so the server side unregisters it.
    let _ = ws.close(None).await;
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// CSRF, content type, logout, bearer compatibility
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_write_requires_csrf_and_logout_clears_the_session() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let admin = server.admin_addr().expect("admin listener");
    let session = admin_login(admin).await;
    let create =
        json!({"action": "create", "title": "维护通知", "body": "今晚 23:00 升级"}).to_string();

    // No credentials at all.
    let anonymous = post_json(admin, "/api/admin/announcements", &[], &create).await;
    assert_eq!(anonymous.status, 401);

    // Cookie but no CSRF header.
    let no_csrf = post_json(
        admin,
        "/api/admin/announcements",
        &[("Cookie", &session.cookie)],
        &create,
    )
    .await;
    assert_eq!(no_csrf.status, 403, "no csrf: {}", no_csrf.body);
    assert_eq!(no_csrf.json()["error"], json!("invalid_csrf"));

    // Cookie + wrong CSRF token.
    let wrong_csrf = post_json(
        admin,
        "/api/admin/announcements",
        &[
            ("Cookie", &session.cookie),
            ("X-SGLINK-CSRF", "0000000000000000"),
        ],
        &create,
    )
    .await;
    assert_eq!(wrong_csrf.status, 403);
    assert_eq!(wrong_csrf.json()["error"], json!("invalid_csrf"));

    // Cookie + CSRF but a non-JSON content type.
    let wrong_type = post_json(
        admin,
        "/api/admin/announcements",
        &[
            ("Cookie", &session.cookie),
            ("X-SGLINK-CSRF", &session.csrf),
            ("Content-Type", "text/plain"),
        ],
        &create,
    )
    .await;
    assert_eq!(wrong_type.status, 415, "wrong type: {}", wrong_type.body);
    assert_eq!(wrong_type.json()["error"], json!("invalid_content_type"));

    // Cookie + CSRF + JSON: accepted.
    let created = admin_post(admin, "/api/admin/announcements", &session, &create).await;
    assert_eq!(created.status, 200, "create: {}", created.body);
    assert_eq!(created.json()["announcement"]["title"], json!("维护通知"));
    assert_eq!(created.json()["announcement"]["status"], json!("draft"));

    // The bearer token needs no CSRF (scripts are not ambient credentials).
    let bearer_create =
        json!({"action": "create", "title": "脚本公告", "body": "", "status": "published"})
            .to_string();
    let bearer = post_bearer(
        admin,
        "/api/admin/announcements",
        ADMIN_TOKEN,
        &bearer_create,
    )
    .await;
    assert_eq!(bearer.status, 200, "bearer create: {}", bearer.body);
    assert_eq!(bearer.json()["announcement"]["status"], json!("published"));
    let listed = get_bearer(admin, "/api/admin/announcements", ADMIN_TOKEN).await;
    assert_eq!(listed.json()["total"], json!(2));
    // X-Admin-Token remains an accepted alias.
    let alias = request(
        admin,
        "GET",
        "/api/admin/overview",
        &[("X-Admin-Token", ADMIN_TOKEN)],
        None,
    )
    .await;
    assert_eq!(alias.status, 200);
    // Bearer /api/admin/session reports no CSRF token but is authenticated.
    let bearer_session = get_bearer(admin, "/api/admin/session", ADMIN_TOKEN).await;
    assert_eq!(bearer_session.status, 200);
    assert_eq!(bearer_session.json()["auth_method"], json!("bearer"));
    assert_eq!(bearer_session.json()["csrf_token"], Value::Null);

    // Logout itself is a cookie write and requires CSRF.
    let logout_without_csrf = post_json(
        admin,
        "/api/admin/logout",
        &[("Cookie", &session.cookie)],
        "{}",
    )
    .await;
    assert_eq!(logout_without_csrf.status, 403);

    let logout = admin_post(admin, "/api/admin/logout", &session, "{}").await;
    assert_eq!(logout.status, 200, "logout: {}", logout.body);
    let cleared = logout.header("set-cookie").expect("clearing Set-Cookie");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    // The old cookie no longer authenticates anything.
    let after = admin_get(admin, "/api/admin/session", &session).await;
    assert_eq!(after.status, 401);
    let after_overview = admin_get(admin, "/api/admin/overview", &session).await;
    assert_eq!(after_overview.status, 401);
    // A fresh login gets a fresh session and still works.
    let second = admin_login(admin).await;
    let ok = admin_get(admin, "/api/admin/session", &second).await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.json()["username"], json!(ADMIN_USER));

    server.shutdown().await;
}

#[tokio::test]
async fn admin_bearer_only_deployment_disables_password_login_but_keeps_token() {
    let options = ServerOptions {
        db_path: ":memory:".into(),
        admin_token: Some(ADMIN_TOKEN.to_string()),
        admin_username: None,
        admin_password: None,
        ..ServerOptions::default()
    };
    let server = RunningServer::start_with(base_config(), options)
        .await
        .expect("start server");
    let admin = server.admin_addr().expect("admin listener");

    let token_only_session = get(admin, "/api/admin/session").await;
    assert_eq!(token_only_session.status, 401);
    let body = token_only_session.json();
    assert_eq!(body["login_enabled"], json!(false));
    assert_eq!(body["token_configured"], json!(true));

    let login = login_request(admin, "root", "whatever").await;
    assert_eq!(login.status, 503);
    assert_eq!(login.json()["error"], json!("admin_login_disabled"));

    let overview = get_bearer(admin, "/api/admin/overview", ADMIN_TOKEN).await;
    assert_eq!(overview.status, 200, "bearer overview: {}", overview.body);
    assert_eq!(overview.json()["stats"]["users"], json!(0));

    let settings = get_bearer(admin, "/api/admin/settings", ADMIN_TOKEN).await;
    assert_eq!(settings.status, 200);
    assert_eq!(
        settings.json()["admin"]["password_login_enabled"],
        json!(false)
    );
    assert_eq!(settings.json()["admin"]["token_configured"], json!(true));

    let created = post_bearer(
        admin,
        "/api/admin/announcements",
        ADMIN_TOKEN,
        &json!({"action": "create", "title": "Bearer only", "body": ""}).to_string(),
    )
    .await;
    assert_eq!(created.status, 200, "bearer write: {}", created.body);

    // A username without a password also does not enable password login.
    let half = ServerOptions {
        db_path: ":memory:".into(),
        admin_token: None,
        admin_username: Some("root".to_string()),
        admin_password: None,
        ..ServerOptions::default()
    };
    let half_server = RunningServer::start_with(base_config(), half)
        .await
        .expect("start half-configured server");
    let half_admin = half_server.admin_addr().expect("admin listener");
    let half_session = get(half_admin, "/api/admin/session").await;
    assert_eq!(half_session.status, 503);
    assert_eq!(half_session.json()["error"], json!("admin_disabled"));
    assert_eq!(half_session.json()["login_enabled"], json!(false));
    let half_login = login_request(half_admin, "root", "x").await;
    assert_eq!(half_login.status, 503);
    assert_eq!(half_login.json()["error"], json!("admin_disabled"));

    server.shutdown().await;
    half_server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Login rate limiting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_login_is_rate_limited_after_five_failures() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let admin = server.admin_addr().expect("admin listener");

    for attempt in 1..=5 {
        let reply = login_request(admin, ADMIN_USER, "wrong-password").await;
        assert_eq!(
            reply.status, 401,
            "failed attempt #{attempt}: {}",
            reply.body
        );
        assert_eq!(reply.json()["error"], json!("invalid_credentials"));
    }
    // Even the correct password is refused while the source IP is locked out.
    let locked = login_request(admin, ADMIN_USER, ADMIN_PASSWORD).await;
    assert_eq!(locked.status, 429, "locked login: {}", locked.body);
    let body = locked.json();
    assert_eq!(body["error"], json!("too_many_login_attempts"));
    let retry_after = body["retry_after"].as_u64().expect("retry_after");
    assert!(
        (600..=900).contains(&retry_after),
        "retry_after should be about 15 minutes: {retry_after}"
    );
    let header = locked
        .header("retry-after")
        .expect("Retry-After header")
        .parse::<u64>()
        .expect("integer Retry-After");
    assert!(header >= 600, "Retry-After: {header}");

    // The bearer-protected risk page reports the lockout counters.
    let risk = get_bearer(admin, "/api/admin/risk", ADMIN_TOKEN).await;
    assert_eq!(risk.status, 200);
    let risk = risk.json();
    assert_eq!(risk["login_protection"]["failures_in_window"], json!(5));
    assert_eq!(risk["login_protection"]["locked_ips"], json!(1));
    assert_eq!(risk["login_protection"]["per_ip_limit"], json!(5));
    assert_eq!(risk["login_protection"]["global_limit"], json!(20));
    assert_eq!(risk["login_protection"]["window_secs"], json!(900));
    assert_eq!(risk["turn_rate_limit_per_min"], json!(30));

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Announcements CRUD + optimistic locking + audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_announcements_crud_validation_and_optimistic_lock() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let admin = server.admin_addr().expect("admin listener");
    let session = admin_login(admin).await;

    let empty = admin_get(admin, "/api/admin/announcements", &session).await;
    assert_eq!(empty.status, 200);
    assert_eq!(empty.json()["total"], json!(0));

    // Validation.
    let no_title = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": "  ", "body": "x"}).to_string(),
    )
    .await;
    assert_eq!(no_title.status, 400);
    assert_eq!(no_title.json()["error"], json!("invalid_title"));
    let huge_title = "x".repeat(241);
    let title_too_long = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": huge_title, "body": ""}).to_string(),
    )
    .await;
    assert_eq!(title_too_long.status, 400);
    assert_eq!(title_too_long.json()["error"], json!("invalid_title"));
    let huge_body = "x".repeat(8001);
    let body_too_long = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": "t", "body": huge_body}).to_string(),
    )
    .await;
    assert_eq!(body_too_long.status, 400);
    assert_eq!(body_too_long.json()["error"], json!("invalid_body"));
    let bad_status = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": "t", "body": "", "status": "archived"}).to_string(),
    )
    .await;
    assert_eq!(bad_status.status, 400);
    assert_eq!(bad_status.json()["error"], json!("invalid_status"));
    let bad_action = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "explode"}).to_string(),
    )
    .await;
    assert_eq!(bad_action.status, 400);
    assert_eq!(bad_action.json()["error"], json!("invalid_action"));

    // Create a draft.
    let draft = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": "第一版", "body": "正文 A"}).to_string(),
    )
    .await;
    assert_eq!(draft.status, 200, "draft: {}", draft.body);
    let draft = draft.json();
    let id = draft["announcement"]["id"]
        .as_i64()
        .expect("announcement id");
    assert_eq!(draft["announcement"]["revision"], json!(1));
    assert_eq!(draft["announcement"]["status"], json!("draft"));
    assert_eq!(draft["announcement"]["published_at"], Value::Null);
    assert_eq!(
        draft["announcement"]["created_at"],
        draft["announcement"]["updated_at"]
    );

    // Stale revision is rejected with 409 + current_revision.
    let stale = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "update", "id": id, "revision": 99, "title": "stale", "body": ""})
            .to_string(),
    )
    .await;
    assert_eq!(stale.status, 409, "stale: {}", stale.body);
    assert_eq!(stale.json()["error"], json!("stale_announcement"));
    assert_eq!(stale.json()["current_revision"], json!(1));

    // Correct revision updates title/body and bumps the revision.
    let updated = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "update", "id": id, "revision": 1, "title": "第二版", "body": "正文 B"})
            .to_string(),
    )
    .await;
    assert_eq!(updated.status, 200, "update: {}", updated.body);
    let updated = updated.json();
    assert_eq!(updated["announcement"]["revision"], json!(2));
    assert_eq!(updated["announcement"]["title"], json!("第二版"));
    assert_eq!(updated["announcement"]["body"], json!("正文 B"));
    assert_eq!(updated["announcement"]["status"], json!("draft"));

    // Publish → published_at is set, revision 3; unpublish clears it.
    let published = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "publish", "id": id, "revision": 2}).to_string(),
    )
    .await;
    assert_eq!(published.status, 200, "publish: {}", published.body);
    let published = published.json();
    assert_eq!(published["announcement"]["revision"], json!(3));
    assert_eq!(published["announcement"]["status"], json!("published"));
    assert!(published["announcement"]["published_at"].as_u64().is_some());
    let published_at = published["announcement"]["published_at"].as_u64().unwrap();
    // Editing a published announcement keeps the original publish time.
    let edited = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "update", "id": id, "revision": 3, "title": "已发布修订", "body": "正文 C"}).to_string(),
    )
    .await;
    assert_eq!(edited.status, 200);
    assert_eq!(edited.json()["announcement"]["revision"], json!(4));
    assert_eq!(edited.json()["announcement"]["status"], json!("published"));
    assert_eq!(
        edited.json()["announcement"]["published_at"],
        json!(published_at)
    );
    let unpublished = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "unpublish", "id": id, "revision": 4}).to_string(),
    )
    .await;
    assert_eq!(unpublished.status, 200);
    assert_eq!(unpublished.json()["announcement"]["revision"], json!(5));
    assert_eq!(unpublished.json()["announcement"]["status"], json!("draft"));
    assert_eq!(
        unpublished.json()["announcement"]["published_at"],
        Value::Null
    );

    // A second announcement shows up newest-first.
    let second = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "create", "title": "已发布公告", "body": "x", "status": "published"})
            .to_string(),
    )
    .await;
    assert_eq!(second.status, 200);
    let listed = admin_get(admin, "/api/admin/announcements", &session)
        .await
        .json();
    assert_eq!(listed["total"], json!(2));
    assert_eq!(listed["announcements"][0]["title"], json!("已发布公告"));

    // Delete requires the current revision.
    let delete_stale = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "delete", "id": id, "revision": 1}).to_string(),
    )
    .await;
    assert_eq!(delete_stale.status, 409);
    let deleted = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "delete", "id": id, "revision": 5}).to_string(),
    )
    .await;
    assert_eq!(deleted.status, 200, "delete: {}", deleted.body);
    assert_eq!(deleted.json()["deleted"], json!(id));
    let missing = admin_post(
        admin,
        "/api/admin/announcements",
        &session,
        &json!({"action": "update", "id": id, "revision": 5, "title": "x"}).to_string(),
    )
    .await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"], json!("announcement_not_found"));
    let listed = admin_get(admin, "/api/admin/announcements", &session)
        .await
        .json();
    assert_eq!(listed["total"], json!(1));

    // Audit trail records announcement writes (and no request bodies/secrets).
    let audit = admin_get(admin, "/api/admin/audit?limit=50", &session).await;
    assert_eq!(audit.status, 200, "audit: {}", audit.body);
    let audit = audit.json();
    let actions: Vec<&str> = audit["audit"]
        .as_array()
        .expect("audit array")
        .iter()
        .filter_map(|row| row["action"].as_str())
        .collect();
    assert!(actions.contains(&"announcement.create"));
    assert!(actions.contains(&"announcement.publish"));
    assert!(actions.contains(&"announcement.delete"));
    assert_eq!(audit["audit"][0]["admin"], json!(ADMIN_USER));
    assert!(!audit.to_string().contains(ADMIN_PASSWORD));

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Risk rules: CRUD + enforced at WS register
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_device_risk_rules_block_and_unblock_ws_registration() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let signal = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");
    let session = admin_login(admin).await;

    let initial = admin_get(admin, "/api/admin/risk", &session).await;
    assert_eq!(initial.status, 200, "risk: {}", initial.body);
    let initial = initial.json();
    assert_eq!(initial["rules"].as_array().map(Vec::len), Some(0));
    assert_eq!(initial["enforced_scope"], json!("device"));
    assert_eq!(initial["turn_rate_limit_per_min"], json!(30));
    assert_eq!(initial["login_protection"]["failures_in_window"], json!(0));

    // Validation.
    for (body, code) in [
        (
            json!({"action": "restrict", "scope": "ip", "target": "1.2.3.4"}),
            "unsupported_scope",
        ),
        (
            json!({"action": "restrict", "scope": "device", "target": ""}),
            "invalid_request",
        ),
        (
            json!({"action": "restrict", "scope": "device", "target": "has space"}),
            "invalid_request",
        ),
        (
            json!({"action": "restrict", "scope": "device", "target": "dev-a", "duration_seconds": 5}),
            "invalid_request",
        ),
        (
            json!({"action": "restrict", "scope": "device", "target": "dev-a", "duration_seconds": 9999999999u64}),
            "invalid_request",
        ),
        (
            json!({"action": "explode", "scope": "device", "target": "dev-a"}),
            "invalid_action",
        ),
    ] {
        let reply = admin_post(admin, "/api/admin/risk", &session, &body.to_string()).await;
        assert_eq!(reply.status, 400, "risk {body}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(code), "risk {body}");
    }

    // Restrict a device for one hour.
    let before = unix_secs();
    let restricted = admin_post(
        admin,
        "/api/admin/risk",
        &session,
        &json!({"action": "restrict", "scope": "device", "target": "blocked-dev", "duration_seconds": 3600, "reason": "异常连接"}).to_string(),
    )
    .await;
    assert_eq!(restricted.status, 200, "restrict: {}", restricted.body);
    let rule = &restricted.json()["rule"];
    assert_eq!(rule["scope"], json!("device"));
    assert_eq!(rule["target"], json!("blocked-dev"));
    assert_eq!(rule["reason"], json!("异常连接"));
    assert_eq!(rule["created_by"], json!(ADMIN_USER));
    let expires_at = rule["expires_at"].as_u64().expect("expires_at");
    assert!(
        expires_at >= before + 3590 && expires_at <= unix_secs() + 3610,
        "expires_at: {expires_at}"
    );

    // The live signal directory now refuses to register that device id.
    let mut ws = connect_ws(signal, "/ws").await;
    ws_send(
        &mut ws,
        json!({"type": "register", "device_id": "blocked-dev"}),
    )
    .await;
    let blocked = ws_recv(&mut ws).await;
    assert_eq!(
        blocked["type"],
        json!("error"),
        "blocked register: {blocked}"
    );
    assert_eq!(blocked["code"], json!("device_restricted"));
    assert_eq!(blocked["op"], json!("register"));

    // Overview shows the device as offline (it was never registered).
    let overview = admin_get(admin, "/api/admin/overview?device_filter=all", &session).await;
    assert_eq!(overview.json()["device_counts"]["online"], json!(0));

    // Clear the rule → the same connection can now register.
    let cleared = admin_post(
        admin,
        "/api/admin/risk",
        &session,
        &json!({"action": "clear", "scope": "device", "target": "blocked-dev"}).to_string(),
    )
    .await;
    assert_eq!(cleared.status, 200, "clear: {}", cleared.body);
    assert_eq!(cleared.json()["removed"], json!(true));
    ws_send(
        &mut ws,
        json!({"type": "register", "device_id": "blocked-dev"}),
    )
    .await;
    let allowed = ws_recv(&mut ws).await;
    assert_eq!(allowed["type"], json!("ack"), "allowed register: {allowed}");
    assert_eq!(allowed["device_id"], json!("blocked-dev"));
    let overview = admin_get(admin, "/api/admin/overview?device_filter=all", &session).await;
    assert_eq!(overview.json()["device_counts"]["online"], json!(1));

    // Clearing a missing rule is an idempotent no-op, not an error.
    let again = admin_post(
        admin,
        "/api/admin/risk",
        &session,
        &json!({"action": "clear", "scope": "device", "target": "blocked-dev"}).to_string(),
    )
    .await;
    assert_eq!(again.status, 200);
    assert_eq!(again.json()["removed"], json!(false));

    let listed = admin_get(admin, "/api/admin/risk", &session).await.json();
    assert_eq!(listed["rules"].as_array().map(Vec::len), Some(0));
    let audit = admin_get(admin, "/api/admin/audit?limit=20", &session)
        .await
        .json();
    let actions: Vec<&str> = audit["audit"]
        .as_array()
        .expect("audit array")
        .iter()
        .filter_map(|row| row["action"].as_str())
        .collect();
    assert!(actions.contains(&"risk.restrict"));
    assert!(actions.contains(&"risk.clear"));

    let _ = ws.close(None).await;
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Device-data requests: query / export / cleanup + audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_device_data_query_export_cleanup() {
    let server = RunningServer::start_with(base_config(), admin_options())
        .await
        .expect("start server");
    let signal = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");
    let alice = token_of(&register(signal, "alice@example.com", "alice", "alice-password").await);
    let created = post_bearer(
        signal,
        "/api/devices",
        &alice,
        &json!({"device_id": "dev-data", "name": "Alice PC", "platform": "linux", "app_version": "0.2.0"}).to_string(),
    )
    .await;
    assert_eq!(created.status, 200, "device upsert: {}", created.body);
    let session = admin_login(admin).await;

    // Query: cookie-authenticated POST still requires CSRF.
    let no_csrf = post_json(
        admin,
        "/api/admin/device-data/query",
        &[("Cookie", &session.cookie)],
        &json!({"device_id": "dev-data"}).to_string(),
    )
    .await;
    assert_eq!(no_csrf.status, 403);
    let bad_device = admin_post(
        admin,
        "/api/admin/device-data/query",
        &session,
        &json!({"device_id": ""}).to_string(),
    )
    .await;
    assert_eq!(bad_device.status, 400);

    let query = admin_post(
        admin,
        "/api/admin/device-data/query",
        &session,
        &json!({"device_id": "dev-data", "request_ref": "REQ-1"}).to_string(),
    )
    .await;
    assert_eq!(query.status, 200, "query: {}", query.body);
    let query = query.json();
    assert_eq!(query["request_ref"], json!("REQ-1"));
    let summary = &query["summary"];
    assert_eq!(summary["device_id"], json!("dev-data"));
    assert_eq!(summary["found"], json!(true));
    assert_eq!(summary["online"], json!(false));
    assert_eq!(summary["registrations"].as_array().map(Vec::len), Some(1));
    assert_eq!(summary["registrations"][0]["username"], json!("alice"));
    assert_eq!(summary["registrations"][0]["platform"], json!("linux"));
    assert_eq!(summary["registrations"][0]["app_version"], json!("0.2.0"));
    assert!(
        summary["note"]
            .as_str()
            .is_some_and(|note| note.contains("不保存"))
    );

    let unknown = admin_post(
        admin,
        "/api/admin/device-data/query",
        &session,
        &json!({"device_id": "no-such-device"}).to_string(),
    )
    .await;
    assert_eq!(unknown.status, 200);
    assert_eq!(unknown.json()["summary"]["found"], json!(false));
    assert_eq!(
        unknown.json()["summary"]["registrations"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    // Export: needs human verification + password re-entry.
    let no_verify = admin_post(
        admin,
        "/api/admin/device-data/export",
        &session,
        &json!({"device_id": "dev-data", "admin_password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(no_verify.status, 400);
    assert_eq!(
        no_verify.json()["error"],
        json!("human_verification_required")
    );
    let no_password = admin_post(
        admin,
        "/api/admin/device-data/export",
        &session,
        &json!({"device_id": "dev-data", "human_verified": true}).to_string(),
    )
    .await;
    assert_eq!(no_password.status, 403);
    assert_eq!(no_password.json()["error"], json!("reauth_required"));
    let wrong_password = admin_post(
        admin,
        "/api/admin/device-data/export",
        &session,
        &json!({"device_id": "dev-data", "human_verified": true, "admin_password": "nope"})
            .to_string(),
    )
    .await;
    assert_eq!(wrong_password.status, 403);
    assert_eq!(
        wrong_password.json()["error"],
        json!("invalid_admin_password")
    );
    let exported = admin_post(
        admin,
        "/api/admin/device-data/export",
        &session,
        &json!({"device_id": "dev-data", "human_verified": true, "admin_password": ADMIN_PASSWORD, "request_ref": "REQ-EXP"}).to_string(),
    )
    .await;
    assert_eq!(exported.status, 200, "export: {}", exported.body);
    let exported = exported.json();
    assert_eq!(exported["exported_by"], json!(ADMIN_USER));
    assert_eq!(exported["request_ref"], json!("REQ-EXP"));
    assert!(exported["exported_at"].as_u64().is_some());
    assert_eq!(
        exported["data"]["registrations"].as_array().map(Vec::len),
        Some(1)
    );

    // Cleanup: validation, "history only" is a documented no-op.
    let mismatch = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "other", "scope": "history_and_identity", "admin_password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(mismatch.status, 400);
    assert_eq!(mismatch.json()["error"], json!("confirmation_mismatch"));
    let bad_scope = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "dev-data", "scope": "everything", "admin_password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(bad_scope.status, 400);
    assert_eq!(bad_scope.json()["error"], json!("invalid_scope"));
    let cleanup_no_password = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "dev-data", "scope": "history_and_identity"}).to_string(),
    )
    .await;
    assert_eq!(cleanup_no_password.status, 403);
    assert_eq!(
        cleanup_no_password.json()["error"],
        json!("reauth_required")
    );

    let history = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "dev-data", "scope": "history", "admin_password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(history.status, 200, "history cleanup: {}", history.body);
    assert_eq!(history.json()["removed_devices"], json!(0));
    assert!(
        history.json()["note"]
            .as_str()
            .is_some_and(|note| note.contains("不保存"))
    );

    // An online device cannot be cleaned up.
    let mut ws = connect_ws(signal, "/ws").await;
    ws_send(
        &mut ws,
        json!({"type": "register", "device_id": "dev-data"}),
    )
    .await;
    assert_eq!(ws_recv(&mut ws).await["type"], json!("ack"));
    let online = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "dev-data", "scope": "history_and_identity", "admin_password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(online.status, 409, "online cleanup: {}", online.body);
    assert_eq!(online.json()["error"], json!("device_online"));

    // Disconnect, then "history + identity" removes the registration row.
    ws_send(
        &mut ws,
        json!({"type": "unregister", "device_id": "dev-data"}),
    )
    .await;
    let acked = ws_recv(&mut ws).await;
    assert_eq!(acked["type"], json!("ack"), "unregister: {acked}");
    let _ = ws.close(None).await;
    let cleaned = admin_post(
        admin,
        "/api/admin/device-data/cleanup",
        &session,
        &json!({"device_id": "dev-data", "confirm_device_id": "dev-data", "scope": "history_and_identity", "admin_password": ADMIN_PASSWORD, "request_ref": "REQ-CLN"}).to_string(),
    )
    .await;
    assert_eq!(cleaned.status, 200, "cleanup: {}", cleaned.body);
    let cleaned = cleaned.json();
    assert_eq!(cleaned["removed_devices"], json!(1));
    assert_eq!(cleaned["scope"], json!("history_and_identity"));
    let devices = admin_get(admin, "/api/admin/devices", &session)
        .await
        .json();
    assert_eq!(devices["total"], json!(0));

    // Audit trail: export + cleanup, with request refs but no passwords.
    let audit = admin_get(admin, "/api/admin/audit?limit=20", &session).await;
    assert_eq!(audit.status, 200);
    let audit = audit.json();
    let rows = audit["audit"].as_array().expect("audit array");
    let export_row = rows
        .iter()
        .find(|row| row["action"] == "device_data.export")
        .expect("export audit row");
    assert_eq!(export_row["target"], json!("dev-data"));
    assert_eq!(export_row["request_ref"], json!("REQ-EXP"));
    assert_eq!(export_row["admin"], json!(ADMIN_USER));
    let cleanup_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| row["action"] == "device_data.cleanup")
        .collect();
    assert!(
        cleanup_rows
            .iter()
            .any(|row| row["detail"] == "scope=history_and_identity removed=1")
    );
    assert!(
        cleanup_rows
            .iter()
            .any(|row| row["detail"] == "scope=history removed=0")
    );
    assert!(!audit.to_string().contains(ADMIN_PASSWORD));

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Configuration parsing / secret redaction
// ---------------------------------------------------------------------------

#[test]
fn admin_env_options_parse_and_debug_redacts_secrets() {
    let env = |key: &str| match key {
        "SGLINK_ADMIN_TOKEN" => Some("SECRET_TOKEN_VALUE".to_string()),
        "SGLINK_ADMIN_USERNAME" => Some("  root  ".to_string()),
        "SGLINK_ADMIN_PASSWORD" => Some(" SECRET_PASSWORD_VALUE ".to_string()),
        "SGLINK_ADMIN_SESSION_TTL_SECS" => Some("7200".to_string()),
        _ => None,
    };
    let (_, options) =
        ServerOptions::from_sources(Vec::<String>::new(), env).expect("parse options");
    assert_eq!(options.admin_token.as_deref(), Some("SECRET_TOKEN_VALUE"));
    assert_eq!(options.admin_username.as_deref(), Some("root"));
    assert_eq!(
        options.admin_password.as_deref(),
        Some(" SECRET_PASSWORD_VALUE "),
        "passwords are not trimmed"
    );
    assert_eq!(options.admin_session_ttl, Duration::from_secs(7200));

    let debug = format!("{options:?}");
    assert!(
        !debug.contains("SECRET_TOKEN_VALUE"),
        "token leaked: {debug}"
    );
    assert!(
        !debug.contains("SECRET_PASSWORD_VALUE"),
        "password leaked: {debug}"
    );
    assert!(debug.contains("admin_username: Some(\"root\")"), "{debug}");

    // Defaults: 8h session TTL and no credentials.
    let defaults = ServerOptions::default();
    assert_eq!(defaults.admin_session_ttl, Duration::from_secs(8 * 3600));
    assert!(defaults.admin_username.is_none());
    assert!(defaults.admin_password.is_none());

    // A too-long admin session TTL is rejected at startup.
    let too_long = ServerOptions::from_sources(Vec::<String>::new(), |key| {
        (key == "SGLINK_ADMIN_SESSION_TTL_SECS").then(|| "604801".to_string())
    });
    assert!(too_long.is_err(), "604801s exceeds the 168h cap");
    let at_cap = ServerOptions::from_sources(Vec::<String>::new(), |key| {
        (key == "SGLINK_ADMIN_SESSION_TTL_SECS").then(|| "604800".to_string())
    });
    assert_eq!(
        at_cap.expect("168h is accepted").1.admin_session_ttl,
        Duration::from_secs(604_800)
    );
    let zero = ServerOptions::from_sources(Vec::<String>::new(), |key| {
        (key == "SGLINK_ADMIN_SESSION_TTL_SECS").then(|| "0".to_string())
    });
    assert!(zero.is_err());
}
