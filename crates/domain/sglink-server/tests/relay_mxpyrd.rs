// SPDX-License-Identifier: AGPL-3.0-or-later
//! WP19a：原生 mxpyrd 中继（裸 TCP，956x）与既有 `/ws` 信令 / WS `/relay` 的**同进程**回归。
//!
//! 验收（lead 要求）：
//! 1. 同一 `RunningServer` 进程里，9585/TCP 的 `/ws` 注册仍正常（不回归）；
//! 2. 同进程另起的 mxpyrd 裸 TCP 监听上，`sglink-relay` 的客户端助手完成
//!    register → connect → paired → relay 双向字节透传；
//! 3. 9585 的 WS `/relay` 会话计入 mxpyrd `status.n`（共享 `RelayLoad`）。

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use sglink_relay::mxpyrd::{self, FrameIo};
use sglink_relay::protocol::{Frame, frame_type};
use sglink_server::{RelayTcp, Role, RunningServer, ServerConfig, ServerOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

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

async fn start_with_mxpyrd() -> (RunningServer, std::net::SocketAddr, std::net::SocketAddr) {
    let server = RunningServer::start_with_relay_tcp(
        base_config(Role::All),
        memory_options(),
        Some("127.0.0.1:0".parse().expect("relay-tcp bind address")),
    )
    .await
    .expect("start server with native mxpyrd listener");
    let signal = server.signal_addr().expect("signal listener");
    let relay_tcp = server
        .relay_tcp_addr()
        .expect("native mxpyrd listener address");
    assert_ne!(signal.port(), relay_tcp.port());
    (server, signal, relay_tcp)
}

/// 9585 的 `/ws` 注册（`{"type":"register",…}` → `{"type":"ack","op":"register",…}`）。
async fn ws_register_ack(signal: std::net::SocketAddr, device_id: &str) -> serde_json::Value {
    let (mut socket, _response) = connect_async(format!("ws://{signal}/ws"))
        .await
        .expect("connect to /ws");
    socket
        .send(WsMessage::Text(
            serde_json::json!({ "type": "register", "device_id": device_id })
                .to_string()
                .into(),
        ))
        .await
        .expect("send register");
    let reply = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("register ack within 5s")
        .expect("websocket still open")
        .expect("valid websocket frame");
    let WsMessage::Text(text) = reply else {
        panic!("expected text ack, got {reply:?}");
    };
    serde_json::from_str(&text).expect("ack is JSON")
}

/// 完整走一遍 mxpyrd：register → connect → paired → relay 字节透传。
async fn mxpyrd_roundtrip(relay_tcp: std::net::SocketAddr) -> Vec<u8> {
    let address = relay_tcp.to_string();
    let key = room_key("relay-test-room", "test-token-0123456789abcdef");
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (got_tx, got_rx) = mpsc::channel::<Vec<u8>>();

    let host_address = address.clone();
    let host_key = key.clone();
    let host = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut control = mxpyrd::register_host(&host_address, &host_key, "srv-test-inst", None)
            .map_err(|error| error.to_string())?;
        ready_tx.send(()).map_err(|error| error.to_string())?;
        let incoming = control.recv().map_err(|error| error.to_string())?;
        assert_eq!(incoming.t, frame_type::INCOMING, "host should get incoming");
        let mut session = mxpyrd::accept_session(&host_address, &host_key, incoming.sid())
            .map_err(|error| error.to_string())?;
        let frame = session.recv().map_err(|error| error.to_string())?;
        assert_eq!(frame.t, frame_type::RELAY);
        session
            .send(&Frame::new(frame_type::RELAY_ACK))
            .map_err(|error| error.to_string())?;
        let mut pipe = session.into_pipe();
        let mut buffer = [0u8; 64];
        let read = pipe.read(&mut buffer).map_err(|error| error.to_string())?;
        let received = buffer[..read].to_vec();
        got_tx
            .send(received.clone())
            .map_err(|error| error.to_string())?;
        pipe.write_all(format!("echo:{}", received.len()).as_bytes())
            .map_err(|error| error.to_string())?;
        pipe.flush().map_err(|error| error.to_string())?;
        std::thread::sleep(Duration::from_millis(150));
        Ok(())
    });

    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("host registered before viewer connects");

    let viewer_address = address.clone();
    let viewer_key = key.clone();
    let viewer = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let started = Instant::now();
        let mut viewer = mxpyrd::connect_viewer(&viewer_address, &viewer_key, "relay", None)
            .map_err(|error| error.to_string())?;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "pairing should be fast"
        );
        viewer
            .send(&Frame::new(frame_type::RELAY))
            .map_err(|error| error.to_string())?;
        let ack = viewer.recv().map_err(|error| error.to_string())?;
        assert_eq!(ack.t, frame_type::RELAY_ACK);
        let mut pipe = viewer.into_pipe();
        pipe.write_all(b"hello-mxpyrd")
            .map_err(|error| error.to_string())?;
        pipe.flush().map_err(|error| error.to_string())?;
        let mut buffer = [0u8; 32];
        let read = pipe.read(&mut buffer).map_err(|error| error.to_string())?;
        Ok(String::from_utf8_lossy(&buffer[..read]).to_string())
    });

    let echoed = viewer.await.expect("viewer task").expect("viewer flow");
    assert_eq!(echoed, "echo:12");
    let received = got_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("host received relayed bytes");
    host.await.expect("host task").expect("host flow");
    received
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_mxpyrd_relay_runs_in_same_process_as_ws_signaling() {
    let (server, signal, relay_tcp) = start_with_mxpyrd().await;

    // 1) 9585 的 /ws 注册仍正常（不回归）。
    let ack = ws_register_ack(signal, "REGRESS01").await;
    assert_eq!(ack["type"], "ack", "{ack}");
    assert_eq!(ack["op"], "register", "{ack}");
    assert_eq!(ack["device_id"], "REGRESS01", "{ack}");

    // 2) 同进程的 mxpyrd 原生监听完成 register→connect→paired→relay 字节透传。
    let received = mxpyrd_roundtrip(relay_tcp).await;
    assert_eq!(received, b"hello-mxpyrd");

    // 3) 会话结束后负载归零；status 帧可读。
    let address = relay_tcp.to_string();
    let (n, max, ver) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&address))
        .await
        .expect("probe task")
        .expect("status probe");
    assert_eq!(ver, 2, "mxpyrd status echoes protoVersion");
    assert_eq!(n, 0, "relay counter returns to zero after the session");
    assert_eq!(max, 0, "no cap unless SGLINK_RELAY_MAX_SESSIONS is set");

    server.shutdown().await;
}

async fn http_post_relay_token(signal: std::net::SocketAddr) -> serde_json::Value {
    let mut stream = TcpStream::connect(signal).await.expect("connect to signal");
    let body = "{}";
    let request = format!(
        "POST /api/relay-token HTTP/1.1\r\nHost: {signal}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("read response");
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text.split_once("\r\n\r\n").expect("HTTP response has body");
    assert!(
        head.starts_with("HTTP/1.1 200"),
        "unexpected status: {head}"
    );
    serde_json::from_str(body).expect("relay token JSON")
}

async fn ws_connect_relay(
    signal: std::net::SocketAddr,
    token: &str,
) -> WebSocketStream<MaybeTlsStream<TcpStream>> {
    let (socket, _response) = connect_async(format!("ws://{signal}/relay?token={token}"))
        .await
        .expect("connect to /relay");
    socket
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_relay_sessions_count_toward_mxpyrd_status_load() {
    let (server, signal, relay_tcp) = start_with_mxpyrd().await;

    let issued = http_post_relay_token(signal).await;
    let token = issued["token"].as_str().expect("token string").to_string();

    let mut first = ws_connect_relay(signal, &token).await;
    // 等第一个 WS 会话进入 RelayHub 等待（它持有 RelayLoadGuard）。
    let address = relay_tcp.to_string();
    let mut seen = 0;
    for _ in 0..50 {
        let probe_address = address.clone();
        let (n, _, _) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&probe_address))
            .await
            .expect("probe task")
            .expect("status probe");
        if n >= 1 {
            seen = n;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        seen >= 1,
        "WS relay session must be visible in mxpyrd status.n"
    );

    // 配对后：等待侧继续持有守卫并负责转发（加入侧把 socket 交出去后即返回），
    // 所以一个配对会话在 `status.n` 里只计 **1** 次——与 mxpyrd 的「一个会话计一次」一致。
    let _second = ws_connect_relay(signal, &token).await;
    let mut n_after_pair = 0;
    for _ in 0..50 {
        let probe_address = address.clone();
        let (n, _, _) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&probe_address))
            .await
            .expect("probe task")
            .expect("status probe");
        n_after_pair = n;
        if n == 1 {
            // 给加入侧一点时间完成移交（它的守卫随即释放）。
            tokio::time::sleep(Duration::from_millis(120)).await;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        n_after_pair, 1,
        "a paired WS relay session must be counted exactly once in status.n"
    );

    // 关闭两个 WS：守卫 drop 后计数回到 0。
    drop(_second);
    let _ = first.close(None).await;
    drop(first);
    let mut n_after_close = i32::MAX;
    for _ in 0..75 {
        let probe_address = address.clone();
        let (n, _, _) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&probe_address))
            .await
            .expect("probe task")
            .expect("status probe");
        n_after_close = n;
        if n == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        n_after_close, 0,
        "closing WS relay sessions releases their load slots"
    );

    server.shutdown().await;
}

/// 客户端算房间键：`sha256("mxpyrd-room-v1\0" + room + "\0" + token)` 十六进制。
fn room_key(room: &str, token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"mxpyrd-room-v1\0");
    hasher.update(room.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 让导入的 `FrameIo` 类型也被显式用到（避免 unused import 警告）。
#[allow(dead_code)]
fn _frame_io_is_used(_: &FrameIo) {}

/// 9585/TCP 同端口复用：HTTP `/health`、`/ws` 信令与 mxpyrd 裸 TCP 帧共用同一个监听。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_and_http_share_the_signal_port() {
    let server = RunningServer::start_with_relay_tcp_mode(
        base_config(Role::All),
        memory_options(),
        RelayTcp::SamePort,
    )
    .await
    .expect("start server with multiplexed mxpyrd");
    let signal = server.signal_addr().expect("signal listener");
    assert_eq!(
        server.relay_tcp_addr(),
        Some(signal),
        "SamePort must reuse the signaling listener"
    );

    // 1) HTTP /health 仍在这个端口上。
    {
        let mut stream = TcpStream::connect(signal).await.expect("connect signal");
        let request =
            format!("GET /health HTTP/1.1\r\nHost: {signal}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("read");
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "unexpected: {response:?}"
        );
        assert!(response.contains("\"ok\":true"), "health body: {response}");
    }

    // 2) /ws 信令（WebSocket 升级）仍在这个端口上。
    let ack = ws_register_ack(signal, "MUXREGRESS").await;
    assert_eq!(ack["type"], "ack", "{ack}");
    assert_eq!(ack["device_id"], "MUXREGRESS", "{ack}");

    // 3) 同一个端口也接受 mxpyrd 裸 TCP 帧（首字节 0x00 分流）。
    let received = mxpyrd_roundtrip(signal).await;
    assert_eq!(received, b"hello-mxpyrd");

    // 4) 会话结束，负载归零。
    let address = signal.to_string();
    let (n, _, ver) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&address))
        .await
        .expect("probe task")
        .expect("status probe");
    assert_eq!(ver, 2);
    assert_eq!(n, 0);

    server.shutdown().await;
}

/// `--legacy-relay off`（`ServerOptions.legacy_relay = false`）：旧 WS `/relay` 与
/// `/api/relay-token` 返回 410，但 9585 上的信令 `/ws` 与原生 mxpyrd 帧照常工作。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_relay_switch_disables_only_the_old_ws_relay() {
    let server = RunningServer::start_with_relay_tcp_mode(
        base_config(Role::All),
        ServerOptions {
            legacy_relay: false,
            ..memory_options()
        },
        RelayTcp::SamePort,
    )
    .await
    .expect("start server with legacy relay disabled");
    let signal = server.signal_addr().expect("signal listener");

    // 旧 token 端点 → 410 Gone。
    {
        let mut stream = TcpStream::connect(signal).await.expect("connect signal");
        let body = "{}";
        let request = format!(
            "POST /api/relay-token HTTP/1.1\r\nHost: {signal}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("read");
        assert!(
            response.starts_with("HTTP/1.1 410"),
            "legacy /api/relay-token should be Gone: {response:.120}"
        );
        assert!(
            response.contains("legacy_relay_disabled"),
            "{response:.300}"
        );
    }

    // /ws 信令不受影响。
    let ack = ws_register_ack(signal, "LEGACYOFF1").await;
    assert_eq!(ack["type"], "ack", "{ack}");

    // 原生 mxpyrd 不受影响。
    let received = mxpyrd_roundtrip(signal).await;
    assert_eq!(received, b"hello-mxpyrd");

    server.shutdown().await;
}
