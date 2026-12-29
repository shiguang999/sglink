// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for the v2 server surface: accounts and sessions,
//! devices, admin API + console, TURN REST credentials and SQLite persistence.
//!
//! Every test binds its own listener(s) on `127.0.0.1:0` and uses either an
//! in-memory database or a fresh `tempfile::TempDir` so tests can run in
//! parallel without sharing state or touching the working directory.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sglink_server::{
    Role, RunningServer, ServerConfig, ServerOptions, TurnCredentials, is_expired,
    mint_credentials, turn_password,
};
use sha1::Sha1;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const RECV_TIMEOUT: Duration = Duration::from_secs(10);
const ADMIN_TOKEN: &str = "test-admin-token";
const TURN_SECRET: &str = "test-turn-secret";

// ---------------------------------------------------------------------------
// Fixtures and tiny HTTP / WebSocket clients
// ---------------------------------------------------------------------------

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_secs()
}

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

/// v2 settings for tests that need no admin token or TURN secret.
fn memory_options() -> ServerOptions {
    ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    }
}

/// v2 settings with an admin token, a TURN secret and the full set of v2 knobs
/// used by the API tests.
fn test_options() -> ServerOptions {
    ServerOptions {
        db_path: ":memory:".into(),
        admin_token: Some(ADMIN_TOKEN.to_string()),
        turn_secret: Some(TURN_SECRET.to_string()),
        turn_urls: vec![
            "turn:127.0.0.1:9585?transport=udp".to_string(),
            "turns:turn.example.com:5349?transport=tcp".to_string(),
        ],
        turn_ttl: Duration::from_secs(300),
        session_ttl: Duration::from_secs(3600),
        legacy_relay: true,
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

    /// Value of a response header; `name` is matched case-insensitively.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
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

async fn get_admin(addr: SocketAddr, path: &str, admin_token: &str) -> HttpReply {
    let authorization = format!("Bearer {admin_token}");
    request(
        addr,
        "GET",
        path,
        &[("Authorization", &authorization)],
        None,
    )
    .await
}

async fn post_json(addr: SocketAddr, path: &str, token: Option<&str>, body: &str) -> HttpReply {
    let authorization = token.map(|token| format!("Bearer {token}"));
    let headers: Vec<(&str, &str)> = authorization
        .as_deref()
        .map(|value| vec![("Authorization", value)])
        .unwrap_or_default();
    request(addr, "POST", path, &headers, Some(body)).await
}

async fn post_empty(addr: SocketAddr, path: &str, token: Option<&str>) -> HttpReply {
    let authorization = token.map(|token| format!("Bearer {token}"));
    let headers: Vec<(&str, &str)> = authorization
        .as_deref()
        .map(|value| vec![("Authorization", value)])
        .unwrap_or_default();
    request(addr, "POST", path, &headers, None).await
}

async fn register(addr: SocketAddr, email: &str, username: &str, password: &str) -> HttpReply {
    let body = json!({"email": email, "username": username, "password": password});
    post_json(addr, "/api/auth/register", None, &body.to_string()).await
}

fn token_of(reply: &HttpReply) -> String {
    reply.json()["token"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a token, got: {}", reply.body))
        .to_string()
}

fn independent_turn_password(secret: &str, username: &str) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(username.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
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
// Accounts and sessions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn auth_register_login_me_and_validation() {
    let server = RunningServer::start_with(base_config(Role::All), test_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    let password = "correct horse battery";
    let reply = register(addr, "  Alice@Example.COM ", "Alice", password).await;
    assert_eq!(reply.status, 201, "register: {}", reply.body);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "register content-type: {:?}",
        reply.header("content-type")
    );
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let body = reply.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["token_type"], json!("Bearer"));
    assert_eq!(body["user"]["email"], json!("alice@example.com"));
    assert_eq!(body["user"]["username"], json!("Alice"));
    assert!(body["user"]["id"].as_i64().is_some_and(|id| id > 0));
    assert!(
        body["user"]["created_at"]
            .as_u64()
            .is_some_and(|time| time > 1_600_000_000)
    );
    let token = body["token"].as_str().expect("session token");
    assert_eq!(token.len(), 64, "32 random bytes as hex");
    assert!(token.chars().all(|character| character.is_ascii_hexdigit()));
    assert!(body.get("password").is_none());
    assert!(body["user"].get("password_hash").is_none());
    assert!(
        !reply.body.contains("argon2"),
        "no password hash in response"
    );
    assert_eq!(body["expires_in_secs"], json!(3600));
    let expires_at = body["expires_at"].as_u64().expect("expires_at");
    assert!(expires_at > unix_secs());

    // GET /api/auth/me with the Bearer token.
    let me = get_bearer(addr, "/api/auth/me", token).await;
    assert_eq!(me.status, 200, "me: {}", me.body);
    let me = me.json();
    assert_eq!(me["ok"], json!(true));
    assert_eq!(me["user"]["email"], json!("alice@example.com"));
    assert_eq!(me["user"]["username"], json!("Alice"));
    assert!(me["user"].get("password_hash").is_none());

    // Missing / malformed / unknown credentials → 401 JSON.
    let no_auth = get(addr, "/api/auth/me").await;
    assert_eq!(no_auth.status, 401);
    assert_eq!(no_auth.json()["error"], json!("unauthorized"));
    assert!(
        no_auth
            .header("www-authenticate")
            .is_some_and(|value| value.starts_with("Bearer")),
        "WWW-Authenticate: {:?}",
        no_auth.header("www-authenticate")
    );
    let bad_token = get_bearer(addr, "/api/auth/me", "deadbeef").await;
    assert_eq!(bad_token.status, 401);
    let wrong_scheme_value = format!("Token {token}");
    let wrong_scheme = request(
        addr,
        "GET",
        "/api/auth/me",
        &[("Authorization", &wrong_scheme_value)],
        None,
    )
    .await;
    assert_eq!(wrong_scheme.status, 401);

    // Login accepts email or username, case-insensitively, and accepts
    // `email` / `username` aliases as well as the canonical `email_or_username`.
    let login_email = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "ALICE@EXAMPLE.COM", "password": password}).to_string(),
    )
    .await;
    assert_eq!(login_email.status, 200, "login: {}", login_email.body);
    assert_eq!(login_email.json()["user"]["username"], json!("Alice"));
    let second_token = token_of(&login_email);
    assert_ne!(second_token, token, "each login gets a fresh session token");

    for identifier in ["alice", "ALICE"] {
        let reply = post_json(
            addr,
            "/api/auth/login",
            None,
            &json!({"email_or_username": identifier, "password": password}).to_string(),
        )
        .await;
        assert_eq!(reply.status, 200, "login by username {identifier:?}");
    }
    let alias_login = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"username": "ALICE", "password": password}).to_string(),
    )
    .await;
    assert_eq!(alias_login.status, 200, "login via `username` alias");

    // Wrong password and unknown accounts get the same 401.
    for body in [
        json!({"email_or_username": "alice@example.com", "password": "wrong password"}),
        json!({"email_or_username": "nobody@example.com", "password": password}),
    ] {
        let reply = post_json(addr, "/api/auth/login", None, &body.to_string()).await;
        assert_eq!(reply.status, 401, "body {body}");
        assert_eq!(reply.json()["error"], json!("invalid_credentials"));
        assert_eq!(reply.json()["ok"], json!(false));
    }

    // Malformed / incomplete login bodies → 400 JSON.
    let missing = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"password": password}).to_string(),
    )
    .await;
    assert_eq!(missing.status, 400);
    assert_eq!(missing.json()["error"], json!("invalid_request"));
    let not_json = post_json(addr, "/api/auth/login", None, "{").await;
    assert_eq!(not_json.status, 400);
    assert_eq!(not_json.json()["error"], json!("invalid_json"));
    let empty_body = post_empty(addr, "/api/auth/login", None).await;
    assert_eq!(empty_body.status, 400);
    assert_eq!(empty_body.json()["error"], json!("invalid_json"));

    // Duplicate email / username → 409, including case variants.
    for (body, expected) in [
        (
            json!({"email": "alice@example.com", "username": "alice2", "password": "another password"}),
            "email_taken",
        ),
        (
            json!({"email": "ALICE@EXAMPLE.COM", "username": "alice2", "password": "another password"}),
            "email_taken",
        ),
        (
            json!({"email": "alice2@example.com", "username": "alice", "password": "another password"}),
            "username_taken",
        ),
        (
            json!({"email": "alice2@example.com", "username": "ALICE", "password": "another password"}),
            "username_taken",
        ),
    ] {
        let reply = register(
            addr,
            body["email"].as_str().unwrap(),
            body["username"].as_str().unwrap(),
            body["password"].as_str().unwrap(),
        )
        .await;
        assert_eq!(reply.status, 409, "body {body}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected), "body {body}");
        assert_eq!(reply.json()["ok"], json!(false));
    }

    // Invalid registration input → 400 with a specific code.
    let cases: [(&str, &str, &str, &str); 4] = [
        (
            "not-an-email",
            "bob",
            "long enough password",
            "invalid_email",
        ),
        (
            "bob@example.com",
            "ab",
            "long enough password",
            "invalid_username",
        ),
        ("bob@example.com", "bob", "short", "invalid_password"),
        (
            "bob@example.com",
            "bob smith",
            "long enough password",
            "invalid_username",
        ),
    ];
    for (email, username, password, expected) in cases {
        let reply = register(addr, email, username, password).await;
        assert_eq!(reply.status, 400, "{email}/{username}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected));
    }
    let missing_field = post_json(
        addr,
        "/api/auth/register",
        None,
        &json!({"email": "bob@example.com", "password": "long enough password"}).to_string(),
    )
    .await;
    assert_eq!(missing_field.status, 400);
    assert_eq!(missing_field.json()["error"], json!("invalid_request"));
    let invalid_json = post_json(addr, "/api/auth/register", None, "not json").await;
    assert_eq!(invalid_json.status, 400);
    assert_eq!(invalid_json.json()["error"], json!("invalid_json"));

    // None of the rejected attempts created an extra account.
    let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
        .await
        .json();
    assert_eq!(stats["users"], json!(1));
    assert_eq!(stats["devices"], json!(0));

    server.shutdown().await;
}

#[tokio::test]
async fn sessions_expire_and_logout() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let reply = register(addr, "carol@example.com", "carol", "carol-password").await;
    assert_eq!(reply.status, 201, "register: {}", reply.body);
    assert_eq!(reply.json()["expires_in_secs"], json!(30 * 24 * 60 * 60));
    let first = token_of(&reply);

    let login = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "carol", "password": "carol-password"}).to_string(),
    )
    .await;
    assert_eq!(login.status, 200);
    let second = token_of(&login);
    assert_ne!(first, second);

    assert_eq!(get_bearer(addr, "/api/auth/me", &first).await.status, 200);
    assert_eq!(get_bearer(addr, "/api/auth/me", &second).await.status, 200);

    // Logout revokes only the presented session.
    let logout = post_empty(addr, "/api/auth/logout", Some(&first)).await;
    assert_eq!(logout.status, 200, "logout: {}", logout.body);
    assert_eq!(logout.json()["ok"], json!(true));
    assert_eq!(get_bearer(addr, "/api/auth/me", &first).await.status, 401);
    assert_eq!(get_bearer(addr, "/api/auth/me", &second).await.status, 200);
    // Logging out again with the revoked token is itself unauthorized.
    assert_eq!(
        post_empty(addr, "/api/auth/logout", Some(&first))
            .await
            .status,
        401
    );
    // Logout without any token is unauthorized.
    assert_eq!(post_empty(addr, "/api/auth/logout", None).await.status, 401);

    // Password login still works after a logout (logout only revokes sessions).
    let again = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "carol", "password": "carol-password"}).to_string(),
    )
    .await;
    assert_eq!(again.status, 200, "login after logout: {}", again.body);
    assert_eq!(
        get_bearer(addr, "/api/auth/me", &token_of(&again))
            .await
            .status,
        200
    );

    server.shutdown().await;
}

#[tokio::test]
async fn sessions_expire_after_the_configured_ttl() {
    let options = ServerOptions {
        db_path: ":memory:".into(),
        session_ttl: Duration::from_secs(1),
        ..ServerOptions::default()
    };
    let server = RunningServer::start_with(base_config(Role::Signal), options)
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let reply = register(addr, "dave@example.com", "dave", "dave-password").await;
    assert_eq!(reply.status, 201, "register: {}", reply.body);
    assert_eq!(reply.json()["expires_in_secs"], json!(1));
    let token = token_of(&reply);
    let expires_at = reply.json()["expires_at"].as_u64().expect("expires_at");
    // The TTL starts after the password hash completes, so the fresh session
    // is valid for its full lifetime.
    assert!(
        expires_at > unix_secs(),
        "session was created already expired: expires_at={expires_at}, now={}",
        unix_secs()
    );
    assert_eq!(get_bearer(addr, "/api/auth/me", &token).await.status, 200);

    // Sleep until the expiry second has definitely passed.
    let wait = expires_at.saturating_sub(unix_secs()) + 1;
    tokio::time::sleep(Duration::from_secs(wait)).await;
    let expired = get_bearer(addr, "/api/auth/me", &token).await;
    assert_eq!(expired.status, 401, "expired session: {}", expired.body);
    assert_eq!(expired.json()["error"], json!("unauthorized"));

    // Expiry invalidates the session, not the account: a fresh login works.
    let fresh = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "dave", "password": "dave-password"}).to_string(),
    )
    .await;
    assert_eq!(fresh.status, 200, "fresh login: {}", fresh.body);
    assert_eq!(
        get_bearer(addr, "/api/auth/me", &token_of(&fresh))
            .await
            .status,
        200
    );

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

#[tokio::test]
async fn devices_are_owned_upserted_and_validated() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let alice = token_of(&register(addr, "alice@example.com", "alice", "alice-password").await);
    let bob = token_of(&register(addr, "bob@example.com", "bob", "bob-password").await);

    // Authentication is required.
    assert_eq!(get(addr, "/api/devices").await.status, 401);
    assert_eq!(
        get_bearer(addr, "/api/devices", "not-a-token").await.status,
        401
    );
    assert_eq!(
        post_json(
            addr,
            "/api/devices",
            None,
            &json!({"device_id": "x"}).to_string()
        )
        .await
        .status,
        401
    );

    // Register a device (201-style `created: true` flag in the 200 envelope).
    let reply = post_json(
        addr,
        "/api/devices",
        Some(&alice),
        &json!({
            "device_id": "dev-a",
            "name": "Alice Mac",
            "platform": "macos",
            "app_version": "0.1.0"
        })
        .to_string(),
    )
    .await;
    assert_eq!(reply.status, 200, "upsert: {}", reply.body);
    let body = reply.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["created"], json!(true));
    assert_eq!(body["device"]["device_id"], json!("dev-a"));
    assert_eq!(body["device"]["name"], json!("Alice Mac"));
    assert_eq!(body["device"]["platform"], json!("macos"));
    assert_eq!(body["device"]["app_version"], json!("0.1.0"));
    assert_eq!(body["device"]["online"], json!(false));
    assert!(
        body["device"]["created_at"]
            .as_u64()
            .is_some_and(|value| value > 1_600_000_000)
    );
    assert!(body["device"]["last_seen_at"].as_u64().is_some());
    assert_eq!(body["device"]["last_seen_at"], body["device"]["updated_at"]);

    // Upsert with only `name`: other fields are kept, `created` is false.
    let reply = post_json(
        addr,
        "/api/devices",
        Some(&alice),
        &json!({"device_id": "dev-a", "name": "  Alice Mac (renamed) "}).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    assert_eq!(body["created"], json!(false));
    assert_eq!(body["device"]["name"], json!("Alice Mac (renamed)"));
    assert_eq!(
        body["device"]["platform"],
        json!("macos"),
        "platform retained"
    );
    assert_eq!(
        body["device"]["app_version"],
        json!("0.1.0"),
        "app_version retained"
    );
    assert_eq!(
        body["device"]["created_at"].as_u64(),
        reply.json()["device"]["created_at"].as_u64()
    );

    // A second device for Alice, with defaults for absent optional fields;
    // `id` is accepted as an alias for `device_id`.
    let reply = post_json(
        addr,
        "/api/devices",
        Some(&alice),
        &json!({"id": "dev-b", "platform": "android"}).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200, "alias upsert: {}", reply.body);
    let body = reply.json();
    assert_eq!(body["created"], json!(true));
    assert_eq!(body["device"]["device_id"], json!("dev-b"));
    assert_eq!(
        body["device"]["name"],
        json!("dev-b"),
        "name defaults to device_id"
    );
    assert_eq!(body["device"]["platform"], json!("android"));
    assert_eq!(body["device"]["app_version"], json!(""));

    // List only Alice's devices.
    let list = get_bearer(addr, "/api/devices", &alice).await;
    assert_eq!(list.status, 200, "list: {}", list.body);
    let body = list.json();
    let devices = body["devices"].as_array().expect("devices array");
    assert_eq!(devices.len(), 2);
    let ids: Vec<&str> = devices
        .iter()
        .map(|device| device["device_id"].as_str().expect("device_id"))
        .collect();
    assert!(
        ids.contains(&"dev-a") && ids.contains(&"dev-b"),
        "ids: {ids:?}"
    );
    assert!(
        devices
            .iter()
            .all(|device| device["online"] == json!(false))
    );

    // Fetch one device by id.
    let one = get_bearer(addr, "/api/devices/dev-a", &alice).await;
    assert_eq!(one.status, 200, "get one: {}", one.body);
    assert_eq!(one.json()["device"]["name"], json!("Alice Mac (renamed)"));
    assert_eq!(one.json()["device"]["device_id"], json!("dev-a"));

    // Bob sees none of Alice's devices and cannot fetch them by id.
    let bob_list = get_bearer(addr, "/api/devices", &bob).await;
    assert_eq!(bob_list.status, 200);
    assert_eq!(bob_list.json()["devices"].as_array().unwrap().len(), 0);
    let stolen = get_bearer(addr, "/api/devices/dev-a", &bob).await;
    assert_eq!(stolen.status, 404, "foreign device: {}", stolen.body);
    assert_eq!(stolen.json()["error"], json!("device_not_found"));

    // Device ids are scoped per user: Bob may register his own `dev-a`.
    let bob_upsert = post_json(
        addr,
        "/api/devices",
        Some(&bob),
        &json!({"device_id": "dev-a", "name": "Bob's dev-a", "platform": "linux"}).to_string(),
    )
    .await;
    assert_eq!(bob_upsert.status, 200, "bob upsert: {}", bob_upsert.body);
    assert_eq!(bob_upsert.json()["created"], json!(true));
    assert_eq!(
        get_bearer(addr, "/api/devices/dev-a", &bob).await.status,
        200
    );
    // Alice's row is untouched by Bob's upsert.
    let alice_one = get_bearer(addr, "/api/devices/dev-a", &alice).await.json();
    assert_eq!(alice_one["device"]["name"], json!("Alice Mac (renamed)"));
    assert_eq!(
        get_bearer(addr, "/api/devices", &alice).await.json()["devices"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        get_bearer(addr, "/api/devices", &bob).await.json()["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Unknown device → 404.
    let missing = get_bearer(addr, "/api/devices/ghost", &alice).await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"], json!("device_not_found"));

    // Invalid input → 400 JSON with specific codes.
    for (body, expected) in [
        (json!({"device_id": ""}), "invalid_device_id"),
        (json!({"device_id": "has space"}), "invalid_device_id"),
        (json!({"device_id": "x".repeat(129)}), "invalid_device_id"),
        (json!({"device_id": "dev-c", "name": "   "}), "invalid_name"),
        (
            json!({"device_id": "dev-c", "platform": "p".repeat(65)}),
            "invalid_platform",
        ),
        (
            json!({"device_id": "dev-c", "app_version": "v".repeat(33)}),
            "invalid_app_version",
        ),
        (json!({"name": "no id"}), "invalid_request"),
    ] {
        let reply = post_json(addr, "/api/devices", Some(&alice), &body.to_string()).await;
        assert_eq!(reply.status, 400, "body {body}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected), "body {body}");
    }
    let invalid_json = post_json(addr, "/api/devices", Some(&alice), "{").await;
    assert_eq!(invalid_json.status, 400);
    assert_eq!(invalid_json.json()["error"], json!("invalid_json"));

    server.shutdown().await;
}

/// The exact contract the desktop client relies on for
/// 「账号登录 → 我的设备 → 发起 ID 连接 → 退出登录」, exercised as one flow:
/// register + login (by email or username) → upsert/list the account's devices
/// → a second account cannot see them → logout revokes only the presented
/// token.
#[tokio::test]
async fn account_login_devices_and_logout_end_to_end() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // 1. Register: 201 + a bearer token + public user fields (never a hash).
    let password = "alice-password";
    let registered = register(addr, "Alice@Example.com", "Alice", password).await;
    assert_eq!(registered.status, 201, "register: {}", registered.body);
    let reg = registered.json();
    assert_eq!(reg["ok"], json!(true));
    assert_eq!(reg["token_type"], json!("Bearer"));
    assert_eq!(reg["user"]["email"], json!("alice@example.com"));
    assert_eq!(reg["user"]["username"], json!("Alice"));
    assert!(!registered.body.contains("argon2"));
    let alice_id = reg["user"]["id"].as_i64().expect("user id");
    let first_token = reg["token"].as_str().expect("register token").to_string();

    // 2. Login accepts either email or username, each login gets its own token.
    let login_email = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "alice@example.com", "password": password}).to_string(),
    )
    .await;
    assert_eq!(
        login_email.status, 200,
        "login by email: {}",
        login_email.body
    );
    let login_email = login_email.json();
    assert_eq!(login_email["ok"], json!(true));
    assert_eq!(login_email["token_type"], json!("Bearer"));
    assert_eq!(login_email["user"]["username"], json!("Alice"));
    assert!(
        login_email["expires_in_secs"]
            .as_u64()
            .is_some_and(|value| value > 0)
    );
    assert!(
        login_email["expires_at"]
            .as_u64()
            .is_some_and(|value| value > unix_secs())
    );
    let email_token = login_email["token"]
        .as_str()
        .expect("login token")
        .to_string();
    assert_ne!(email_token, first_token);

    let login_username = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "alice", "password": password}).to_string(),
    )
    .await;
    assert_eq!(
        login_username.status, 200,
        "login by username: {}",
        login_username.body
    );
    let username_token = token_of(&login_username);
    let wrong_password = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "alice", "password": "wrong password"}).to_string(),
    )
    .await;
    assert_eq!(wrong_password.status, 401);
    assert_eq!(wrong_password.json()["error"], json!("invalid_credentials"));

    // 3. Register the computer itself and a second device under Alice's account.
    let mac = post_json(
        addr,
        "/api/devices",
        Some(&email_token),
        &json!({
            "device_id": "alice-mac",
            "name": "Alice MacBook",
            "platform": "macos",
            "app_version": "0.2.0"
        })
        .to_string(),
    )
    .await;
    assert_eq!(mac.status, 200, "create device: {}", mac.body);
    let mac = mac.json();
    assert_eq!(mac["ok"], json!(true));
    assert_eq!(mac["created"], json!(true));
    assert_eq!(mac["device"]["device_id"], json!("alice-mac"));
    assert_eq!(mac["device"]["name"], json!("Alice MacBook"));
    assert_eq!(mac["device"]["platform"], json!("macos"));
    assert_eq!(mac["device"]["app_version"], json!("0.2.0"));
    assert_eq!(mac["device"]["online"], json!(false));
    assert_eq!(mac["device"]["user_id"], json!(alice_id));
    assert!(
        mac["device"]["last_seen_at"]
            .as_u64()
            .is_some_and(|value| value > 1_600_000_000)
    );

    let phone = post_json(
        addr,
        "/api/devices",
        Some(&email_token),
        &json!({
            "device_id": "alice-phone",
            "name": "Alice Phone",
            "platform": "android",
            "app_version": "0.2.0"
        })
        .to_string(),
    )
    .await;
    assert_eq!(phone.status, 200, "create second device: {}", phone.body);
    assert_eq!(phone.json()["created"], json!(true));
    assert_eq!(phone.json()["device"]["device_id"], json!("alice-phone"));

    // 4. List with the register-issued token: both devices, sorted by
    //    last_seen_at DESC, each carrying everything "我的设备" needs.
    let list = get_bearer(addr, "/api/devices", &first_token).await;
    assert_eq!(list.status, 200, "list: {}", list.body);
    let listed = list.json();
    assert_eq!(listed["ok"], json!(true));
    let devices = listed["devices"].as_array().expect("devices array");
    assert_eq!(devices.len(), 2, "only Alice's two devices: {listed}");
    let mut ids: Vec<&str> = devices
        .iter()
        .map(|device| device["device_id"].as_str().expect("device_id"))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["alice-mac", "alice-phone"]);
    for device in devices {
        for field in [
            "user_id",
            "device_id",
            "name",
            "platform",
            "app_version",
            "created_at",
            "updated_at",
            "last_seen_at",
            "online",
        ] {
            assert!(
                device.get(field).is_some(),
                "device field `{field}` missing from {device}"
            );
        }
    }
    let seen: Vec<u64> = devices
        .iter()
        .map(|device| device["last_seen_at"].as_u64().expect("last_seen_at"))
        .collect();
    assert!(
        seen.windows(2).all(|pair| pair[0] >= pair[1]),
        "devices must be sorted by last_seen_at DESC: {seen:?}"
    );

    // 5. Fetch one device by the id a client uses for an ID connection.
    let one = get_bearer(addr, "/api/devices/alice-mac", &username_token).await;
    assert_eq!(one.status, 200, "get device: {}", one.body);
    assert_eq!(one.json()["device"]["device_id"], json!("alice-mac"));
    assert_eq!(one.json()["device"]["name"], json!("Alice MacBook"));

    // 6. A second account sees none of Alice's devices and any foreign id is
    //    an indistinguishable 404 (no existence leak).
    let bob_registered = register(addr, "bob@example.com", "bob", "bob-password").await;
    assert_eq!(
        bob_registered.status, 201,
        "bob register: {}",
        bob_registered.body
    );
    let bob = token_of(&bob_registered);
    let bob_list = get_bearer(addr, "/api/devices", &bob).await;
    assert_eq!(bob_list.status, 200);
    assert_eq!(bob_list.json()["devices"], json!([]));
    let stolen = get_bearer(addr, "/api/devices/alice-mac", &bob).await;
    assert_eq!(stolen.status, 404, "foreign device: {}", stolen.body);
    assert_eq!(stolen.json()["error"], json!("device_not_found"));
    let bob_upsert = post_json(
        addr,
        "/api/devices",
        Some(&bob),
        &json!({"device_id": "bob-pc", "name": "Bob PC", "platform": "windows"}).to_string(),
    )
    .await;
    assert_eq!(bob_upsert.status, 200, "bob upsert: {}", bob_upsert.body);
    assert_eq!(bob_upsert.json()["created"], json!(true));
    assert_eq!(
        get_bearer(addr, "/api/devices", &first_token).await.json()["devices"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "Bob's device must not appear in Alice's list"
    );
    assert_eq!(
        get_bearer(addr, "/api/devices", &bob).await.json()["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 7. Presence: `online` reflects a live WS `register` of the same
    //    device_id, so the list can show which account devices are reachable
    //    for an ID connection.
    let mut ws = connect_ws(addr, "/ws").await;
    ws_send(
        &mut ws,
        json!({"type": "register", "device_id": "alice-mac"}),
    )
    .await;
    let ack = ws_recv(&mut ws).await;
    assert_eq!(ack["type"], json!("ack"));
    assert_eq!(ack["op"], json!("register"));
    let listed = get_bearer(addr, "/api/devices", &first_token).await.json();
    let listed = listed["devices"].as_array().expect("devices array");
    let mac_row = listed
        .iter()
        .find(|device| device["device_id"] == json!("alice-mac"))
        .expect("alice-mac listed");
    assert_eq!(
        mac_row["online"],
        json!(true),
        "a WS-registered device is online: {listed:?}"
    );
    let phone_row = listed
        .iter()
        .find(|device| device["device_id"] == json!("alice-phone"))
        .expect("alice-phone listed");
    assert_eq!(phone_row["online"], json!(false));
    drop(ws);

    // 8. Logout revokes only the presented token, immediately; the other
    //    sessions of the same account and Bob's session stay valid.
    let logout = post_empty(addr, "/api/auth/logout", Some(&email_token)).await;
    assert_eq!(logout.status, 200, "logout: {}", logout.body);
    assert_eq!(logout.json()["ok"], json!(true));
    for path in ["/api/auth/me", "/api/devices", "/api/devices/alice-mac"] {
        let reply = get_bearer(addr, path, &email_token).await;
        assert_eq!(reply.status, 401, "{path} after logout: {}", reply.body);
        assert_eq!(reply.json()["error"], json!("unauthorized"));
    }
    assert_eq!(
        get_bearer(addr, "/api/auth/me", &first_token).await.status,
        200
    );
    assert_eq!(
        get_bearer(addr, "/api/devices", &username_token)
            .await
            .status,
        200
    );
    assert_eq!(get_bearer(addr, "/api/devices", &bob).await.status, 200);
    // Logout changes nothing about the account: password login still works.
    let again = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "alice", "password": password}).to_string(),
    )
    .await;
    assert_eq!(again.status, 200, "login after logout: {}", again.body);
    assert_eq!(
        get_bearer(addr, "/api/auth/me", &token_of(&again))
            .await
            .status,
        200
    );

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Admin API + console
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_api_requires_token_and_reports_stats_users_and_devices() {
    let server = RunningServer::start_with(base_config(Role::All), test_options())
        .await
        .expect("start server");
    let signal = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    let alice = token_of(&register(signal, "alice@example.com", "alice", "alice-password").await);
    let bob = token_of(&register(signal, "bob@example.com", "bob", "bob-password").await);
    for (token, body) in [
        (
            &alice,
            json!({"device_id": "dev-a", "name": "Alice Mac", "platform": "macos", "app_version": "0.1.0"}),
        ),
        (
            &alice,
            json!({"device_id": "dev-b", "name": "Alice Phone", "platform": "android"}),
        ),
        (
            &bob,
            json!({"device_id": "bob-device", "name": "Bob PC", "platform": "windows"}),
        ),
    ] {
        let reply = post_json(signal, "/api/devices", Some(token), &body.to_string()).await;
        assert_eq!(reply.status, 200, "device upsert: {}", reply.body);
    }

    // --- admin auth: missing, wrong bearer, wrong scheme, wrong X-Admin-Token.
    let no_token = get(admin, "/api/admin/stats").await;
    assert_eq!(no_token.status, 401);
    assert_eq!(no_token.json()["error"], json!("admin_unauthorized"));
    assert!(no_token.header("www-authenticate").is_some());
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/stats",
            &[("Authorization", "Bearer wrong")],
            None
        )
        .await
        .status,
        401
    );
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/users",
            &[("Authorization", "Basic abc")],
            None
        )
        .await
        .status,
        401
    );
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/devices",
            &[("X-Admin-Token", "wrong")],
            None
        )
        .await
        .status,
        401
    );
    // `X-Admin-Token` is accepted as an alternative to Bearer.
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/stats",
            &[("X-Admin-Token", ADMIN_TOKEN)],
            None
        )
        .await
        .status,
        200
    );
    // A wrong X-Admin-Token alongside a correct Bearer is still accepted.
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/stats",
            &[
                ("X-Admin-Token", "wrong"),
                ("Authorization", "Bearer wrong")
            ],
            None
        )
        .await
        .status,
        401
    );
    // A wrong X-Admin-Token alongside a correct Bearer is still accepted.
    let correct_bearer = format!("Bearer {ADMIN_TOKEN}");
    assert_eq!(
        request(
            admin,
            "GET",
            "/api/admin/stats",
            &[
                ("X-Admin-Token", "wrong"),
                ("Authorization", &correct_bearer)
            ],
            None
        )
        .await
        .status,
        200
    );

    // --- stats before any WebSocket connects.
    let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN).await;
    assert_eq!(stats.status, 200, "stats: {}", stats.body);
    assert_eq!(stats.header("cache-control"), Some("no-store"));
    let stats = stats.json();
    assert_eq!(stats["ok"], json!(true));
    assert_eq!(stats["users"], json!(2));
    assert_eq!(stats["devices"], json!(3));
    assert_eq!(stats["online_devices"], json!(0));
    assert_eq!(stats["active_sessions"], json!(2));
    assert_eq!(stats["turn_configured"], json!(true));
    assert_eq!(stats["admin_configured"], json!(true));
    assert_eq!(stats["role"], json!("all"));
    assert!(stats["time"].as_u64().is_some());
    assert!(stats["uptime_secs"].as_u64().is_some());

    // --- users list: no password hashes, device and session counts present.
    let users = get_admin(admin, "/api/admin/users", ADMIN_TOKEN).await;
    assert_eq!(users.status, 200, "users: {}", users.body);
    assert!(!users.body.contains("argon2") && !users.body.contains("password_hash"));
    let users = users.json();
    let listed = users["users"].as_array().expect("users array");
    assert_eq!(listed.len(), 2);
    let alice_row = listed
        .iter()
        .find(|user| user["username"] == json!("alice"))
        .expect("alice row");
    assert_eq!(alice_row["email"], json!("alice@example.com"));
    assert_eq!(alice_row["device_count"], json!(2));
    assert_eq!(alice_row["active_sessions"], json!(1));
    assert!(alice_row["created_at"].as_u64().is_some());
    let bob_row = listed
        .iter()
        .find(|user| user["username"] == json!("bob"))
        .expect("bob row");
    assert_eq!(bob_row["device_count"], json!(1));

    // --- devices list before presence: all offline, owner identity attached.
    let devices = get_admin(admin, "/api/admin/devices", ADMIN_TOKEN).await;
    assert_eq!(devices.status, 200, "devices: {}", devices.body);
    assert!(!devices.body.contains("argon2"));
    let devices = devices.json();
    let listed = devices["devices"].as_array().expect("devices array");
    assert_eq!(listed.len(), 3);
    let dev_a = listed
        .iter()
        .find(|device| device["device_id"] == json!("dev-a"))
        .expect("dev-a row");
    assert_eq!(dev_a["username"], json!("alice"));
    assert_eq!(dev_a["email"], json!("alice@example.com"));
    assert_eq!(dev_a["platform"], json!("macos"));
    assert_eq!(dev_a["online"], json!(false));
    let bob_device = listed
        .iter()
        .find(|device| device["device_id"] == json!("bob-device"))
        .expect("bob-device row");
    assert_eq!(bob_device["username"], json!("bob"));

    // --- a WebSocket `register` with a stored device id counts as online.
    let mut ws = connect_ws(signal, "/ws").await;
    ws_send(&mut ws, json!({"type": "register", "device_id": "dev-a"})).await;
    let ack = ws_recv(&mut ws).await;
    assert_eq!(ack["type"], json!("ack"));
    assert_eq!(ack["device_id"], json!("dev-a"));

    let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
        .await
        .json();
    assert_eq!(stats["online_devices"], json!(1));
    let devices = get_admin(admin, "/api/admin/devices", ADMIN_TOKEN)
        .await
        .json();
    let listed = devices["devices"].as_array().unwrap();
    let dev_a = listed
        .iter()
        .find(|device| device["device_id"] == json!("dev-a"))
        .unwrap();
    assert_eq!(
        dev_a["online"],
        json!(true),
        "WS presence reflected in admin list"
    );
    let alice_other = listed
        .iter()
        .find(|device| device["device_id"] == json!("dev-b"))
        .unwrap();
    assert_eq!(alice_other["online"], json!(false));
    // The user-facing device API reflects presence as well.
    let alice_devices = get_bearer(signal, "/api/devices", &alice).await.json();
    let alice_dev_a = alice_devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == json!("dev-a"))
        .unwrap();
    assert_eq!(alice_dev_a["online"], json!(true));

    // --- the admin API exists only on the 9588 listener, not on 9585.
    assert_eq!(get(signal, "/api/admin/stats").await.status, 404);
    assert_eq!(get(signal, "/api/admin/users").await.status, 404);

    // --- closing the WebSocket returns the device to offline.
    ws.close(None).await.expect("close WS");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
            .await
            .json();
        if stats["online_devices"] == json!(0) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "online_devices stayed at {}",
            stats["online_devices"]
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let devices = get_admin(admin, "/api/admin/devices", ADMIN_TOKEN)
        .await
        .json();
    let listed = devices["devices"].as_array().unwrap();
    let dev_a = listed
        .iter()
        .find(|device| device["device_id"] == json!("dev-a"))
        .unwrap();
    assert_eq!(dev_a["online"], json!(false));
    assert_eq!(
        get_bearer(signal, "/api/devices/dev-a", &alice)
            .await
            .json()["device"]["online"],
        json!(false)
    );

    server.shutdown().await;
}

#[tokio::test]
async fn admin_console_is_self_contained_and_admin_api_can_be_disabled() {
    // No SGLINK_ADMIN_TOKEN configured: console page + /health still work, but
    // every admin API answers 503 admin_disabled.
    let options = ServerOptions {
        db_path: ":memory:".into(),
        admin_token: None,
        ..ServerOptions::default()
    };
    let server = RunningServer::start_with(base_config(Role::All), options)
        .await
        .expect("start server");
    let admin = server.admin_addr().expect("admin listener");
    let signal = server.signal_addr().expect("signal listener");
    let web = server.web_addr().expect("web listener");

    for path in [
        "/",
        "/admin",
        "/admin/overview",
        "/admin/resources",
        "/admin/data",
        "/admin/risk",
        "/admin/announcements",
        "/admin/settings",
        "/admin/about",
        "/admin/login",
    ] {
        let reply = get(admin, path).await;
        assert_eq!(reply.status, 200, "GET admin {path}");
        assert!(
            reply
                .header("content-type")
                .is_some_and(|value| value.contains("text/html")),
            "admin {path} content-type: {:?}",
            reply.header("content-type")
        );
        assert_eq!(reply.header("cache-control"), Some("no-store"));
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
        assert!(
            reply
                .header("content-security-policy")
                .is_some_and(|value| value.contains("default-src 'self'")),
            "CSP missing at {path}"
        );
        assert!(
            reply.body.contains("SgLink 管理台"),
            "title missing at {path}"
        );
        // The console shell is split into same-origin static assets, so the
        // tightened CSP (no 'unsafe-inline') can apply and the page stays
        // publicly cache-free without embedding any API data or the token.
        assert!(
            reply.body.contains(r#"src="/admin/assets/admin.js""#),
            "admin.js script missing at {path}"
        );
        assert!(
            reply.body.contains(r#"href="/admin/assets/admin.css""#),
            "admin.css link missing at {path}"
        );
        assert!(
            !reply.body.contains("<script>") && !reply.body.contains("<style>"),
            "{path} must not contain inline scripts or styles"
        );
        assert!(
            !reply.body.contains("SGLINK_ADMIN_TOKEN")
                && !reply.body.contains(r#"id="admin-token""#),
            "{path} must not embed the admin bearer token"
        );
        assert!(
            !reply.body.contains(r#"<script src="http"#)
                && !reply.body.contains(r#"<link rel="stylesheet" href="http"#),
            "{path} must not load external resources"
        );
    }

    // Static assets are public, same-origin and carry the console logic.
    let script = get(admin, "/admin/assets/admin.js").await;
    assert_eq!(script.status, 200);
    assert!(
        script
            .header("content-type")
            .is_some_and(|value| value.contains("javascript")),
        "admin.js content-type: {:?}",
        script.header("content-type")
    );
    for needle in [
        "/api/admin/session",
        "/api/admin/login",
        "/api/admin/overview",
        "/api/admin/resources",
        "/api/admin/announcements",
        "/api/admin/risk",
    ] {
        assert!(
            script.body.contains(needle),
            "admin.js does not call {needle}"
        );
    }
    // The browser bundle never carries the bearer token (nor a token input):
    // the console signs in with the password cookie and reads its CSRF token
    // from /api/admin/session. The env var name may appear in a help hint, but
    // no Authorization header is ever built in the page.
    assert!(!script.body.contains("Authorization"));
    assert!(!script.body.contains(r#"id="admin-token""#));
    assert!(!script.body.contains("http://") && !script.body.contains("https://"));
    let css = get(admin, "/admin/assets/admin.css").await;
    assert_eq!(css.status, 200);
    assert!(
        css.header("content-type")
            .is_some_and(|value| value.contains("text/css")),
        "admin.css content-type: {:?}",
        css.header("content-type")
    );

    for path in [
        "/api/admin/stats",
        "/api/admin/users",
        "/api/admin/devices",
        "/api/admin/overview",
        "/api/admin/resources",
        "/api/admin/settings",
        "/api/admin/announcements",
        "/api/admin/risk",
        "/api/admin/sessions",
        "/api/admin/audit",
        "/api/admin/session",
    ] {
        let reply = get(admin, path).await;
        assert_eq!(reply.status, 503, "disabled {path}");
        assert_eq!(reply.json()["error"], json!("admin_disabled"));
        assert_eq!(reply.json()["ok"], json!(false));
        // Even a supplied token does not make the disabled API respond.
        let with_token = get_admin(admin, path, ADMIN_TOKEN).await;
        assert_eq!(with_token.status, 503);
    }
    // Login is disabled too while no credentials at all are configured.
    let disabled_login = request(
        admin,
        "POST",
        "/api/admin/login",
        &[("Content-Type", "application/json")],
        Some(r#"{"username":"admin","password":"x"}"#),
    )
    .await;
    assert_eq!(disabled_login.status, 503);
    assert_eq!(disabled_login.json()["error"], json!("admin_disabled"));
    assert_eq!(get(admin, "/does-not-exist").await.status, 404);
    assert_eq!(get(admin, "/admin/nope").await.status, 404);

    // /health stays public and keeps its v1 service names; the 9589 web client
    // and the signal listener on 9585 are untouched.
    let health = get(admin, "/health").await;
    assert_eq!(health.status, 200);
    assert_eq!(health.json()["service"], json!("sglink-admin"));
    assert_eq!(health.json()["role"], json!("all"));
    assert_eq!(get(signal, "/health").await.status, 200);
    for path in ["/", "/app"] {
        let reply = get(web, path).await;
        assert_eq!(reply.status, 200);
        assert!(
            reply.body.contains("<title>SgLink · Web 客户端</title>"),
            "9589 web client title missing at {path}"
        );
    }

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// TURN REST credentials
// ---------------------------------------------------------------------------

#[tokio::test]
async fn turn_credentials_match_coturn_rest_hmac_and_ttl() {
    let server = RunningServer::start_with(base_config(Role::Signal), test_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // --- defaults: random name, configured TTL/URLs, HMAC-SHA1 password.
    let before = unix_secs();
    let reply = request(addr, "POST", "/api/turn-credentials", &[], None).await;
    let after = unix_secs();
    assert_eq!(reply.status, 200, "turn: {}", reply.body);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let body = reply.json();
    assert_eq!(body["ok"], json!(true));
    let username = body["username"].as_str().expect("username");
    let password = body["password"].as_str().expect("password");
    let (expiry_text, name) = username
        .split_once(':')
        .unwrap_or_else(|| panic!("username must be `<expiry>:<name>`, got {username:?}"));
    let expiry: u64 = expiry_text.parse().expect("numeric expiry");
    assert_eq!(body["expires_at"], json!(expiry));
    assert_eq!(body["ttl"], json!(300));
    assert!(
        expiry >= before + 300 && expiry <= after + 300,
        "expiry {expiry} not in [{}, {}]",
        before + 300,
        after + 300
    );
    assert!(name.starts_with("sglink-"), "random default name: {name}");
    assert!(name.len() > "sglink-".len());
    // Independently computed coturn REST signature (base64(HMAC-SHA1(secret, username))).
    let expected = independent_turn_password(TURN_SECRET, username);
    assert_eq!(password, expected);
    assert_eq!(turn_password(TURN_SECRET, username), expected);
    assert_ne!(
        independent_turn_password("some-other-secret", username),
        expected
    );
    assert_eq!(
        body["urls"],
        json!([
            "turn:127.0.0.1:9585?transport=udp",
            "turns:turn.example.com:5349?transport=tcp"
        ])
    );

    // --- `device_id` names the credential; explicit `ttl_secs` is honoured.
    let before = unix_secs();
    let reply = post_json(
        addr,
        "/api/turn-credentials",
        None,
        &json!({"device_id": "dev-a", "ttl_secs": 120}).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200, "device turn: {}", reply.body);
    let body = reply.json();
    let username = body["username"].as_str().unwrap();
    let (expiry_text, name) = username.split_once(':').unwrap();
    let expiry: u64 = expiry_text.parse().unwrap();
    assert_eq!(name, "dev-a");
    assert_eq!(body["ttl"], json!(120));
    assert_eq!(body["expires_at"], json!(expiry));
    assert!(expiry >= before + 120 && expiry <= unix_secs() + 120);
    assert_eq!(
        body["password"],
        json!(independent_turn_password(TURN_SECRET, username))
    );

    // `name` takes precedence over `device_id`.
    let reply = post_json(
        addr,
        "/api/turn-credentials",
        None,
        &json!({"name": "custom", "device_id": "dev-a", "ttl_secs": 60}).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200);
    assert!(
        reply.json()["username"]
            .as_str()
            .unwrap()
            .ends_with(":custom")
    );

    // --- TTL/expiry: a 1-second credential is expired after its expiry second.
    let reply = post_json(
        addr,
        "/api/turn-credentials",
        None,
        &json!({"name": "short", "ttl_secs": 1}).to_string(),
    )
    .await;
    assert_eq!(reply.status, 200, "short ttl: {}", reply.body);
    let body = reply.json();
    let expires_at = body["expires_at"].as_u64().expect("expires_at");
    assert_eq!(body["ttl"], json!(1));
    assert_eq!(body["username"], json!(format!("{expires_at}:short")));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(
        is_expired(expires_at, unix_secs()),
        "1s credential must be expired"
    );

    // --- input validation.
    for (body, expected) in [
        (json!({"ttl_secs": 0}), "invalid_ttl"),
        (json!({"ttl_secs": 3601}), "invalid_ttl"),
        (json!({"name": "bad:name"}), "invalid_name"),
        (json!({"name": "two words"}), "invalid_name"),
        (json!({"name": ""}), "invalid_name"),
        (json!({"name": "x".repeat(65)}), "invalid_name"),
    ] {
        let reply = post_json(addr, "/api/turn-credentials", None, &body.to_string()).await;
        assert_eq!(reply.status, 400, "body {body}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected), "body {body}");
    }
    for (raw, expected) in [
        ("{", "invalid_json"),
        (r#"{"ttl_secs":"abc"}"#, "invalid_request"),
    ] {
        let reply = post_json(addr, "/api/turn-credentials", None, raw).await;
        assert_eq!(reply.status, 400, "raw {raw}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected), "raw {raw}");
    }
    // Only POST is routed.
    assert_eq!(get(addr, "/api/turn-credentials").await.status, 405);

    // --- pure helper: known secret/name/expiry vector and expiry boundary.
    let fixed = mint_credentials(
        "test-turn-secret",
        "alice",
        &["turn:9585?transport=udp".to_string()],
        1_700_000_000,
        600,
    );
    assert_eq!(fixed.username, "1700000600:alice");
    assert_eq!(fixed.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
    assert_eq!(fixed.expires_at, 1_700_000_600);
    assert_eq!(fixed.ttl, 600);
    assert!(!is_expired(fixed.expires_at, 1_700_000_599));
    assert!(is_expired(fixed.expires_at, 1_700_000_600));
    assert!(is_expired(fixed.expires_at, 1_700_000_601));
    let vector: TurnCredentials = mint_credentials("north", "alice", &[], 1_700_000_000, 0);
    assert_eq!(vector.expires_at, 1_700_000_000);
    assert!(is_expired(vector.expires_at, 1_700_000_000));

    server.shutdown().await;
}

#[tokio::test]
async fn turn_endpoint_is_disabled_without_secret_and_rate_limited() {
    // --- no SGLINK_TURN_SECRET → 503 turn_disabled.
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    let reply = request(addr, "POST", "/api/turn-credentials", &[], None).await;
    assert_eq!(reply.status, 503, "disabled turn: {}", reply.body);
    assert_eq!(reply.json()["error"], json!("turn_disabled"));
    assert_eq!(reply.json()["ok"], json!(false));
    server.shutdown().await;

    // --- configured: 30 requests per minute per peer IP, then 429.
    let options = ServerOptions {
        db_path: ":memory:".into(),
        turn_secret: Some(TURN_SECRET.to_string()),
        ..ServerOptions::default()
    };
    let server = RunningServer::start_with(base_config(Role::Signal), options)
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    for index in 0..30 {
        let reply = request(addr, "POST", "/api/turn-credentials", &[], None).await;
        assert_eq!(reply.status, 200, "request {index}: {}", reply.body);
    }
    let limited = request(addr, "POST", "/api/turn-credentials", &[], None).await;
    assert_eq!(limited.status, 429, "31st request: {}", limited.body);
    assert_eq!(limited.json()["error"], json!("rate_limited"));
    let retry_after: u64 = limited
        .header("retry-after")
        .expect("Retry-After header")
        .parse()
        .expect("Retry-After is integer seconds");
    assert!(
        (1..=60).contains(&retry_after),
        "Retry-After: {retry_after}"
    );
    // The rate limit is checked before body validation, so even a malformed
    // request is rejected with 429 while the budget is exhausted.
    let still_limited = post_json(addr, "/api/turn-credentials", None, "{").await;
    assert_eq!(still_limited.status, 429);

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// SQLite persistence across restart
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sqlite_state_survives_a_server_restart() {
    let dir: TempDir = tempfile::tempdir().expect("tempdir");
    // A nested path also exercises parent-directory creation.
    let db_path = dir.path().join("nested").join("sglink.db");
    let options = ServerOptions {
        db_path: db_path.clone(),
        admin_token: Some(ADMIN_TOKEN.to_string()),
        turn_secret: Some(TURN_SECRET.to_string()),
        ..ServerOptions::default()
    };
    let config = base_config(Role::All);

    // --- first process lifetime.
    let server = RunningServer::start_with(config.clone(), options.clone())
        .await
        .expect("start server");
    assert_eq!(server.db_path(), db_path.as_path());
    let addr = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    let reply = register(addr, "dora@example.com", "dora", "dora-password").await;
    assert_eq!(reply.status, 201, "register: {}", reply.body);
    let token = token_of(&reply);
    let user_id = reply.json()["user"]["id"].as_i64().expect("user id");
    let device = post_json(
        addr,
        "/api/devices",
        Some(&token),
        &json!({
            "device_id": "dora-mac",
            "name": "Dora Mac",
            "platform": "macos",
            "app_version": "0.2.0"
        })
        .to_string(),
    )
    .await;
    assert_eq!(device.status, 200, "device: {}", device.body);
    let before = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
        .await
        .json();
    assert_eq!(before["users"], json!(1));
    assert_eq!(before["devices"], json!(1));

    server.shutdown().await;

    // --- on-disk evidence: file exists; clear-text password/token are absent,
    // hashes are present, and the rows are in users/sessions/devices.
    assert!(
        db_path.is_file(),
        "database file {} was not created",
        db_path.display()
    );
    assert!(std::fs::metadata(&db_path).expect("db metadata").len() > 0);
    {
        let connection = rusqlite::Connection::open(&db_path).expect("open db for inspection");
        let (password_hash, email): (String, String) = connection
            .query_row(
                "SELECT password_hash, email FROM users WHERE id = ?1",
                [user_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("user row");
        assert!(
            password_hash.starts_with("$argon2id$"),
            "PHC hash: {password_hash}"
        );
        assert!(!password_hash.contains("dora-password"));
        assert_eq!(email, "dora@example.com");
        let stored_token_hash: String = connection
            .query_row("SELECT token_hash FROM sessions LIMIT 1", [], |row| {
                row.get(0)
            })
            .expect("session row");
        assert_eq!(stored_token_hash.len(), 64);
        assert_ne!(
            stored_token_hash, token,
            "raw bearer token must not be stored"
        );
        let device_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM devices WHERE device_id = 'dora-mac'",
                [],
                |row| row.get(0),
            )
            .expect("device row");
        assert_eq!(device_count, 1);
    }

    // --- second process lifetime against the same file.
    let server = RunningServer::start_with(config, options)
        .await
        .expect("restart server");
    let addr = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    // The bearer session issued before the restart is still valid.
    let me = get_bearer(addr, "/api/auth/me", &token).await;
    assert_eq!(me.status, 200, "session after restart: {}", me.body);
    assert_eq!(me.json()["user"]["username"], json!("dora"));
    assert_eq!(me.json()["user"]["id"].as_i64(), Some(user_id));

    // Password login works against the persisted Argon2 hash.
    let login = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "dora@example.com", "password": "dora-password"}).to_string(),
    )
    .await;
    assert_eq!(login.status, 200, "login after restart: {}", login.body);
    assert_eq!(login.json()["user"]["id"].as_i64(), Some(user_id));

    // Device row survived with all fields.
    let devices = get_bearer(addr, "/api/devices", &token).await;
    assert_eq!(devices.status, 200);
    let devices = devices.json();
    let listed = devices["devices"].as_array().expect("devices array");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["device_id"], json!("dora-mac"));
    assert_eq!(listed[0]["name"], json!("Dora Mac"));
    assert_eq!(listed[0]["platform"], json!("macos"));
    assert_eq!(listed[0]["app_version"], json!("0.2.0"));

    // Admin counts reflect persisted rows: register session + login session.
    let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
        .await
        .json();
    assert_eq!(stats["users"], json!(1));
    assert_eq!(stats["devices"], json!(1));
    assert_eq!(stats["active_sessions"], json!(2));

    // Unique constraints still hold after the restart.
    for (email, username, expected) in [
        ("DORA@example.com", "dora2", "email_taken"),
        ("dora2@example.com", "DORA", "username_taken"),
    ] {
        let reply = register(addr, email, username, "another valid password").await;
        assert_eq!(reply.status, 409, "{email}/{username}: {}", reply.body);
        assert_eq!(reply.json()["error"], json!(expected));
    }

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// TURN credentials: crossdesk-aligned `ice_servers` / `turn` view
// ---------------------------------------------------------------------------

/// `POST /api/turn-credentials` keeps the legacy flat fields and adds the
/// crossdesk-shaped `ice_servers` / `turn` / `warnings` view:
/// `turns:` is rejected from `ice_servers` (but still passes through `urls`),
/// and the TURN group carries the same username/credential as the top level.
#[tokio::test]
async fn turn_credentials_expose_crossdesk_aligned_ice_servers() {
    let server = RunningServer::start_with(base_config(Role::Signal), test_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let reply = post_json(addr, "/api/turn-credentials", None, "{}").await;
    assert_eq!(reply.status, 200, "turn: {}", reply.body);
    let body = reply.json();

    // Legacy passthrough is unchanged (`turns:` included).
    assert_eq!(
        body["urls"],
        json!([
            "turn:127.0.0.1:9585?transport=udp",
            "turns:turn.example.com:5349?transport=tcp"
        ])
    );

    // `ice_servers` holds only validated endpoints, shaped like RTCIceServer.
    let ice = body["ice_servers"]
        .as_array()
        .expect("ice_servers must be an array");
    assert_eq!(ice.len(), 1, "ice_servers: {}", body["ice_servers"]);
    assert_eq!(ice[0]["urls"], json!(["turn:127.0.0.1:9585?transport=udp"]));
    assert_eq!(ice[0]["username"], body["username"]);
    assert_eq!(ice[0]["credential"], body["password"]);
    assert_eq!(ice[0]["expires_at"], body["expires_at"]);

    // The flat `turn` object mirrors crossdesk's `message["turn"]`.
    assert_eq!(body["turn"]["host"], json!("127.0.0.1"));
    assert_eq!(body["turn"]["port"], json!(9585));
    assert_eq!(body["turn"]["username"], body["username"]);
    assert_eq!(body["turn"]["password"], body["password"]);
    assert_eq!(body["turn"]["expires_at"], body["expires_at"]);

    // `turns:` is reported instead of silently disappearing.
    let warnings = body["warnings"]
        .as_array()
        .expect("the rejected `turns:` URL must be reported");
    assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
    assert!(
        warnings[0].as_str().unwrap().contains("turns:"),
        "warnings: {warnings:?}"
    );

    // --- multiple ICE servers: one STUN group + one credentialed TURN group.
    let options = ServerOptions {
        turn_urls: vec![
            "stun:stun.example.com:3478".to_string(),
            "turn:relay-a.example.com:3478?transport=udp".to_string(),
            "turn:relay-b.example.com:3478?transport=tcp".to_string(),
            "turn:RELAY-A.example.com:3478?transport=udp".to_string(), // duplicate
        ],
        ..test_options()
    };
    let server = RunningServer::start_with(base_config(Role::Signal), options)
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    let body = post_json(addr, "/api/turn-credentials", None, "{}")
        .await
        .json();
    let ice = body["ice_servers"].as_array().expect("ice_servers");
    assert_eq!(ice.len(), 2, "ice_servers: {}", body["ice_servers"]);
    assert_eq!(ice[0]["urls"], json!(["stun:stun.example.com:3478"]));
    assert!(ice[0].get("username").is_none());
    assert_eq!(
        ice[1]["urls"],
        json!([
            "turn:relay-a.example.com:3478?transport=udp",
            "turn:relay-b.example.com:3478?transport=tcp"
        ])
    );
    assert_eq!(ice[1]["username"], body["username"]);
    assert!(body.get("warnings").is_none(), "no warnings: {}", body);

    server.shutdown().await;
}
