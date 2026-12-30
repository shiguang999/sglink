// SPDX-License-Identifier: AGPL-3.0-or-later
//! 端到端集成测试：绑定在 `127.0.0.1:0` 的真实 TCP 监听、
//! 原始 HTTP/1.1 请求，以及 tokio-tungstenite WebSocket 客户端。

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sglink_server::{Role, RunningServer, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const TEST_TTL: Duration = Duration::from_secs(10);
const TEST_PAIR_TIMEOUT: Duration = Duration::from_secs(5);
const RECV_TIMEOUT: Duration = Duration::from_secs(5);

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn test_config(role: Role) -> ServerConfig {
    ServerConfig {
        role,
        bind_signal: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_admin: "127.0.0.1:0".parse().expect("valid test bind address"),
        bind_web: "127.0.0.1:0".parse().expect("valid test bind address"),
        relay_token_ttl: TEST_TTL,
        relay_pair_timeout: TEST_PAIR_TIMEOUT,
    }
}

// ---------------------------------------------------------------------------
// 小型 HTTP/1.1 客户端（Connection: close）—— 不引入额外 HTTP 客户端依赖。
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

    /// 响应头的值；`name` 大小写不敏感匹配。
    fn header(&self, name: &str) -> Option<&str> {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        self.headers
            .iter()
            .find_map(|line| line.strip_prefix(&prefix).map(str::trim))
    }
}

async fn http_request(addr: SocketAddr, method: &str, path: &str, body: Option<&str>) -> HttpReply {
    let request = match body {
        Some(body) => format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        None => format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    };
    let exchange = async {
        let mut stream = TcpStream::connect(addr).await.expect("connect to server");
        stream
            .write_all(request.as_bytes())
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
    let raw = tokio::time::timeout(RECV_TIMEOUT, exchange)
        .await
        .expect("HTTP request timed out");
    parse_http_response(&raw)
}

async fn http_get(addr: SocketAddr, path: &str) -> HttpReply {
    http_request(addr, "GET", path, None).await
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
    let headers = lines.map(str::to_ascii_lowercase).collect();
    HttpReply {
        status,
        headers,
        body: body.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 基于 tokio-tungstenite 的小型 WebSocket 辅助函数。
// ---------------------------------------------------------------------------

async fn connect_ws(addr: SocketAddr, path: &str) -> WsClient {
    let url = format!("ws://{addr}{path}");
    let (stream, response) = connect_async(url.as_str())
        .await
        .unwrap_or_else(|error| panic!("WebSocket connect to {url} failed: {error}"));
    assert_eq!(
        response.status().as_u16(),
        101,
        "expected 101 Switching Protocols from {url}"
    );
    stream
}

async fn send_json(ws: &mut WsClient, payload: Value) {
    ws.send(WsMessage::text(payload.to_string()))
        .await
        .expect("send JSON text frame");
}

async fn recv_json(ws: &mut WsClient) -> Value {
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

async fn recv_binary(ws: &mut WsClient) -> Vec<u8> {
    let frame = tokio::time::timeout(RECV_TIMEOUT, ws.next())
        .await
        .expect("timed out waiting for a binary frame")
        .expect("WebSocket closed while waiting for a binary frame")
        .expect("WebSocket error while waiting for a binary frame");
    match frame {
        WsMessage::Binary(bytes) => bytes.to_vec(),
        other => panic!("expected a binary frame, got {other:?}"),
    }
}

/// 轮询 `lookup` 直到服务端报告设备离线（对端的 close 帧之后
/// 清理是异步发生的）。
async fn wait_until_offline(ws: &mut WsClient, device_id: &str) {
    let deadline = tokio::time::Instant::now() + RECV_TIMEOUT;
    loop {
        send_json(ws, json!({"type": "lookup", "device_id": device_id})).await;
        let reply = recv_json(ws).await;
        if reply["type"] == json!("error") && reply["code"] == json!("device_not_found") {
            return;
        }
        assert_eq!(
            reply["type"],
            json!("lookup_result"),
            "unexpected lookup reply: {reply}"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "device `{device_id}` stayed online after its connection closed"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn free_ports(count: usize) -> Vec<u16> {
    let mut listeners = Vec::new();
    let mut ports = Vec::new();
    for _ in 0..count {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral test port");
        ports.push(listener.local_addr().expect("ephemeral address").port());
        listeners.push(listener);
    }
    // 持有所有监听直到选完所有端口，保证它们互不相同；
    // 这里 `listeners` 释放时端口会被归还。
    ports
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[tokio::test]
async fn all_role_serves_health_and_pages() {
    let server = RunningServer::start(test_config(Role::All))
        .await
        .expect("start server");
    assert_eq!(server.role(), Role::All);
    let signal = server.signal_addr().expect("signal listener");
    let admin = server.admin_addr().expect("admin listener");
    let web = server.web_addr().expect("web listener");
    assert_ne!(signal.port(), 0);
    assert_ne!(admin.port(), 0);
    assert_ne!(web.port(), 0);

    // 9585：GET /health → 200 JSON { ok, service, version, time, ... }。
    let reply = http_get(signal, "/health").await;
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "signal /health content-type: {:?}",
        reply.header("content-type")
    );
    let body = reply.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["service"], json!("sglink-server"));
    assert_eq!(body["version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(body["time"].as_u64().expect("unix seconds") > 1_600_000_000);
    assert_eq!(body["role"], json!("all"));
    assert_eq!(body["online_devices"], json!(0));

    // 9585：GET / 公布路由表。
    let root = http_get(signal, "/").await;
    assert_eq!(root.status, 200);
    assert_eq!(root.json()["signal"], json!("/ws"));
    assert_eq!(root.json()["health"], json!("/health"));

    // 9588：/ 与 /admin 提供管理控制台 HTML，/health 返回 JSON。
    for path in ["/", "/admin"] {
        let reply = http_get(admin, path).await;
        assert_eq!(reply.status, 200, "GET admin {path}");
        assert!(
            reply
                .header("content-type")
                .is_some_and(|value| value.contains("text/html")),
            "admin {path} content-type: {:?}",
            reply.header("content-type")
        );
        // 占位页面已被 v2 控制台取代：一个 HTML 外壳，其
        // 同源静态资源驱动管理 API（资源调用在下面和
        // v2.rs 中都有断言）。
        assert!(
            reply.body.contains("SgLink 管理台"),
            "admin console title missing at {path}"
        );
        assert!(
            reply.body.contains(r#"src="/admin/assets/admin.js""#)
                && reply.body.contains(r#"href="/admin/assets/admin.css""#),
            "admin console does not reference its static assets at {path}"
        );
    }
    let admin_js = http_get(admin, "/admin/assets/admin.js").await;
    assert_eq!(admin_js.status, 200);
    assert!(
        admin_js.body.contains("/api/admin/session")
            && admin_js.body.contains("/api/admin/overview"),
        "admin console script does not reference the admin API"
    );
    let health = http_get(admin, "/health").await;
    assert_eq!(health.status, 200);
    let body = health.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["service"], json!("sglink-admin"));
    assert_eq!(body["role"], json!("all"));
    assert!(body["time"].as_u64().is_some());

    // 9589：/ 与 /app 提供真正的 SgLink Web 客户端 HTML，/health 返回 JSON。
    for path in ["/", "/app"] {
        let reply = http_get(web, path).await;
        assert_eq!(reply.status, 200, "GET web {path}");
        assert!(
            reply
                .header("content-type")
                .is_some_and(|value| value.contains("text/html")),
            "web {path} content-type: {:?}",
            reply.header("content-type")
        );
        assert!(
            reply.body.contains("<title>SgLink · Web 客户端</title>"),
            "web client title missing at {path}"
        );
        assert!(
            reply.body.contains("href=\"/app.css\"") && reply.body.contains("src=\"/app.js\""),
            "web client assets not referenced at {path}"
        );
    }
    let health = http_get(web, "/health").await;
    assert_eq!(health.status, 200);
    let body = health.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["service"], json!("sglink-web"));
    assert_eq!(body["role"], json!("all"));

    // 未知路径返回 404。
    assert_eq!(http_get(web, "/does-not-exist").await.status, 404);
    assert_eq!(http_get(admin, "/does-not-exist").await.status, 404);
    assert_eq!(http_get(signal, "/does-not-exist").await.status, 404);

    server.shutdown().await;
}

#[tokio::test]
async fn roles_only_bind_their_own_listener() {
    for (role, name, signal_on, admin_on, web_on) in [
        (Role::Signal, "signal", true, false, false),
        (Role::Admin, "admin", false, true, false),
        (Role::Web, "web", false, false, true),
    ] {
        let server = RunningServer::start(test_config(role))
            .await
            .unwrap_or_else(|error| panic!("start {role:?} server: {error}"));
        assert_eq!(server.role(), role);
        assert_eq!(
            server.signal_addr().is_some(),
            signal_on,
            "signal listener for {role:?}"
        );
        assert_eq!(
            server.admin_addr().is_some(),
            admin_on,
            "admin listener for {role:?}"
        );
        assert_eq!(
            server.web_addr().is_some(),
            web_on,
            "web listener for {role:?}"
        );

        for (on, addr, service) in [
            (signal_on, server.signal_addr(), "sglink-server"),
            (admin_on, server.admin_addr(), "sglink-admin"),
            (web_on, server.web_addr(), "sglink-web"),
        ] {
            if !on {
                continue;
            }
            let addr = addr.expect("enabled listener address");
            let reply = http_get(addr, "/health").await;
            assert_eq!(reply.status, 200, "{service} /health for {role:?}");
            let body = reply.json();
            assert_eq!(body["ok"], json!(true));
            assert_eq!(body["service"], json!(service));
            assert_eq!(body["role"], json!(name));
        }
        server.shutdown().await;
    }
}

#[tokio::test]
async fn configured_ports_are_honoured() {
    let ports = free_ports(3).await;
    let (signal_port, admin_port, web_port) = (ports[0], ports[1], ports[2]);
    assert_ne!(signal_port, admin_port);
    assert_ne!(signal_port, web_port);
    assert_ne!(admin_port, web_port);

    let mut config = test_config(Role::All);
    config.bind_signal = format!("127.0.0.1:{signal_port}").parse().unwrap();
    config.bind_admin = format!("127.0.0.1:{admin_port}").parse().unwrap();
    config.bind_web = format!("127.0.0.1:{web_port}").parse().unwrap();

    // `free_ports` 只是「选完就释放」，同进程内并行运行的其它测试可能在释放与绑定
    // 之间抢到同一端口（CI 上出现过 admin AddrInUse）。这里用「拿新端口重试」兜住。
    let mut attempt = 0;
    let server = loop {
        attempt += 1;
        match RunningServer::start(config.clone()).await {
            Ok(server) => break server,
            Err(error) if attempt < 5 => {
                eprintln!(
                    "start server attempt {attempt} failed ({error}); retrying with new ports"
                );
                let ports = free_ports(3).await;
                config.bind_signal = format!("127.0.0.1:{}", ports[0]).parse().unwrap();
                config.bind_admin = format!("127.0.0.1:{}", ports[1]).parse().unwrap();
                config.bind_web = format!("127.0.0.1:{}", ports[2]).parse().unwrap();
            }
            Err(error) => panic!("start server after {attempt} attempts: {error}"),
        }
    };
    let (signal_port, admin_port, web_port) = (
        server.signal_addr().unwrap().port(),
        server.admin_addr().unwrap().port(),
        server.web_addr().unwrap().port(),
    );
    assert_eq!(server.signal_addr().unwrap().port(), signal_port);
    assert_eq!(server.admin_addr().unwrap().port(), admin_port);
    assert_eq!(server.web_addr().unwrap().port(), web_port);

    assert_eq!(
        http_get(server.signal_addr().unwrap(), "/health")
            .await
            .status,
        200
    );
    assert_eq!(
        http_get(server.admin_addr().unwrap(), "/health")
            .await
            .status,
        200
    );
    assert_eq!(
        http_get(server.web_addr().unwrap(), "/health").await.status,
        200
    );
    server.shutdown().await;
}

#[tokio::test]
async fn signal_register_lookup_forward_and_cleanup() {
    let server = RunningServer::start(test_config(Role::Signal))
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let mut alice = connect_ws(addr, "/ws").await;
    let mut bob = connect_ws(addr, "/ws").await;

    // register → ack
    send_json(
        &mut alice,
        json!({"type": "register", "device_id": "alice"}),
    )
    .await;
    assert_eq!(
        recv_json(&mut alice).await,
        json!({"type": "ack", "op": "register", "device_id": "alice", "connections": 1})
    );
    send_json(&mut bob, json!({"type": "register", "device_id": "bob"})).await;
    assert_eq!(recv_json(&mut bob).await["op"], json!("register"));

    // 查询在线设备
    send_json(&mut alice, json!({"type": "lookup", "device_id": "bob"})).await;
    assert_eq!(
        recv_json(&mut alice).await,
        json!({"type": "lookup_result", "device_id": "bob", "online": true, "connections": 1})
    );

    // 查询未知设备 → 错误消息
    send_json(&mut alice, json!({"type": "lookup", "device_id": "ghost"})).await;
    let error = recv_json(&mut alice).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("device_not_found"));
    assert_eq!(error["op"], json!("lookup"));
    assert_eq!(error["device_id"], json!("ghost"));

    // signal {to, data}：转发给 bob，`from` 设为 alice 的 device id
    let offer = json!({"kind": "offer", "sdp": "v=0\r\n", "nested": {"seq": 7}});
    send_json(
        &mut alice,
        json!({"type": "signal", "to": "bob", "data": offer}),
    )
    .await;
    assert_eq!(
        recv_json(&mut alice).await,
        json!({"type": "ack", "op": "signal", "to": "bob", "delivered": 1})
    );
    assert_eq!(
        recv_json(&mut bob).await,
        json!({"type": "signal", "from": "alice", "to": "bob", "data": offer})
    );

    // 给离线设备发 signal → 发送方收到错误消息
    send_json(
        &mut alice,
        json!({"type": "signal", "to": "ghost", "data": {}}),
    )
    .await;
    let error = recv_json(&mut alice).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("device_offline"));
    assert_eq!(error["op"], json!("signal"));
    assert_eq!(error["to"], json!("ghost"));

    // unregister → ack，然后设备消失
    send_json(&mut alice, json!({"type": "unregister"})).await;
    assert_eq!(
        recv_json(&mut alice).await,
        json!({"type": "ack", "op": "unregister", "device_id": "alice"})
    );
    send_json(&mut bob, json!({"type": "lookup", "device_id": "alice"})).await;
    assert_eq!(recv_json(&mut bob).await["code"], json!("device_not_found"));

    // 断连清理：关闭 bob 的 socket 会把它从目录中移除
    bob.close(None).await.expect("close bob");
    let mut carol = connect_ws(addr, "/ws").await;
    wait_until_offline(&mut carol, "bob").await;

    // 同一个连接在注销后可以再次注册
    send_json(
        &mut alice,
        json!({"type": "register", "device_id": "alice"}),
    )
    .await;
    assert_eq!(recv_json(&mut alice).await["op"], json!("register"));
    send_json(&mut carol, json!({"type": "lookup", "device_id": "alice"})).await;
    assert_eq!(recv_json(&mut carol).await["online"], json!(true));

    alice.close(None).await.expect("close alice");
    carol.close(None).await.expect("close carol");
    server.shutdown().await;
}

#[tokio::test]
async fn signal_fans_out_to_every_connection_of_a_device() {
    let server = RunningServer::start(test_config(Role::Signal))
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    let mut alice_one = connect_ws(addr, "/ws").await;
    let mut alice_two = connect_ws(addr, "/ws").await;
    let mut bob = connect_ws(addr, "/ws").await;

    send_json(
        &mut alice_one,
        json!({"type": "register", "device_id": "alice"}),
    )
    .await;
    assert_eq!(recv_json(&mut alice_one).await["connections"], json!(1));
    send_json(
        &mut alice_two,
        json!({"type": "register", "device_id": "alice"}),
    )
    .await;
    assert_eq!(recv_json(&mut alice_two).await["connections"], json!(2));
    send_json(&mut bob, json!({"type": "register", "device_id": "bob"})).await;
    assert_eq!(recv_json(&mut bob).await["op"], json!("register"));

    send_json(&mut bob, json!({"type": "lookup", "device_id": "alice"})).await;
    assert_eq!(
        recv_json(&mut bob).await,
        json!({"type": "lookup_result", "device_id": "alice", "online": true, "connections": 2})
    );

    // signal 会发往目标的所有连接，发送方的 ack
    // 报告有多少个连接接收了它。
    let payload = json!({"n": 1});
    send_json(
        &mut bob,
        json!({"type": "signal", "to": "alice", "data": payload}),
    )
    .await;
    assert_eq!(recv_json(&mut bob).await["delivered"], json!(2));
    assert_eq!(
        recv_json(&mut alice_one).await,
        json!({"type": "signal", "from": "bob", "to": "alice", "data": {"n": 1}})
    );
    assert_eq!(
        recv_json(&mut alice_two).await,
        json!({"type": "signal", "from": "bob", "to": "alice", "data": {"n": 1}})
    );

    // 注销其中一个连接后，设备仍在线且保留一个连接
    send_json(&mut alice_one, json!({"type": "unregister"})).await;
    assert_eq!(
        recv_json(&mut alice_one).await,
        json!({"type": "ack", "op": "unregister", "device_id": "alice"})
    );
    send_json(&mut bob, json!({"type": "lookup", "device_id": "alice"})).await;
    assert_eq!(
        recv_json(&mut bob).await,
        json!({"type": "lookup_result", "device_id": "alice", "online": true, "connections": 1})
    );

    send_json(
        &mut bob,
        json!({"type": "signal", "to": "alice", "data": {"n": 2}}),
    )
    .await;
    assert_eq!(recv_json(&mut bob).await["delivered"], json!(1));
    assert_eq!(recv_json(&mut alice_two).await["data"], json!({"n": 2}));

    // 最后一个连接注销 → 离线
    send_json(&mut alice_two, json!({"type": "unregister"})).await;
    assert_eq!(recv_json(&mut alice_two).await["op"], json!("unregister"));
    send_json(&mut bob, json!({"type": "lookup", "device_id": "alice"})).await;
    assert_eq!(recv_json(&mut bob).await["code"], json!("device_not_found"));

    alice_one.close(None).await.expect("close alice_one");
    alice_two.close(None).await.expect("close alice_two");
    bob.close(None).await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn signal_rejects_malformed_messages_with_error_frames() {
    let server = RunningServer::start(test_config(Role::Signal))
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");
    let mut ws = connect_ws(addr, "/ws").await;

    // 格式错误的 JSON
    ws.send(WsMessage::text("{not json")).await.unwrap();
    let error = recv_json(&mut ws).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("invalid_json"));

    // 缺失 / 未知的 type
    send_json(&mut ws, json!({"hello": "world"})).await;
    assert_eq!(recv_json(&mut ws).await["code"], json!("invalid_request"));
    send_json(&mut ws, json!({"type": "bogus"})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("unknown_type"));

    // 无效的 register / lookup payload
    send_json(&mut ws, json!({"type": "register", "device_id": ""})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["op"], json!("register"));
    send_json(&mut ws, json!({"type": "register"})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["op"], json!("register"));
    send_json(
        &mut ws,
        json!({"type": "register", "device_id": "has space"}),
    )
    .await;
    assert_eq!(recv_json(&mut ws).await["op"], json!("register"));
    send_json(&mut ws, json!({"type": "lookup"})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["op"], json!("lookup"));

    // 在注册连接之前发信令
    send_json(&mut ws, json!({"type": "signal", "to": "bob", "data": {}})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("not_registered"));
    assert_eq!(error["op"], json!("signal"));
    send_json(&mut ws, json!({"type": "unregister"})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("not_registered"));
    assert_eq!(error["op"], json!("unregister"));

    // 二进制帧不属于信令协议
    ws.send(WsMessage::binary(vec![1, 2, 3])).await.unwrap();
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("unsupported_binary"));

    // 一个连接只能注销它自己注册的设备
    let mut observer = connect_ws(addr, "/ws").await;
    send_json(&mut ws, json!({"type": "register", "device_id": "d1"})).await;
    assert_eq!(recv_json(&mut ws).await["device_id"], json!("d1"));
    send_json(&mut ws, json!({"type": "unregister", "device_id": "d2"})).await;
    let error = recv_json(&mut ws).await;
    assert_eq!(error["code"], json!("not_registered"));
    assert_eq!(error["op"], json!("unregister"));

    // 用另一个 device_id 重新注册会释放之前那个
    send_json(&mut ws, json!({"type": "register", "device_id": "d2"})).await;
    assert_eq!(recv_json(&mut ws).await["device_id"], json!("d2"));
    send_json(&mut observer, json!({"type": "lookup", "device_id": "d1"})).await;
    assert_eq!(
        recv_json(&mut observer).await["code"],
        json!("device_not_found")
    );
    send_json(&mut observer, json!({"type": "lookup", "device_id": "d2"})).await;
    assert_eq!(recv_json(&mut observer).await["online"], json!(true));

    // unregister 时显式带上 device_id，对已注册的 id 生效
    send_json(&mut ws, json!({"type": "unregister", "device_id": "d2"})).await;
    assert_eq!(
        recv_json(&mut ws).await,
        json!({"type": "ack", "op": "unregister", "device_id": "d2"})
    );
    send_json(&mut ws, json!({"type": "unregister"})).await;
    assert_eq!(recv_json(&mut ws).await["code"], json!("not_registered"));

    ws.close(None).await.expect("close ws");
    observer.close(None).await.expect("close observer");
    server.shutdown().await;
}

#[tokio::test]
async fn relay_pairs_two_clients_and_forwards_frames_both_ways() {
    let server = RunningServer::start(test_config(Role::Signal))
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // POST /api/relay-token → 短期 token（+ 元数据）。
    let reply = http_request(addr, "POST", "/api/relay-token", Some("{}")).await;
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json"))
    );
    let issued = reply.json();
    assert_eq!(issued["ok"], json!(true));
    assert_eq!(issued["expires_in_secs"], json!(TEST_TTL.as_secs()));
    assert_eq!(
        issued["pair_timeout_secs"],
        json!(TEST_PAIR_TIMEOUT.as_secs())
    );
    assert_eq!(issued["device_id"], Value::Null);
    let token = issued["token"].as_str().expect("token string").to_string();
    assert_eq!(token.len(), 32);
    assert!(token.chars().all(|character| character.is_ascii_hexdigit()));
    assert_eq!(issued["relay_path"], json!(format!("/relay?token={token}")));

    // 每个签发的 token 都唯一；可选的 device_id 会被校验/回显。
    let other = http_request(
        addr,
        "POST",
        "/api/relay-token",
        Some(r#"{"device_id":"alice"}"#),
    )
    .await
    .json();
    assert_ne!(other["token"], json!(token));
    assert_eq!(other["device_id"], json!("alice"));

    let path = format!("/relay?token={token}");
    let mut first = connect_ws(addr, &path).await;
    let mut second = connect_ws(addr, &path).await;

    // 第一个 → 第二个：每个字节值都原样保留
    let upstream: Vec<u8> = (0..=255).collect();
    first
        .send(WsMessage::binary(upstream.clone()))
        .await
        .expect("send upstream frame");
    assert_eq!(recv_binary(&mut second).await, upstream);

    // 第二个 → 第一个：一帧更大的 128 KiB 数据
    let downstream = vec![0xA5u8; 128 * 1024];
    second
        .send(WsMessage::binary(downstream.clone()))
        .await
        .expect("send downstream frame");
    assert_eq!(recv_binary(&mut first).await, downstream);

    // 配对后文本帧也会原样转发
    first
        .send(WsMessage::text("hello relay"))
        .await
        .expect("send text frame");
    let frame = tokio::time::timeout(RECV_TIMEOUT, second.next())
        .await
        .expect("timed out waiting for the forwarded text frame")
        .expect("second closed unexpectedly")
        .expect("second WebSocket error");
    assert_eq!(frame, WsMessage::text("hello relay"));

    // 一侧关闭 → 另一侧也被关闭
    first.close(None).await.expect("close first relay client");
    let closing = tokio::time::timeout(RECV_TIMEOUT, second.next())
        .await
        .expect("second client should be closed after the first one closed");
    match closing {
        None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => {}
        Some(Ok(other)) => panic!("unexpected frame after the first client closed: {other:?}"),
    }

    // token 是一次性的：之后的连接会收到错误帧，然后关闭
    let mut late = connect_ws(addr, &path).await;
    let error = recv_json(&mut late).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("relay_token_invalid"));
    let _ = late.close(None).await;

    server.shutdown().await;
}

#[tokio::test]
async fn relay_enforces_token_ttl_pair_timeout_and_invalid_tokens() {
    let mut config = test_config(Role::Signal);
    config.relay_token_ttl = Duration::from_millis(400);
    config.relay_pair_timeout = Duration::from_millis(150);
    let server = RunningServer::start(config).await.expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // /relay 上不带 `?token` 的 WS 握手会在升级前被拒绝
    let missing = connect_async(format!("ws://{addr}/relay")).await;
    assert!(
        missing.is_err(),
        "WS /relay without a token must not upgrade"
    );
    // 不带升级头的普通 GET 同样返回 400
    assert_eq!(http_request(addr, "GET", "/relay", None).await.status, 400);

    // 未知 token：先错误文本帧，再关闭
    let mut unknown = connect_ws(addr, "/relay?token=not-a-real-token").await;
    let error = recv_json(&mut unknown).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("relay_token_invalid"));
    let _ = unknown.close(None).await;

    // 过期 token：签发 → 等到超过 TTL → 第一个连接被拒绝
    let issued = http_request(addr, "POST", "/api/relay-token", None)
        .await
        .json();
    let expired_token = issued["token"].as_str().expect("token string").to_string();
    tokio::time::sleep(Duration::from_millis(650)).await;
    let mut expired = connect_ws(addr, &format!("/relay?token={expired_token}")).await;
    let error = recv_json(&mut expired).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("relay_token_expired"));
    let _ = expired.close(None).await;

    // 第一个客户端独自等待：超过 pair_timeout 后它收到错误，
    // token 被丢弃，因此之后第二个连接无效。
    let issued = http_request(addr, "POST", "/api/relay-token", Some(""))
        .await
        .json();
    let lone_token = issued["token"].as_str().expect("token string").to_string();
    let mut loner = connect_ws(addr, &format!("/relay?token={lone_token}")).await;
    let started = tokio::time::Instant::now();
    let error = recv_json(&mut loner).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("relay_pair_timeout"));
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "pair timeout fired too early: {:?}",
        started.elapsed()
    );
    let _ = loner.close(None).await;

    let mut late = connect_ws(addr, &format!("/relay?token={lone_token}")).await;
    let error = recv_json(&mut late).await;
    assert_eq!(error["type"], json!("error"));
    assert_eq!(error["code"], json!("relay_token_invalid"));
    let _ = late.close(None).await;

    server.shutdown().await;
}

#[tokio::test]
async fn relay_token_api_validates_requests() {
    let server = RunningServer::start(test_config(Role::Signal))
        .await
        .expect("start server");
    let addr = server.signal_addr().expect("signal listener");

    // 格式错误的 JSON 请求体 → 400
    let reply = http_request(addr, "POST", "/api/relay-token", Some("{oops")).await;
    assert_eq!(reply.status, 400);
    let body = reply.json();
    assert_eq!(body["ok"], json!(false));
    assert_eq!(body["error"], json!("invalid_json"));

    // 无效 device_id → 400
    let reply = http_request(
        addr,
        "POST",
        "/api/relay-token",
        Some(r#"{"device_id":"bad id"}"#),
    )
    .await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json()["error"], json!("invalid_request"));

    // token 端点不允许 GET
    assert_eq!(
        http_request(addr, "GET", "/api/relay-token", None)
            .await
            .status,
        405
    );

    // 空请求体可以接受，得到 32 位十六进制 token；device_id 会被回显
    let accepted = http_request(addr, "POST", "/api/relay-token", Some("")).await;
    assert_eq!(accepted.status, 200);
    let body = accepted.json();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["device_id"], Value::Null);
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| token.len() == 32 && token.chars().all(|c| c.is_ascii_hexdigit()))
    );

    let accepted = http_request(
        addr,
        "POST",
        "/api/relay-token",
        Some(r#"{"device_id":"device-7"}"#),
    )
    .await;
    assert_eq!(accepted.status, 200);
    assert_eq!(accepted.json()["device_id"], json!("device-7"));

    server.shutdown().await;
}
