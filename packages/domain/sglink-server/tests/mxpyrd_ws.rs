// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /mxpyrd`：mxpyrd 原生帧的 WebSocket 载具（浏览器用）。
//!
//! 验收：一条 WS 消息 = 一个 mxpyrd 帧（无长度前缀）。桌面端走裸 TCP 当 host，
//! 浏览器端走 `/mxpyrd` 当 viewer，两边能在同一个房间表里配对并双向透传字节。

use std::sync::mpsc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sglink_relay::mxpyrd;
use sglink_relay::protocol::{Frame, frame_type};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

fn base_config(role: Role) -> ServerConfig {
    ServerConfig {
        role,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind"),
        bind_admin: "127.0.0.1:0".parse().expect("valid bind"),
        bind_web: "127.0.0.1:0".parse().expect("valid bind"),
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

async fn start() -> (RunningServer, std::net::SocketAddr) {
    let server = RunningServer::start_with_relay_tcp_mode(
        base_config(Role::All),
        memory_options(),
        sglink_server::RelayTcp::SamePort,
    )
    .await
    .expect("start server with multiplexed mxpyrd");
    let addr = server.signal_addr().expect("signal listener");
    (server, addr)
}

async fn ws_connect(addr: std::net::SocketAddr) -> WebSocketStream<MaybeTlsStream<TcpStream>> {
    let (socket, _response) = connect_async(format!("ws://{addr}/mxpyrd"))
        .await
        .expect("connect /mxpyrd");
    socket
}

/// WS 载具就是同一条字节流：帧仍然是 `4 字节大端长度前缀 + JSON`，可跨多条 WS 消息。
fn encode_frame(frame: &Frame) -> Vec<u8> {
    let body = serde_json::to_vec(frame).expect("encode frame");
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

async fn read_frame(socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> Frame {
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        if buffer.len() >= 4 {
            let length = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
            if buffer.len() >= 4 + length {
                return serde_json::from_slice(&buffer[4..4 + length]).expect("frame is JSON");
            }
        }
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("reply within 10s")
            .expect("socket open")
            .expect("valid ws message");
        match message {
            WsMessage::Binary(bytes) => buffer.extend_from_slice(&bytes),
            WsMessage::Text(text) => buffer.extend_from_slice(text.as_bytes()),
            other => panic!("unexpected ws message {other:?}"),
        }
    }
}

async fn send_frame(
    socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    frame: &Frame,
) -> Frame {
    socket
        .send(WsMessage::Binary(encode_frame(frame).into()))
        .await
        .expect("send frame");
    read_frame(socket).await
}

fn room_key(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"mxpyrd-room-v1\0");
    hasher.update(b"sglink");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_carried_mxpyrd_pairs_with_a_tcp_host_and_relays_bytes() {
    let (server, addr) = start().await;
    let key = room_key("ws-token-0123456789abcdef");

    // 桌面端（host）走裸 TCP：register → incoming → accept → relay/relay-ack。
    let (tx, rx) = mpsc::channel::<()>();
    let (bytes_tx, bytes_rx) = mpsc::channel::<Vec<u8>>();
    let host_addr = addr.to_string();
    let host_key = key.clone();
    let host = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut control = mxpyrd::register_host(&host_addr, &host_key, "srv-host", None)
            .map_err(|error| error.to_string())?;
        tx.send(()).map_err(|error| error.to_string())?;
        let incoming = control.recv().map_err(|error| error.to_string())?;
        assert_eq!(incoming.t, frame_type::INCOMING, "host should get incoming");
        let mut session = mxpyrd::accept_session(&host_addr, &host_key, incoming.sid())
            .map_err(|error| error.to_string())?;
        let relay = session.recv().map_err(|error| error.to_string())?;
        assert_eq!(relay.t, frame_type::RELAY);
        session
            .send(&Frame::new(frame_type::RELAY_ACK))
            .map_err(|error| error.to_string())?;
        let mut pipe = session.into_pipe();
        use std::io::{Read, Write};
        let mut buffer = [0u8; 64];
        let read = pipe.read(&mut buffer).map_err(|error| error.to_string())?;
        bytes_tx
            .send(buffer[..read].to_vec())
            .map_err(|error| error.to_string())?;
        pipe.write_all(b"pong-from-host")
            .map_err(|error| error.to_string())?;
        pipe.flush().map_err(|error| error.to_string())?;
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("host registers before viewer");

    // 浏览器端（viewer）走 /mxpyrd WS：connect → paired → relay/relay-ack → 字节。
    let mut socket = ws_connect(addr).await;
    let paired = send_frame(
        &mut socket,
        &Frame::new(frame_type::CONNECT)
            .with_key(&key)
            .with_mode("relay"),
    )
    .await;
    assert_eq!(paired.t, frame_type::PAIRED, "{paired:?}");
    let ack = send_frame(&mut socket, &Frame::new(frame_type::RELAY)).await;
    assert_eq!(ack.t, frame_type::RELAY_ACK, "{ack:?}");

    socket
        .send(WsMessage::Binary(b"ping-from-browser".to_vec().into()))
        .await
        .expect("send bytes");
    let echoed = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("relay reply within 10s")
        .expect("socket open")
        .expect("valid ws message");
    let WsMessage::Binary(bytes) = echoed else {
        panic!("expected binary bytes, got {echoed:?}");
    };
    assert_eq!(&bytes[..], b"pong-from-host");

    let relayed = bytes_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("host received relayed bytes");
    assert_eq!(relayed, b"ping-from-browser");
    host.await.expect("host task").expect("host flow");

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_carried_mxpyrd_counts_toward_status_load() {
    let (server, addr) = start().await;
    // WS 上当作 host 注册（并保持等待 incoming），会话应一直计入 RelayLoad。
    let mut socket = ws_connect(addr).await;
    let key = room_key("ws-host-token-0123456789");
    let registered = send_frame(
        &mut socket,
        &Frame::new(frame_type::REGISTER).with_key(&key).with_ver(2),
    )
    .await;
    assert_eq!(registered.t, frame_type::REGISTERED, "{registered:?}");

    let address = addr.to_string();
    let mut counted = 0;
    for _ in 0..40 {
        let probe_address = address.clone();
        let (n, _, ver) = tokio::task::spawn_blocking(move || mxpyrd::probe_status(&probe_address))
            .await
            .expect("probe task")
            .expect("status probe");
        assert_eq!(ver, 2);
        if n >= 1 {
            counted = n;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        counted >= 1,
        "a /mxpyrd session must be counted in status.n (got {counted})"
    );

    drop(socket);
    server.shutdown().await;
}
