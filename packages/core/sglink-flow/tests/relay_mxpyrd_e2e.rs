// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 **mxpyrd 原生帧**（9585/TCP 同端口，`RelayTcp::SamePort`）与 legacy WS `/relay`
//! 回退的端到端测试。
//!
//! | 测试 | 覆盖 |
//! |---|---|
//! | `mxpyrd_l3_connect_peer_exchanges_text_and_bytes` | SamePort + 强制 mxpyrd：offerer=viewer / answerer=host，双向文本 + 二进制，`recv_timeout` 取消安全，关闭 → `None` |
//! | `mxpyrd_forced_offerer_connects_to_accept_incoming` | 控制端 `connect_peer_as_offerer`（viewer）+ 被控端 `accept_incoming`（host），与被控端 ID 大小无关 |
//! | `mxpyrd_viewer_retries_until_host_registers` | viewer 先到（host 推迟 700ms 才 `accept_incoming`）→ `offline` 重试直到 host 注册成功 |
//! | `mxpyrd_auto_prefers_native_when_server_supports_it` | 默认 `auto` 在 SamePort 上直接用 mxpyrd，不产生回退记录 |
//! | `mxpyrd_auto_falls_back_to_legacy_ws` | 旧 server（`RelayTcp::Off`）下 `auto`：mxpyrd 失败 → 记录原因 → 旧 WS `/relay?token=` 成功 |
//! | `mxpyrd_legacy_forced_uses_ws_relay` | `RelayProto::Legacy` 强制旧 WS（即使同一端口支持 mxpyrd） |
//! | `mxpyrd_works_with_legacy_relay_disabled` | `--legacy-relay off`（`/api/relay-token` 410）：`auto` 本地生成随机 token，mxpyrd 成功 |
//! | `mxpyrd_forced_fails_when_server_has_no_mxpyrd` | 强制 mxpyrd + 旧 server：该级失败且不回退（报告 detail 含 mxpyrd） |
//! | `mxpyrd_forced_times_out_when_host_never_accepts` | 对端在线但从不接单：viewer 重试到 L3 预算后失败（不是立刻失败、也没等满整级超时） |
//! | `mxpyrd_wrong_room_key_cannot_pair` | 两端 token/房间键不同 → viewer 得到 `offline`，host 等不到 `incoming` |

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sglink_connect::{AttemptOutcome, ConnectConfig, Level};
use sglink_flow::{
    Connection, Endpoint, FlowClient, FlowConfig, FlowError, Message, RelayProto, mxpyrd_room_key,
};
use sglink_server::{RelayTcp, Role, RunningServer, ServerConfig, ServerOptions};

fn server_config() -> ServerConfig {
    ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    }
}

fn memory_options() -> ServerOptions {
    ServerOptions {
        db_path: PathBuf::from(":memory:"),
        ..Default::default()
    }
}

/// 9585/TCP 同端口（首字节 0x00 → mxpyrd，其余 HTTP/WS）：默认的 v8 服务端形态。
async fn start_mxpyrd_server(legacy_relay: bool) -> (RunningServer, SocketAddr) {
    let server = RunningServer::start_with_relay_tcp_mode(
        server_config(),
        ServerOptions {
            legacy_relay,
            ..memory_options()
        },
        RelayTcp::SamePort,
    )
    .await
    .expect("start same-port mxpyrd server");
    let addr = server.signal_addr().expect("signal listener");
    assert_eq!(
        server.relay_tcp_addr(),
        Some(addr),
        "SamePort reuses the signal listener"
    );
    (server, addr)
}

/// 旧 server：只有 HTTP/WS，没有 mxpyrd 帧分派（`RelayTcp::Off`）。
async fn start_legacy_only_server() -> (RunningServer, SocketAddr) {
    let server = RunningServer::start_with(server_config(), memory_options())
        .await
        .expect("start legacy-only server");
    let addr = server.signal_addr().expect("signal listener");
    (server, addr)
}

fn l3_config(proto: RelayProto) -> FlowConfig {
    FlowConfig::default()
        .with_relay_proto(proto)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        )
}

async fn register(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

/// 双向收发：文本 + 二进制各两个方向，统一句柄的语义必须一致。
async fn assert_bidirectional_messages(a: &mut Connection, b: &mut Connection) {
    let text = "hello via mxpyrd flow — 你好";
    a.send_text(text).await.expect("A send_text");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv text"),
        Some(Message::Text(text.to_string()))
    );

    let reply = "reply from B";
    b.send_text(reply).await.expect("B send_text");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv text"),
        Some(Message::Text(reply.to_string()))
    );

    let bytes = vec![0u8, 1, 2, 3, 254, 255, 0x01, 0x02];
    a.send_bytes(&bytes).await.expect("A send_bytes");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv bytes"),
        Some(Message::Bytes(bytes))
    );

    let reply_bytes = vec![9u8, 8, 7, 0, 0x02];
    b.send_bytes(&reply_bytes).await.expect("B send_bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv bytes"),
        Some(Message::Bytes(reply_bytes))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_l3_connect_peer_exchanges_text_and_bytes() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let config = l3_config(RelayProto::Mxpyrd);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");

    // alice < bob → alice 是 offerer(viewer)，bob 是 answerer(host)；两者都是 mxpyrd 管道。
    assert!(matches!(a, Connection::Mxpyrd(_)), "alice: {a:?}");
    assert!(matches!(b, Connection::Mxpyrd(_)), "bob: {b:?}");
    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    assert_eq!(a.transport_label(), "TCP 中继");
    assert!(a.is_relay() && a.is_mxpyrd() && !a.is_rtc());
    assert!(b.is_relay() && b.is_mxpyrd());
    assert!(a.as_mxpyrd().is_some());
    assert!(
        a.as_relay().is_none(),
        "mxpyrd connection must not pretend to be the legacy WebSocket relay"
    );
    assert!(!a.is_closed() && !b.is_closed());

    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::TcpRelay), "{name}");
        assert_eq!(
            report
                .attempt_for(Level::TcpRelay)
                .map(|attempt| attempt.outcome),
            Some(AttemptOutcome::Succeeded),
            "{name}"
        );
        assert!(
            client.last_relay_fallback().is_none(),
            "{name}: forced mxpyrd must not fall back: {:?}",
            client.last_relay_fallback()
        );
    }

    assert_bidirectional_messages(&mut a, &mut b).await;

    // `recv_timeout` 取消安全：超时后连接仍可用，也没有丢帧。
    match b.recv_timeout(Duration::from_millis(150)).await {
        Err(FlowError::Timeout { .. }) => {}
        other => panic!("expected recv timeout, got {other:?}"),
    }
    a.send_bytes(b"after-timeout")
        .await
        .expect("send after timeout");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5))
            .await
            .expect("recv after timeout"),
        Some(Message::Bytes(b"after-timeout".to_vec()))
    );

    a.close().await.expect("close alice");
    assert!(a.is_closed());
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5))
            .await
            .expect("bob sees peer close"),
        None
    );
    b.close().await.expect("close bob");
    // 关闭后再发必须报错（幂等 close 仍返回 Ok）。
    assert!(a.send_bytes(b"closed").await.is_err());
    a.close().await.expect("idempotent close");
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_forced_offerer_connects_to_accept_incoming() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let config = l3_config(RelayProto::Mxpyrd);
    // 发起方 ID 字典序更大（"zoe" > "alex"）：必须走 connect_peer_as_offerer + accept_incoming。
    let mut zoe = register(addr, "zoe", config.clone()).await;
    let mut alex = register(addr, "alex", config).await;

    let (outgoing, incoming) = tokio::join!(
        zoe.connect_peer_as_offerer("alex"),
        alex.accept_incoming(Duration::from_secs(10)),
    );
    let mut a = outgoing.expect("zoe connect_peer_as_offerer");
    let incoming = incoming
        .expect("alex accept_incoming")
        .expect("an incoming request");
    assert_eq!(incoming.peer_id, "zoe");
    let mut b = incoming.connection;
    assert!(a.is_mxpyrd(), "offerer(viewer) should use mxpyrd: {a:?}");
    assert!(b.is_mxpyrd(), "answerer(host) should use mxpyrd: {b:?}");
    assert_eq!(b.level(), Level::TcpRelay);
    assert_eq!(b.transport_label(), "TCP 中继");
    assert!(alex.last_relay_fallback().is_none());
    assert!(zoe.last_relay_fallback().is_none());

    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close zoe connection");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5))
            .await
            .expect("alex sees close"),
        None
    );
    b.close().await.expect("close alex connection");
    zoe.close().await.expect("close zoe signal");
    alex.close().await.expect("close alex signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_viewer_retries_until_host_registers() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let config = l3_config(RelayProto::Mxpyrd);
    let mut zoe = register(addr, "zoe", config.clone()).await;
    let mut alex = register(addr, "alex", config).await;

    // zoe 先发 relay_token 并尝试 connect_viewer；此时 alex 还没 register_host，
    // 服务器回 offline → viewer 每 200ms 重试；700ms 后 alex 才 accept_incoming。
    let delayed_accept = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        alex.accept_incoming(Duration::from_secs(10)).await
    };
    let started = Instant::now();
    let (outgoing, incoming) = tokio::join!(zoe.connect_peer_as_offerer("alex"), delayed_accept,);
    let elapsed = started.elapsed();
    let mut a = outgoing.expect("zoe connect via mxpyrd after retries");
    let incoming = incoming
        .expect("alex accept_incoming")
        .expect("incoming request");
    assert!(
        elapsed >= Duration::from_millis(700),
        "pairing cannot finish before the host starts accepting: {elapsed:?}"
    );
    let mut b = incoming.connection;
    assert!(a.is_mxpyrd() && b.is_mxpyrd());
    assert!(zoe.last_relay_fallback().is_none());
    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close zoe connection");
    b.close().await.expect("close alex connection");
    zoe.close().await.expect("close zoe signal");
    alex.close().await.expect("close alex signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_auto_prefers_native_when_server_supports_it() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let config = l3_config(RelayProto::Auto);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");
    assert!(a.is_mxpyrd(), "auto should pick mxpyrd: {a:?}");
    assert!(b.is_mxpyrd(), "auto should pick mxpyrd: {b:?}");
    assert!(alice.last_relay_fallback().is_none());
    assert!(bob.last_relay_fallback().is_none());
    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close alice connection");
    b.close().await.expect("close bob connection");
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_auto_falls_back_to_legacy_ws() {
    let (server, addr) = start_legacy_only_server().await;
    let config = l3_config(RelayProto::Auto);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer (legacy fallback)");
    let mut b = b.expect("bob connect_peer (legacy fallback)");
    assert!(
        matches!(a, Connection::Relay(_)),
        "alice should fall back to the legacy WS relay: {a:?}"
    );
    assert!(
        matches!(b, Connection::Relay(_)),
        "bob should fall back to the legacy WS relay: {b:?}"
    );
    assert!(a.is_relay() && !a.is_mxpyrd());
    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(a.transport_label(), "TCP 中继");
    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let reason = client
            .last_relay_fallback()
            .unwrap_or_else(|| panic!("{name}: mxpyrd fallback reason must be recorded"));
        assert!(
            reason.contains("mxpyrd"),
            "{name}: fallback reason should mention mxpyrd: {reason}"
        );
        let report = client.last_report().expect("report");
        assert_eq!(report.final_level, Some(Level::TcpRelay), "{name}");
        assert_eq!(
            report
                .attempt_for(Level::TcpRelay)
                .map(|attempt| attempt.outcome),
            Some(AttemptOutcome::Succeeded),
            "{name}"
        );
    }
    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close alice connection");
    b.close().await.expect("close bob connection");
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_legacy_forced_uses_ws_relay() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let config = l3_config(RelayProto::Legacy);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer (forced legacy)");
    let mut b = b.expect("bob connect_peer (forced legacy)");
    assert!(
        matches!(a, Connection::Relay(_)) && matches!(b, Connection::Relay(_)),
        "forced legacy must not use mxpyrd: {a:?} / {b:?}"
    );
    assert!(!a.is_mxpyrd() && a.is_relay());
    assert!(alice.last_relay_fallback().is_none());
    assert!(bob.last_relay_fallback().is_none());
    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close alice connection");
    b.close().await.expect("close bob connection");
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_works_with_legacy_relay_disabled() {
    // `--legacy-relay off`：/api/relay-token 与 WS /relay 都返回 410 legacy_relay_disabled，
    // 但 9585 同端口的 mxpyrd 帧照常工作。auto 应本地生成随机 token 并走 mxpyrd。
    let (server, addr) = start_mxpyrd_server(false).await;
    let config = l3_config(RelayProto::Auto);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer with legacy relay disabled");
    let mut b = b.expect("bob connect_peer with legacy relay disabled");
    assert!(
        a.is_mxpyrd() && b.is_mxpyrd(),
        "auto must use mxpyrd: {a:?} / {b:?}"
    );
    assert!(
        alice.last_relay_fallback().is_none(),
        "no legacy fallback should be attempted: {:?}",
        alice.last_relay_fallback()
    );
    assert_bidirectional_messages(&mut a, &mut b).await;
    a.close().await.expect("close alice connection");
    b.close().await.expect("close bob connection");
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_forced_fails_when_server_has_no_mxpyrd() {
    let (server, addr) = start_legacy_only_server().await;
    let config = FlowConfig::default()
        .with_relay_proto(RelayProto::Mxpyrd)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::LanDirect)
                .disable(Level::P2p)
                .disable(Level::Turn)
                .with_timeout(Level::TcpRelay, Duration::from_secs(4)),
        );
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    for (name, result) in [("alice", a), ("bob", b)] {
        let error = result
            .err()
            .unwrap_or_else(|| panic!("{name}: forced mxpyrd must fail"));
        let report = error
            .connect_report()
            .unwrap_or_else(|| panic!("{name}: expected ConnectFailed, got {error}"));
        assert_eq!(report.final_level, None, "{name}");
        let attempt = report
            .attempt_for(Level::TcpRelay)
            .unwrap_or_else(|| panic!("{name}: L3 attempt record missing"));
        assert_eq!(attempt.outcome, AttemptOutcome::Failed, "{name}");
        let detail = attempt.detail.clone().unwrap_or_default();
        assert!(
            detail.contains("mxpyrd"),
            "{name}: failure detail should mention mxpyrd: {detail}"
        );
    }
    assert!(alice.last_relay_fallback().is_none());
    assert!(bob.last_relay_fallback().is_none());
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_forced_times_out_when_host_never_accepts() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let budget = Duration::from_millis(1500);
    let config = FlowConfig::default()
        .with_relay_proto(RelayProto::Mxpyrd)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::LanDirect)
                .disable(Level::P2p)
                .disable(Level::Turn)
                .with_timeout(Level::TcpRelay, budget),
        );
    let mut alice = register(addr, "alice", config.clone()).await;
    // bob 在线（lookup 通过）但从不调用 accept_incoming → 房间键没有 host 注册。
    let mut bob = register(addr, "bob", config).await;

    let started = Instant::now();
    let error = alice
        .connect_peer_as_offerer("bob")
        .await
        .expect_err("mxpyrd must fail without a host");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1000),
        "viewer should retry offline until its budget, not fail immediately: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the L3 budget should bound the retries: {elapsed:?}"
    );
    let report = error
        .connect_report()
        .unwrap_or_else(|| panic!("expected ConnectFailed, got {error}"));
    let attempt = report
        .attempt_for(Level::TcpRelay)
        .expect("L3 attempt record");
    assert_eq!(attempt.outcome, AttemptOutcome::Failed);
    let detail = attempt.detail.clone().unwrap_or_default();
    assert!(
        detail.contains("offline") || detail.contains("timed out"),
        "detail should explain the viewer timeout: {detail}"
    );
    assert!(alice.last_relay_fallback().is_none());
    alice.close().await.expect("close alice signal");
    bob.close().await.expect("close bob signal");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mxpyrd_wrong_room_key_cannot_pair() {
    let (server, addr) = start_mxpyrd_server(true).await;
    let address = addr.to_string();
    // host 用 token-a 推导的房间键注册，并等 incoming（等不到）。
    let host_address = address.clone();
    let host = tokio::task::spawn_blocking(move || {
        let key = mxpyrd_room_key("token-a");
        let mut control = sglink_relay::mxpyrd::register_host(&host_address, &key, "host", None)
            .expect("host registers");
        control.set_read_timeout(Some(Duration::from_millis(500)));
        let error = control
            .recv()
            .expect_err("no viewer should pair with a different key");
        assert!(
            error.to_string().contains("io") || error.to_string().contains("protocol"),
            "expected a read timeout while waiting for incoming: {error}"
        );
    });
    // viewer 用另一个 token（→ 另一个房间键）：服务器对它而言没有已注册的 host。
    let viewer_address = address.clone();
    let viewer = tokio::task::spawn_blocking(move || {
        let key = mxpyrd_room_key("token-b");
        sglink_relay::mxpyrd::connect_viewer(&viewer_address, &key, "relay", None)
    })
    .await
    .expect("viewer task joins");
    let error = viewer.expect_err("a viewer with a different room key must not pair");
    assert!(
        error.to_string().contains("offline"),
        "wrong room key should look like an unregistered host: {error}"
    );
    host.await.expect("host task joins");
    server.shutdown().await;
}
