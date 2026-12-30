// SPDX-License-Identifier: AGPL-3.0-or-later
//! v2 服务端接口的集成测试：账号与会话、
//! 设备、管理 API + 控制台、TURN REST 凭据与 SQLite 持久化。
//!
//! 每个测试都在 `127.0.0.1:0` 上绑定自己的监听，并使用
//! 内存数据库或新建的 `tempfile::TempDir`，使测试可以并行运行
//! 而不共享状态或触碰工作目录。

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
// 测试夹具与小型 HTTP / WebSocket 客户端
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

/// 不需要管理 token 或 TURN 密钥的测试所用的 v2 配置。
fn memory_options() -> ServerOptions {
    ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    }
}

/// 带管理 token、TURN 密钥以及 API 测试所用全部 v2 开关的
/// v2 配置。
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

    /// 响应头的值；`name` 大小写不敏感匹配。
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
// 账号与会话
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

    // 使用 Bearer token 请求 GET /api/auth/me。
    let me = get_bearer(addr, "/api/auth/me", token).await;
    assert_eq!(me.status, 200, "me: {}", me.body);
    let me = me.json();
    assert_eq!(me["ok"], json!(true));
    assert_eq!(me["user"]["email"], json!("alice@example.com"));
    assert_eq!(me["user"]["username"], json!("Alice"));
    assert!(me["user"].get("password_hash").is_none());

    // 缺失 / 格式错误 / 未知凭据 → 401 JSON。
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

    // 登录接受邮箱或用户名，大小写不敏感，并接受
    // `email` / `username` 别名以及规范的 `email_or_username`。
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

    // 错误密码与未知账号得到相同的 401。
    for body in [
        json!({"email_or_username": "alice@example.com", "password": "wrong password"}),
        json!({"email_or_username": "nobody@example.com", "password": password}),
    ] {
        let reply = post_json(addr, "/api/auth/login", None, &body.to_string()).await;
        assert_eq!(reply.status, 401, "body {body}");
        assert_eq!(reply.json()["error"], json!("invalid_credentials"));
        assert_eq!(reply.json()["ok"], json!(false));
    }

    // 格式错误 / 不完整的登录请求体 → 400 JSON。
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

    // 重复的邮箱 / 用户名 → 409，包括大小写变体。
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

    // 无效的注册输入 → 400，并带特定错误码。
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

    // 被拒绝的尝试都没有创建额外账号。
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

    // 登出只撤销当前呈现的会话。
    let logout = post_empty(addr, "/api/auth/logout", Some(&first)).await;
    assert_eq!(logout.status, 200, "logout: {}", logout.body);
    assert_eq!(logout.json()["ok"], json!(true));
    assert_eq!(get_bearer(addr, "/api/auth/me", &first).await.status, 401);
    assert_eq!(get_bearer(addr, "/api/auth/me", &second).await.status, 200);
    // 用已撤销的 token 再次登出同样未授权。
    assert_eq!(
        post_empty(addr, "/api/auth/logout", Some(&first))
            .await
            .status,
        401
    );
    // 不带 token 的登出未授权。
    assert_eq!(post_empty(addr, "/api/auth/logout", None).await.status, 401);

    // 登出后密码登录仍然可用（登出只撤销会话）。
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
    // TTL 从密码哈希完成后才开始计算，因此新会话
    // 在完整有效期内都有效。
    assert!(
        expires_at > unix_secs(),
        "session was created already expired: expires_at={expires_at}, now={}",
        unix_secs()
    );
    assert_eq!(get_bearer(addr, "/api/auth/me", &token).await.status, 200);

    // 等到过期秒数确定已经过去。
    let wait = expires_at.saturating_sub(unix_secs()) + 1;
    tokio::time::sleep(Duration::from_secs(wait)).await;
    let expired = get_bearer(addr, "/api/auth/me", &token).await;
    assert_eq!(expired.status, 401, "expired session: {}", expired.body);
    assert_eq!(expired.json()["error"], json!("unauthorized"));

    // 过期使会话失效，而非账号：重新登录仍可用。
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
// 设备
// ---------------------------------------------------------------------------

#[tokio::test]
async fn devices_are_owned_upserted_and_validated() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let alice = token_of(&register(addr, "alice@example.com", "alice", "alice-password").await);
    let bob = token_of(&register(addr, "bob@example.com", "bob", "bob-password").await);

    // 需要认证。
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

    // 注册设备（200 信封中带 201 风格的 `created: true` 标志）。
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

    // 仅带 `name` 的 upsert：其它字段保持不变，`created` 为 false。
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

    // Alice 的第二个设备，缺省的可选字段使用默认值；
    // `id` 可作为 `device_id` 的别名接受。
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

    // 只列出 Alice 的设备。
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

    // 按 id 获取单个设备。
    let one = get_bearer(addr, "/api/devices/dev-a", &alice).await;
    assert_eq!(one.status, 200, "get one: {}", one.body);
    assert_eq!(one.json()["device"]["name"], json!("Alice Mac (renamed)"));
    assert_eq!(one.json()["device"]["device_id"], json!("dev-a"));

    // Bob 看不到 Alice 的任何设备，也不能按 id 获取它们。
    let bob_list = get_bearer(addr, "/api/devices", &bob).await;
    assert_eq!(bob_list.status, 200);
    assert_eq!(bob_list.json()["devices"].as_array().unwrap().len(), 0);
    let stolen = get_bearer(addr, "/api/devices/dev-a", &bob).await;
    assert_eq!(stolen.status, 404, "foreign device: {}", stolen.body);
    assert_eq!(stolen.json()["error"], json!("device_not_found"));

    // 设备 id 按用户隔离：Bob 可以注册自己的 `dev-a`。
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
    // Bob 的 upsert 不会改动 Alice 的行。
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

    // 未知设备 → 404。
    let missing = get_bearer(addr, "/api/devices/ghost", &alice).await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"], json!("device_not_found"));

    // 无效输入 → 400 JSON，带特定错误码。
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

/// 桌面客户端依赖的精确契约：
/// 「账号登录 → 我的设备 → 发起 ID 连接 → 退出登录」，作为一个流程来验证：
/// 注册 + 登录（邮箱或用户名）→ upsert/列出该账号的设备
/// → 第二个账号看不到这些设备 → 登出只撤销当前呈现的
/// token。
#[tokio::test]
async fn account_login_devices_and_logout_end_to_end() {
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // 1. 注册：201 + bearer token + 公开用户字段（绝不包含哈希）。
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

    // 2. 登录接受邮箱或用户名，每次登录得到各自的 token。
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

    // 3. 在 Alice 账号下注册电脑本身和第二个设备。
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

    // 4. 用注册时签发的 token 列设备：两个设备都有，按
    //    last_seen_at DESC 排序，每项都带齐「我的设备」所需的数据。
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

    // 5. 用客户端建立 ID 连接时使用的 id 获取单个设备。
    let one = get_bearer(addr, "/api/devices/alice-mac", &username_token).await;
    assert_eq!(one.status, 200, "get device: {}", one.body);
    assert_eq!(one.json()["device"]["device_id"], json!("alice-mac"));
    assert_eq!(one.json()["device"]["name"], json!("Alice MacBook"));

    // 6. 第二个账号看不到 Alice 的任何设备，任何外部 id 都得到
    //    无法区分的 404（不泄露是否存在）。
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

    // 7. 在线状态：`online` 反映同一 `device_id` 的实时 WS `register`，
    //    这样列表能显示该账号下哪些设备可用于 ID 连接
    //    而可达。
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

    // 8. 登出立即且只撤销当前呈现的 token；同一账号的其它
    //    会话以及 Bob 的会话仍然有效。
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
    // 登出不改变账号：密码登录仍然可用。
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
// 管理 API + 控制台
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

    // --- 管理认证：缺失、错误 bearer、错误 scheme、错误 X-Admin-Token。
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
    // `X-Admin-Token` 可作为 Bearer 的替代方式。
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
    // 正确的 Bearer 搭配错误的 X-Admin-Token 仍被接受。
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
    // 正确的 Bearer 搭配错误的 X-Admin-Token 仍被接受。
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

    // --- 任何 WebSocket 连接之前的 stats。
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

    // --- 用户列表：不含密码哈希，包含设备数与会话数。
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

    // --- 在线状态出现前的设备列表：全部离线，附带所有者身份。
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

    // --- 用已存储的 device id 发起 WebSocket `register` 会计为在线。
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
    // 面向用户的设备 API 也反映在线状态。
    let alice_devices = get_bearer(signal, "/api/devices", &alice).await.json();
    let alice_dev_a = alice_devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == json!("dev-a"))
        .unwrap();
    assert_eq!(alice_dev_a["online"], json!(true));

    // --- 管理 API 只存在于 9588 监听，9585 上没有。
    assert_eq!(get(signal, "/api/admin/stats").await.status, 404);
    assert_eq!(get(signal, "/api/admin/users").await.status, 404);

    // --- 关闭 WebSocket 后设备恢复离线。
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
    // 未配置 SGLINK_ADMIN_TOKEN：控制台页面 + /health 仍可用，但
    // 每个管理 API 都返回 503 admin_disabled。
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
        // 控制台外壳拆分为同源静态资源，因此可以应用
        // 收紧的 CSP（不含 'unsafe-inline'），页面保持
        // 公开且无缓存，也不内嵌任何 API 数据或 token。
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

    // 静态资源是公开的、同源的，并承载控制台逻辑。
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
    // 浏览器包从不携带 bearer token（也没有 token 输入框）：
    // 控制台用密码 Cookie 登录，并从 /api/admin/session 读取
    // 其 CSRF token。环境变量名可能出现在提示帮助中，但
    // 页面中绝不构造 Authorization 头。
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
        // 即使提供了 token，被禁用的 API 也不会响应。
        let with_token = get_admin(admin, path, ADMIN_TOKEN).await;
        assert_eq!(with_token.status, 503);
    }
    // 未配置任何凭据时，登录同样被禁用。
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

    // /health 仍公开并保留其 v1 服务名；9589 Web 客户端
    // 以及 9585 上的信令监听不受影响。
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
// TURN REST 凭据
// ---------------------------------------------------------------------------

#[tokio::test]
async fn turn_credentials_match_coturn_rest_hmac_and_ttl() {
    let server = RunningServer::start_with(base_config(Role::Signal), test_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // --- 默认值：随机 name、已配置的 TTL/URL、HMAC-SHA1 密码。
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
    // 独立计算的 coturn REST 签名（base64(HMAC-SHA1(secret, username))）。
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

    // --- `device_id` 用作凭据名称；显式 `ttl_secs` 会被采用。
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

    // `name` 优先于 `device_id`。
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

    // --- TTL/过期：1 秒凭据在其过期秒之后即过期。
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

    // --- 输入校验。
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
    // 只有 POST 有路由。
    assert_eq!(get(addr, "/api/turn-credentials").await.status, 405);

    // --- 纯辅助函数：已知 secret/name/expiry 向量以及过期边界。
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
    // --- 没有 SGLINK_TURN_SECRET → 503 turn_disabled。
    let server = RunningServer::start_with(base_config(Role::Signal), memory_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    let reply = request(addr, "POST", "/api/turn-credentials", &[], None).await;
    assert_eq!(reply.status, 503, "disabled turn: {}", reply.body);
    assert_eq!(reply.json()["error"], json!("turn_disabled"));
    assert_eq!(reply.json()["ok"], json!(false));
    server.shutdown().await;

    // --- 已配置：每个对端 IP 每分钟 30 次请求，之后 429。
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
    // 限速在请求体校验之前检查，所以即使格式错误的
    // 请求，在额度耗尽时也会被 429 拒绝。
    let still_limited = post_json(addr, "/api/turn-credentials", None, "{").await;
    assert_eq!(still_limited.status, 429);

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 跨重启的 SQLite 持久化
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sqlite_state_survives_a_server_restart() {
    let dir: TempDir = tempfile::tempdir().expect("tempdir");
    // 嵌套路径也顺带验证父目录创建。
    let db_path = dir.path().join("nested").join("sglink.db");
    let options = ServerOptions {
        db_path: db_path.clone(),
        admin_token: Some(ADMIN_TOKEN.to_string()),
        turn_secret: Some(TURN_SECRET.to_string()),
        ..ServerOptions::default()
    };
    let config = base_config(Role::All);

    // --- 第一个进程生命周期。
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

    // --- 磁盘证据：文件存在；不含明文密码/token，
    // 哈希存在，且数据位于 users/sessions/devices 表中。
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

    // --- 针对同一文件的第二个进程生命周期。
    let server = RunningServer::start_with(config, options)
        .await
        .expect("restart server");
    let addr = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");

    // 重启前签发的 bearer 会话仍然有效。
    let me = get_bearer(addr, "/api/auth/me", &token).await;
    assert_eq!(me.status, 200, "session after restart: {}", me.body);
    assert_eq!(me.json()["user"]["username"], json!("dora"));
    assert_eq!(me.json()["user"]["id"].as_i64(), Some(user_id));

    // 密码登录可对照持久化的 Argon2 哈希工作。
    let login = post_json(
        addr,
        "/api/auth/login",
        None,
        &json!({"email_or_username": "dora@example.com", "password": "dora-password"}).to_string(),
    )
    .await;
    assert_eq!(login.status, 200, "login after restart: {}", login.body);
    assert_eq!(login.json()["user"]["id"].as_i64(), Some(user_id));

    // 设备行完整保留所有字段。
    let devices = get_bearer(addr, "/api/devices", &token).await;
    assert_eq!(devices.status, 200);
    let devices = devices.json();
    let listed = devices["devices"].as_array().expect("devices array");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["device_id"], json!("dora-mac"));
    assert_eq!(listed[0]["name"], json!("Dora Mac"));
    assert_eq!(listed[0]["platform"], json!("macos"));
    assert_eq!(listed[0]["app_version"], json!("0.2.0"));

    // 管理计数反映持久化行：注册会话 + 登录会话。
    let stats = get_admin(admin, "/api/admin/stats", ADMIN_TOKEN)
        .await
        .json();
    assert_eq!(stats["users"], json!(1));
    assert_eq!(stats["devices"], json!(1));
    assert_eq!(stats["active_sessions"], json!(2));

    // 重启后唯一约束仍然有效。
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
// TURN 凭据：与 crossdesk 对齐的 `ice_servers` / `turn` 视图
// ---------------------------------------------------------------------------

/// `POST /api/turn-credentials` 保留旧的扁平字段，并增加
/// crossdesk 形态的 `ice_servers` / `turn` / `warnings` 视图：
/// `turns:` 会从 `ice_servers` 中被拒绝（但仍通过 `urls` 透传），
/// TURN 组携带与顶层相同的 username/credential。
#[tokio::test]
async fn turn_credentials_expose_crossdesk_aligned_ice_servers() {
    let server = RunningServer::start_with(base_config(Role::Signal), test_options())
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let reply = post_json(addr, "/api/turn-credentials", None, "{}").await;
    assert_eq!(reply.status, 200, "turn: {}", reply.body);
    let body = reply.json();

    // 旧的透传保持不变（包含 `turns:`）。
    assert_eq!(
        body["urls"],
        json!([
            "turn:127.0.0.1:9585?transport=udp",
            "turns:turn.example.com:5349?transport=tcp"
        ])
    );

    // `ice_servers` 只包含已校验的端点，形如 RTCIceServer。
    let ice = body["ice_servers"]
        .as_array()
        .expect("ice_servers must be an array");
    assert_eq!(ice.len(), 1, "ice_servers: {}", body["ice_servers"]);
    assert_eq!(ice[0]["urls"], json!(["turn:127.0.0.1:9585?transport=udp"]));
    assert_eq!(ice[0]["username"], body["username"]);
    assert_eq!(ice[0]["credential"], body["password"]);
    assert_eq!(ice[0]["expires_at"], body["expires_at"]);

    // 扁平的 `turn` 对象对应 crossdesk 的 `message["turn"]`。
    assert_eq!(body["turn"]["host"], json!("127.0.0.1"));
    assert_eq!(body["turn"]["port"], json!(9585));
    assert_eq!(body["turn"]["username"], body["username"]);
    assert_eq!(body["turn"]["password"], body["password"]);
    assert_eq!(body["turn"]["expires_at"], body["expires_at"]);

    // `turns:` 会被报告，而不是悄悄消失。
    let warnings = body["warnings"]
        .as_array()
        .expect("the rejected `turns:` URL must be reported");
    assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
    assert!(
        warnings[0].as_str().unwrap().contains("turns:"),
        "warnings: {warnings:?}"
    );

    // --- 多个 ICE 服务器：一个 STUN 组 + 一个带凭据的 TURN 组。
    let options = ServerOptions {
        turn_urls: vec![
            "stun:stun.example.com:3478".to_string(),
            "turn:relay-a.example.com:3478?transport=udp".to_string(),
            "turn:relay-b.example.com:3478?transport=tcp".to_string(),
            "turn:RELAY-A.example.com:3478?transport=udp".to_string(), // 重复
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
