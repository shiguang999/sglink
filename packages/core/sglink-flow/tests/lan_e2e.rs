// SPDX-License-Identifier: AGPL-3.0-or-later
//! L1 局域网直连（9587/TCP）端到端测试：
//! 连接码握手 → `Connection::Lan` 文本/二进制 → 四级回落里的 L1 → L1 失败回落 L2。
//!
//! 全部用 `127.0.0.1:0` 随机端口，不依赖真实 9587 或外网。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{AttemptOutcome, Level};
use sglink_flow::{
    Endpoint, FlowClient, FlowConfig, LanListener, Message, RelayProto, lan_connect,
};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

const CODE: &str = "ABC234";

async fn start_server() -> (RunningServer, SocketAddr) {
    let config = ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    };
    let options = ServerOptions {
        db_path: PathBuf::from(":memory:"),
        ..Default::default()
    };
    let server = RunningServer::start_with(config, options)
        .await
        .expect("start signal server");
    let addr = server.signal_addr().expect("signal addr");
    (server, addr)
}

async fn register_with(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

fn lan_config(config: FlowConfig) -> FlowConfig {
    config
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            sglink_connect::ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)),
        )
}

/// 1) LanListener + lan_connect：错码被拒（client 侧或握手失败），listener 继续
///    accept；随后正确码成功并双向 text/bytes。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_connect_and_listener_exchange_text_and_bytes() {
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind LAN listener");
    let addr = listener.local_addr().expect("lan local addr");

    // 错误连接码：握手必须失败（客户端可能在 ClientAuthState 就失败，也可能在首读
    // 发现服务器关闭）。
    let wrong = lan_connect(&addr.to_string(), "ZZZZZZ", "alice", "Alice").await;
    if let Ok(mut wrong_conn) = wrong {
        // 若协议允许 client 先返回 Ok，则首读必须失败/EOF（不能当成已认证连接）。
        let result = tokio::time::timeout(Duration::from_secs(3), wrong_conn.recv()).await;
        assert!(
            matches!(result, Ok(Ok(None)) | Ok(Err(_)) | Err(_)),
            "wrong connection code must not yield a usable LAN connection: {result:?}"
        );
        let _ = wrong_conn.close().await;
    }

    // listener 的 accept 不能被刚才的错码握手弄死：继续等下一个。
    let accept_task = tokio::spawn(async move { listener.accept().await });
    let mut client = tokio::time::timeout(
        Duration::from_secs(5),
        lan_connect(&addr.to_string(), CODE, "alice", "Alice"),
    )
    .await
    .expect("lan_connect timeout")
    .expect("lan_connect with correct code");
    assert_eq!(client.level(), Level::LanDirect);
    assert_eq!(client.transport_label(), "局域网直连");
    assert!(client.is_lan());

    let accepted = tokio::time::timeout(Duration::from_secs(5), accept_task)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("listener should accept after a failed handshake");
    assert_eq!(accepted.peer_id, "alice");
    assert_eq!(accepted.peer_name, "Alice");
    let mut server_side = accepted.connection;
    assert_eq!(server_side.level(), Level::LanDirect);

    // 双向 text + bytes。
    client
        .send_text("hello LAN — 你好")
        .await
        .expect("client send text");
    assert_eq!(
        server_side.recv().await.expect("server recv"),
        Some(Message::Text("hello LAN — 你好".to_string()))
    );
    server_side
        .send_text("reply from bob")
        .await
        .expect("server send text");
    assert_eq!(
        client.recv().await.expect("client recv"),
        Some(Message::Text("reply from bob".to_string()))
    );

    let bytes: Vec<u8> = (0u8..=255).collect();
    client.send_bytes(&bytes).await.expect("client send bytes");
    assert_eq!(
        server_side.recv().await.expect("server recv bytes"),
        Some(Message::Bytes(bytes.clone()))
    );
    server_side
        .send_bytes(&[0, 1, 2, 255])
        .await
        .expect("server send bytes");
    assert_eq!(
        client.recv().await.expect("client recv bytes"),
        Some(Message::Bytes(vec![0, 1, 2, 255]))
    );

    // 空文本 / 空 bytes 也是合法帧。
    client.send_text("").await.expect("empty text");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Text(String::new()))
    );
    client.send_bytes(&[]).await.expect("empty bytes");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Bytes(Vec::new()))
    );

    // 关闭后对端读端得到 Ok(None)。
    client.close().await.expect("close client");
    assert!(client.is_closed());
    assert_eq!(server_side.recv().await.expect("server recv EOF"), None);
    let _ = server_side.close().await;
}

/// 2) 连续 accept：同一 listener 顺序接受两条连接。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_listener_accepts_sequentially() {
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let mut accepted = Vec::new();
    for round in 0..2 {
        let accept = listener.accept();
        let addr_string = addr.to_string();
        let device_id = format!("d{round}");
        let client = lan_connect(&addr_string, CODE, &device_id, "C");
        let (result, client) = tokio::join!(accept, client);
        let accepted_conn = result.expect("accept").connection;
        let mut client = client.expect("connect");
        // 每轮都确认能通一条消息。
        client.send_text("ping").await.expect("send");
        let mut server_side = accepted_conn;
        assert_eq!(
            server_side.recv().await.expect("recv"),
            Some(Message::Text("ping".to_string()))
        );
        accepted.push(server_side);
        client.close().await.expect("close");
    }
    assert_eq!(accepted.len(), 2);
}

/// 3) FlowClient::connect_peer 配 `with_lan_target` + `with_lan_code` → 走 L1：
///    报告 final_level=LanDirect，attempts 只有 L1 成功；不需要对端注册信令。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_peer_with_lan_target_uses_l1() {
    let (server, addr) = start_server().await;
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind");
    let lan_addr = listener.local_addr().expect("addr");
    let accept_task = tokio::spawn(async move { listener.accept().await });

    let alice_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto))
        .with_lan_target(lan_addr.to_string())
        .with_lan_code(CODE);
    let mut alice = register_with(addr, "alice", alice_config).await;

    let connection = tokio::time::timeout(Duration::from_secs(10), alice.connect_peer("bob"))
        .await
        .expect("connect_peer timeout")
        .expect("connect_peer via LAN");
    assert_eq!(connection.level(), Level::LanDirect);
    assert!(connection.is_lan());
    let report = alice.last_report().expect("report");
    assert_eq!(report.final_level, Some(Level::LanDirect));
    assert_eq!(
        report.attempts.len(),
        1,
        "L1 success stops the fallback: {report:?}"
    );
    assert_eq!(report.attempts[0].level, Level::LanDirect);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Succeeded);

    let mut server_side = tokio::time::timeout(Duration::from_secs(5), accept_task)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("accept")
        .connection;
    let mut connection = connection;
    connection.send_text("hi via L1").await.expect("send");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Text("hi via L1".to_string()))
    );
    server_side
        .send_bytes(&[1, 2, 3])
        .await
        .expect("send bytes");
    assert_eq!(
        connection.recv().await.expect("recv bytes"),
        Some(Message::Bytes(vec![1, 2, 3]))
    );

    let _ = connection.close().await;
    server.shutdown().await;
}

/// 4) L1 失败（连接码错 / 端口不通）→ 回落 L2 WebRTC（loopback）；报告含 L1 Failed。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_peer_falls_back_to_l2_when_l1_fails() {
    let (server, addr) = start_server().await;

    // 一个已关闭的端口：bind 后立刻 drop。
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind dead");
    let dead_addr = dead.local_addr().expect("dead addr");
    drop(dead);

    let alice_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto))
        .with_lan_target(dead_addr.to_string())
        .with_lan_code(CODE);
    let bob_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto));
    let mut alice = register_with(addr, "alice", alice_config).await;
    let mut bob = register_with(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let (a, b) = (a.expect("alice L2 fallback"), b.expect("bob L2"));
    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);

    let report = alice.last_report().expect("report").clone();
    assert_eq!(report.final_level, Some(Level::P2p));
    let l1 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::LanDirect)
        .expect("L1 attempt recorded");
    assert_ne!(
        l1.outcome,
        AttemptOutcome::Succeeded,
        "L1 must fail: {report:?}"
    );
    let l2 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::P2p)
        .expect("L2 attempt recorded");
    assert_eq!(l2.outcome, AttemptOutcome::Succeeded);

    // 回落后连接本身仍可用（L2 DataChannel）。
    let mut a = a;
    let mut b = b;
    a.send_text("fallback ok").await.expect("send");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5)).await.expect("recv"),
        Some(Message::Text("fallback ok".to_string()))
    );
    let _ = a.close().await;
    let _ = b.close().await;
    server.shutdown().await;
}
