// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-flow` 端到端测试：真实 `sglink-server`（随机端口 + `:memory:` SQLite）+
//! 两个 `FlowClient` 并发 `connect_peer`。
//!
//! | 测试 | 覆盖 |
//! |---|---|
//! | `l2_p2p_connects_and_exchanges_text_and_bytes` | L1 失败 → L2 WebRTC（本机回环 SDP 交换）→ DataChannel 双向文本/二进制；报告 attempts |
//! | `l3_tcp_relay_when_l2_disabled` | 禁用 L2 → L1 失败 → L3 `pair_via_signal` → `/relay` 双向文本/二进制 |
//! | `l2_failure_on_answerer_falls_back_to_l3` | answerer L2 超时（不可达 STUN，gathering 未完成）→ 自动回落 L3 |
//! | `l2_failure_on_offerer_stashes_relay_token_for_l3` | offerer L2 失败先发 relay_token；answerer 暂存并在 L2 超时后复用 → L3 |
//! | `connecting_to_an_offline_peer_fails_fast` | `lookup` 预检：离线对端快速 `PeerOffline`，不空等 |
//!
//! 本机没有 STUN（9585/UDP）与 coturn（9586/UDP），因此 L2 用 `RtcConfig::loopback()`
//! 覆盖（同一套 offer/answer 交换与 DataChannel 路径）；默认 `RtcConfig::l2(host)`
//! 的配置构造由单元测试覆盖。L4 见 `tests/l4_mock_turn.rs`（若启用）。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{AttemptOutcome, ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig, FlowError, Message};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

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
        .expect("start sglink-server");
    let addr = server.signal_addr().expect("signal listener bound");
    (server, addr)
}

/// L2 用本机回环 `RtcConfig`（不访问 STUN），并把 L2 超时放宽到 10s。
fn l2_config() -> FlowConfig {
    FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)))
}

/// 禁用 L2；L3 超时放宽到 10s。
fn l3_config() -> FlowConfig {
    FlowConfig::default().with_connect_config(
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
    let text = "hello via sglink-flow — 你好";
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
async fn l2_p2p_connects_and_exchanges_text_and_bytes() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;
    let mut bob = register(addr, "bob", l2_config()).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");

    assert!(
        matches!(a, Connection::Rtc(_)),
        "alice should use L2 RTC: {a:?}"
    );
    assert!(
        matches!(b, Connection::Rtc(_)),
        "bob should use L2 RTC: {b:?}"
    );
    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);
    assert_eq!(a.transport_label(), "P2P 直连");
    assert_eq!(b.transport_label(), "P2P 直连");
    assert!(a.is_rtc() && !a.is_relay());
    assert!(!a.is_closed());

    // 报告：L1 未实现失败 → L2 成功；L3/L4 未尝试。
    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::P2p), "{name}");
        assert!(report.is_connected(), "{name}");
        assert_eq!(report.attempts.len(), 2, "{name}: {report:?}");
        assert_eq!(report.attempts[0].level, Level::LanDirect);
        assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
        assert!(report.attempts[0].detail.is_some());
        assert_eq!(report.attempts[1].level, Level::P2p);
        assert_eq!(report.attempts[1].outcome, AttemptOutcome::Succeeded);
        assert!(report.attempt_for(Level::TcpRelay).is_none());
        assert!(report.attempt_for(Level::Turn).is_none());
    }

    assert_bidirectional_messages(&mut a, &mut b).await;

    // 连接报告可序列化（给 UI / 日志用）。
    let json = alice.last_report().unwrap().to_json().expect("report json");
    assert!(json.contains("\"final_level\":\"p2p\""), "{json}");

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    assert!(a.is_closed());
    assert!(b.is_closed());
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l3_tcp_relay_when_l2_disabled() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l3_config()).await;
    let mut bob = register(addr, "bob", l3_config()).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");

    assert!(
        matches!(a, Connection::Relay(_)),
        "alice should use L3 relay: {a:?}"
    );
    assert!(
        matches!(b, Connection::Relay(_)),
        "bob should use L3 relay: {b:?}"
    );
    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    assert_eq!(a.transport_label(), "TCP 中继");
    assert_eq!(b.transport_label(), "TCP 中继");
    assert!(a.is_relay() && !a.is_rtc());

    // L1 失败 → L2 被禁用（不出现）→ L3 成功。
    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::TcpRelay), "{name}");
        assert_eq!(report.attempts.len(), 2, "{name}: {report:?}");
        assert_eq!(report.attempts[0].level, Level::LanDirect);
        assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
        assert_eq!(report.attempts[1].level, Level::TcpRelay);
        assert_eq!(report.attempts[1].outcome, AttemptOutcome::Succeeded);
        assert!(report.attempt_for(Level::P2p).is_none(), "{name}");
        assert!(report.attempt_for(Level::Turn).is_none(), "{name}");
    }

    assert_bidirectional_messages(&mut a, &mut b).await;

    // 对端关闭后 recv 返回 Ok(None)。
    a.close().await.expect("A close");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5))
            .await
            .expect("B recv after A close"),
        None
    );
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l2_failure_on_answerer_falls_back_to_l3() {
    let (server, addr) = start_server().await;

    // Alice 的 L2 正常：会 create_offer 并发送 rtc_offer，然后等 answer（超时 500ms）。
    let alice_config = FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(500))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    // Bob 的 L2 指向不可达 STUN（TEST-NET 192.0.2.1）：收到 offer 后 accept_offer 的
    // ICE gathering 在 500ms 的 L2 预算内无法完成 → L2 超时 → 落到 L3 acceptor。
    let bob_config = FlowConfig::default()
        .with_l2_rtc(RtcConfig::l2("192.0.2.1"))
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(500))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );

    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");

    assert_eq!(a.level(), Level::TcpRelay, "alice should fall back to L3");
    assert_eq!(b.level(), Level::TcpRelay, "bob should fall back to L3");
    assert!(a.is_relay() && b.is_relay());

    let report_a = alice.last_report().expect("alice report");
    assert_eq!(report_a.final_level, Some(Level::TcpRelay));
    assert_eq!(report_a.attempts.len(), 3, "{report_a:?}");
    assert_eq!(
        report_a
            .attempt_for(Level::P2p)
            .map(|attempt| attempt.outcome),
        Some(AttemptOutcome::TimedOut),
        "{report_a:?}"
    );
    assert_eq!(
        report_a
            .attempt_for(Level::TcpRelay)
            .map(|attempt| attempt.outcome),
        Some(AttemptOutcome::Succeeded)
    );

    let report_b = bob.last_report().expect("bob report");
    assert_eq!(report_b.final_level, Some(Level::TcpRelay));
    assert_eq!(report_b.attempts.len(), 3, "{report_b:?}");
    let bob_l2 = report_b.attempt_for(Level::P2p).expect("bob L2 attempt");
    assert_eq!(bob_l2.outcome, AttemptOutcome::TimedOut, "{report_b:?}");

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l2_failure_on_offerer_stashes_relay_token_for_l3() {
    let (server, addr) = start_server().await;

    // Alice（字典序较小 = offerer）的 L2 在绑定 UDP 时立即失败 → 直接进入 L3 并发送
    // relay_token；此时 Bob 还在 L2 等 rtc_offer，必须把 relay_token 暂存下来。
    let alice_config = FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback().with_udp_addrs(["not a socket address".to_owned()]))
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_secs(2))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    let bob_config = FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(600))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );

    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");

    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    assert!(a.is_relay() && b.is_relay());

    let report_a = alice.last_report().expect("alice report");
    assert_eq!(report_a.final_level, Some(Level::TcpRelay));
    assert_eq!(
        report_a
            .attempt_for(Level::P2p)
            .map(|attempt| attempt.outcome),
        Some(AttemptOutcome::Failed),
        "{report_a:?}"
    );

    let report_b = bob.last_report().expect("bob report");
    assert_eq!(report_b.final_level, Some(Level::TcpRelay));
    assert_eq!(
        report_b
            .attempt_for(Level::P2p)
            .map(|attempt| attempt.outcome),
        Some(AttemptOutcome::TimedOut),
        "{report_b:?}"
    );

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connecting_to_an_offline_peer_fails_fast() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;

    let started = std::time::Instant::now();
    let error = alice
        .connect_peer("ghost")
        .await
        .expect_err("ghost is offline");
    assert!(
        matches!(error, FlowError::PeerOffline(ref peer) if peer == "ghost"),
        "unexpected error: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "offline preflight should fail fast, took {:?}",
        started.elapsed()
    );
    assert!(
        alice.last_report().is_none(),
        "preflight failure happens before the fallback engine"
    );

    alice.close().await.expect("alice signal close");
    server.shutdown().await;
}

/// 同一个 `FlowClient` 在关闭一条 L3 连接后可以再次 `connect_peer`（信令连接保持，
/// backlog / 连接槽被清空；`last_report` 更新为本次结果）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flow_clients_can_connect_again_after_closing_a_relay_connection() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l3_config()).await;
    let mut bob = register(addr, "bob", l3_config()).await;

    for round in 1..=2 {
        let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
        let mut a = a.unwrap_or_else(|error| panic!("round {round} alice: {error}"));
        let mut b = b.unwrap_or_else(|error| panic!("round {round} bob: {error}"));
        assert_eq!(a.level(), Level::TcpRelay);
        assert_eq!(b.level(), Level::TcpRelay);
        assert_eq!(
            alice.last_report().and_then(|report| report.final_level),
            Some(Level::TcpRelay)
        );

        let text = format!("round {round}");
        a.send_text(&text).await.expect("A send_text");
        assert_eq!(
            b.recv_timeout(Duration::from_secs(5))
                .await
                .expect("B recv_text"),
            Some(Message::Text(text))
        );

        a.close().await.expect("A close");
        b.close().await.expect("B close");
    }

    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 显式 `connect_peer` 到自身 / 空 `peer_id` 在本地被拒绝（不发网络请求、不产生报告）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_peer_ids_are_rejected_locally() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;

    assert!(matches!(
        alice.connect_peer("").await.expect_err("empty peer id"),
        FlowError::Protocol(_)
    ));
    assert!(matches!(
        alice.connect_peer("alice").await.expect_err("self peer id"),
        FlowError::Protocol(_)
    ));
    assert!(alice.last_report().is_none());

    alice.close().await.expect("alice signal close");
    server.shutdown().await;
}
