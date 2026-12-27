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
//! | `accept_incoming_accepts_l2_offer_and_exchanges_messages` | 被动接收：alice `connect_peer` 并发 bob `accept_incoming` → L2 双向收发 |
//! | `accept_incoming_times_out_without_any_signal` | 无入站信号 → `Ok(None)`（约 `timeout` 返回） |
//! | `accept_incoming_ignores_unrelated_signals_and_caches_them` | 其它 peer 聊天 / `rtc_answer` / 未知 level / 缺 sdp / 计划外 L4 offer 被忽略并缓存，随后仍接上真正的 L2 offer |
//! | `accept_incoming_handles_sequential_connections` | 同一个 `FlowClient` 连续被动接收两次（alice→bob 两次） |
//! | `accept_incoming_answers_l3_relay_token` | 被动接收 L3：`relay_token` → `/relay` 双向收发 |
//! | `accept_incoming_falls_back_to_l3_after_l2_answer_times_out` | accept 侧 L2 应答超时后继续等待，承接发起方回落发来的 `relay_token` → L3 |
//! | `accept_incoming_reports_last_answer_error_after_timeout` | 应答失败且无后续请求 → `timeout` 后返回最后一次错误（非 `Ok(None)`） |
//! | `forced_offerer_connects_to_smaller_id_acceptor` | 发起方 id 更大（"zoe" > "alex"）：`connect_peer_as_offerer` 强制 offerer + 被控端 `accept_incoming` → L2 成功 |
//! | `forced_offerer_connects_to_smaller_id_acceptor_l3` | 同上，禁用 L2 → L3 `offer_relay_token`（强制 offerer）→ 被控端 `accept_incoming` 配对成功 |
//!
//! 本机没有 STUN（9585/UDP）与 coturn（9586/UDP），因此 L2 用 `RtcConfig::loopback()`
//! 覆盖（同一套 offer/answer 交换与 DataChannel 路径）；默认 `RtcConfig::l2(host)`
//! 的配置构造由单元测试覆盖。L4 见 `tests/l4_mock_turn.rs`（若启用）。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{AttemptOutcome, ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig, FlowError, Message, RelayProto};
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
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)))
}

/// 禁用 L2；L3 超时放宽到 10s。
fn l3_config() -> FlowConfig {
    FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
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
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(500))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    // Bob 的 L2 指向不可达 STUN（TEST-NET 192.0.2.1）：收到 offer 后 accept_offer 的
    // ICE gathering 在 500ms 的 L2 预算内无法完成 → L2 超时 → 落到 L3 acceptor。
    let bob_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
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
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback().with_udp_addrs(["not a socket address".to_owned()]))
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_secs(2))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    let bob_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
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

/// 被动接收 L2：`alice.connect_peer("bob")` 与 `bob.accept_incoming` 并发 → 两边成功；
/// `IncomingConnection.peer_id == "alice"`，层级为 L2 P2p，可双向收发文本/二进制。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_accepts_l2_offer_and_exchanges_messages() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;
    let mut bob = register(addr, "bob", l2_config()).await;

    let (a, incoming) = tokio::join!(
        alice.connect_peer("bob"),
        bob.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("alice connect_peer");
    let incoming = incoming
        .expect("bob accept_incoming")
        .expect("an incoming connection");
    assert_eq!(incoming.peer_id, "alice");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);
    assert!(b.is_rtc() && !b.is_relay());
    assert_eq!(b.transport_label(), "P2P 直连");
    // 被动接收不走四级回落引擎：bob 的 last_report 为 None；alice 仍是正常的 connect 报告。
    assert!(bob.last_report().is_none());
    assert_eq!(
        alice.last_report().and_then(|report| report.final_level),
        Some(Level::P2p)
    );

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 没有任何入站信号：`accept_incoming(300ms)` 等到超时后返回 `Ok(None)`，不产生错误。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_times_out_without_any_signal() {
    let (server, addr) = start_server().await;
    let mut bob = register(addr, "bob", l2_config()).await;

    let started = std::time::Instant::now();
    let incoming = bob
        .accept_incoming(Duration::from_millis(300))
        .await
        .expect("accept_incoming should time out cleanly");
    let elapsed = started.elapsed();
    assert!(incoming.is_none(), "no signal means no connection");
    assert!(
        elapsed >= Duration::from_millis(250),
        "returned too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "should honour the 300ms timeout: {elapsed:?}"
    );
    assert!(bob.last_report().is_none());

    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 无关信令（其它 peer 的聊天 / 迟到 `rtc_answer`、未知 `level` 的 offer、缺 `sdp`
/// 的 offer、以及**不在本端尝试计划内**的 L4 offer）不能误接；它们被忽略并按到达顺序
/// 缓存，之后 `recv_signal` 仍可取回。随后真正的 L2 offer 仍被接受。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_ignores_unrelated_signals_and_caches_them() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;
    let mut carol = register(addr, "carol", l2_config()).await;
    // Bob 的计划只有 L2（force_level(P2p)）：L4 offer 属于「level 不匹配」，必须忽略。
    let mut bob = register(addr, "bob", l2_config().force_level(Level::P2p)).await;

    let unrelated = [
        (
            "carol",
            serde_json::json!({"kind": "chat", "text": "hi bob"}),
        ),
        (
            "carol",
            serde_json::json!({"type": "rtc_answer", "sdp": "v=0"}),
        ),
        (
            "alice",
            serde_json::json!({"type": "rtc_offer", "sdp": "v=0", "level": "bogus"}),
        ),
        ("alice", serde_json::json!({"type": "rtc_offer"})),
        (
            "alice",
            serde_json::json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
        ),
    ];
    for (sender, payload) in &unrelated {
        let client = if *sender == "carol" { &carol } else { &alice };
        client
            .send_signal("bob", payload.clone())
            .await
            .expect("send unrelated signal");
    }

    let (a, incoming) = tokio::join!(
        alice.connect_peer("bob"),
        bob.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("alice connect_peer");
    let incoming = incoming
        .expect("bob accept_incoming")
        .expect("an incoming connection");
    assert_eq!(incoming.peer_id, "alice");
    let mut b = incoming.connection;
    assert_eq!(b.level(), Level::P2p);
    assert_bidirectional_messages(&mut a, &mut b).await;

    // 无关信令没有被丢弃：按到达顺序留在 flow backlog，recv_signal 可逐条取回。
    for (index, (sender, payload)) in unrelated.iter().enumerate() {
        let signal = bob
            .recv_signal_timeout(Duration::from_secs(2))
            .await
            .unwrap_or_else(|error| panic!("cached signal #{index}: {error}"))
            .unwrap_or_else(|| panic!("cached signal #{index} was dropped"));
        assert_eq!(&signal.from, sender, "cached signal #{index}");
        assert_eq!(&signal.data, payload, "cached signal #{index}");
    }

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    carol.close().await.expect("carol signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 同一个 `FlowClient` 连续被动接收两次：每轮 alice `connect_peer` + bob
/// `accept_incoming` 都成功，关闭后下一轮仍然干净（backlog / 信令连接保持可用）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_handles_sequential_connections() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;
    let mut bob = register(addr, "bob", l2_config()).await;

    for round in 1..=2 {
        let (a, incoming) = tokio::join!(
            alice.connect_peer("bob"),
            bob.accept_incoming(Duration::from_secs(10))
        );
        let mut a = a.unwrap_or_else(|error| panic!("round {round} alice connect_peer: {error}"));
        let incoming = incoming
            .unwrap_or_else(|error| panic!("round {round} bob accept_incoming: {error}"))
            .unwrap_or_else(|| panic!("round {round}: no incoming connection"));
        assert_eq!(incoming.peer_id, "alice", "round {round}");
        let mut b = incoming.connection;
        assert_eq!(a.level(), Level::P2p, "round {round}");
        assert_eq!(b.level(), Level::P2p, "round {round}");

        let text = format!("accepted round {round}");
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

/// 被动接收 L3：alice 的 `connect_peer` 经 `pair_via_signal` 发 `relay_token`，bob 的
/// `accept_incoming` 用该 token 连 `/relay` → 双向文本/二进制。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_answers_l3_relay_token() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l3_config()).await;
    let mut bob = register(addr, "bob", l3_config()).await;

    let (a, incoming) = tokio::join!(
        alice.connect_peer("bob"),
        bob.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("alice connect_peer");
    let incoming = incoming
        .expect("bob accept_incoming")
        .expect("an incoming relay connection");
    assert_eq!(incoming.peer_id, "alice");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    assert!(b.is_relay() && !b.is_rtc());
    assert_eq!(b.transport_label(), "TCP 中继");

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// accept 侧 L2 应答失败（answerer 的 STUN 不可达 → 该级超时）时，`accept_incoming`
/// 在剩余 `timeout` 内继续等待，承接发起方回落后发来的 `relay_token` → 两端 L3 成功。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_falls_back_to_l3_after_l2_answer_times_out() {
    let (server, addr) = start_server().await;

    // Alice 的 L2 正常：create_offer → 500ms 等不到 answer → 回落 L3。
    let alice_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(500))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    // Bob 的 L2 指向不可达 STUN（TEST-NET 192.0.2.1）：accept_offer 的 gathering 在
    // 500ms 的 L2 预算内无法完成 → accept 侧该次应答超时 → 继续等下一个入站请求。
    let bob_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::l2("192.0.2.1"))
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_millis(500))
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );

    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let (a, incoming) = tokio::join!(
        alice.connect_peer("bob"),
        bob.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("alice connect_peer");
    let incoming = incoming
        .expect("bob accept_incoming")
        .expect("an incoming connection");
    assert_eq!(incoming.peer_id, "alice");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::TcpRelay, "alice should fall back to L3");
    assert_eq!(
        b.level(),
        Level::TcpRelay,
        "bob should accept the L3 fallback after its L2 answer timed out"
    );
    assert!(a.is_relay() && b.is_relay());

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 收到入站请求但应答失败、且之后没有新的请求：`accept_incoming` 继续等到 `timeout`
/// 后返回**最后一次失败原因**（不是 `Ok(None)`）；发起方按其单级计划失败返回
/// `ConnectFailed`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_reports_last_answer_error_after_timeout() {
    let (server, addr) = start_server().await;

    // Alice 只尝试 L2；Bob 只接受 L2，但 L2 绑定非法 UDP 地址 → 应答立即失败。
    // 时间余量放大：全量 `cargo test --workspace` 并行时调度可能被拖慢，若 Alice 的
    // L2 超时/睡醒时刻与 Bob 的 accept 截止太接近，Bob 可能一个候选都没看到（Ok(None)）。
    let alice_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            ConnectConfig::new()
                .force(Level::P2p)
                .with_timeout(Level::P2p, Duration::from_millis(800)),
        );
    let bob_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback().with_udp_addrs(["not a socket address".to_owned()]))
        .force_level(Level::P2p);

    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let started = std::time::Instant::now();
    // 先让 bob 进入 accept 等待（否则 300ms 的 alice 单级超时可能在 bob 开始等待前就
    // 失败并关闭信令，bob 看不到任何 offer → 偶发 Ok(None)）。join 两者并发运行。
    let (a, incoming) = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            alice.connect_peer("bob").await
        },
        // Bob 的 accept 超时给足余量：全量并行测试时 CPU 饱和，Alice 的 offer 可能在
        // 数百毫秒后才发出；若 Bob 先超时就会返回 Ok(None)，与本用例要验证的
        // 「收到 offer 但应答失败 → 超时后返回最后错误」不符。
        bob.accept_incoming(Duration::from_secs(8))
    );
    let elapsed = started.elapsed();

    let error = a.expect_err("alice L2-only connect must fail when bob cannot answer");
    assert!(
        error.connect_report().is_some(),
        "alice should get a ConnectFailed report: {error}"
    );
    let error = incoming.expect_err("bob got an offer but could not answer it");
    assert!(
        !matches!(
            error,
            FlowError::Timeout {
                operation: "incoming RTC answer",
                ..
            }
        ),
        "bob's answer failed before its per-level timeout: {error}"
    );
    assert!(
        elapsed >= Duration::from_millis(7000),
        "bob should keep waiting for another request until its accept timeout: {elapsed:?}"
    );

    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 发起方 `device_id` 字典序**更大**（"zoe" > "alex"）时，普通 `connect_peer` 会把 zoe
/// 选成 answerer 而互等；`connect_peer_as_offerer` 强制 zoe 作为 offerer，被控端 alex
/// 的 `accept_incoming` 仍能被动接上（L2）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_offerer_connects_to_smaller_id_acceptor() {
    let (server, addr) = start_server().await;
    let mut zoe = register(addr, "zoe", l2_config()).await;
    let mut alex = register(addr, "alex", l2_config()).await;
    assert!(
        "zoe" > "alex",
        "the forced offerer id must sort after the acceptor id"
    );

    let (a, incoming) = tokio::join!(
        zoe.connect_peer_as_offerer("alex"),
        alex.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("zoe connect_peer_as_offerer");
    let incoming = incoming
        .expect("alex accept_incoming")
        .expect("an incoming connection");
    assert_eq!(incoming.peer_id, "zoe");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);
    // 报告与 connect_peer 一致：L1 失败 → L2 成功。
    let report = zoe.last_report().expect("zoe report");
    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(
        report
            .attempt_for(Level::P2p)
            .map(|attempt| attempt.outcome),
        Some(AttemptOutcome::Succeeded)
    );

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    zoe.close().await.expect("zoe signal close");
    alex.close().await.expect("alex signal close");
    server.shutdown().await;
}

/// 同上但禁用 L2：`connect_peer_as_offerer` 在 L3 也强制 offerer —— 直接
/// `offer_relay_token`（取 token → 发 `relay_token` → 连 `/relay`），alex 的
/// `accept_incoming` 用 token 配对成功（"zoe" > "alex"）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_offerer_connects_to_smaller_id_acceptor_l3() {
    let (server, addr) = start_server().await;
    let mut zoe = register(addr, "zoe", l3_config()).await;
    let mut alex = register(addr, "alex", l3_config()).await;

    let (a, incoming) = tokio::join!(
        zoe.connect_peer_as_offerer("alex"),
        alex.accept_incoming(Duration::from_secs(10))
    );
    let mut a = a.expect("zoe connect_peer_as_offerer");
    let incoming = incoming
        .expect("alex accept_incoming")
        .expect("an incoming relay connection");
    assert_eq!(incoming.peer_id, "zoe");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    assert!(a.is_relay() && b.is_relay());
    assert_eq!(
        zoe.last_report().and_then(|report| report.final_level),
        Some(Level::TcpRelay)
    );

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    zoe.close().await.expect("zoe signal close");
    alex.close().await.expect("alex signal close");
    server.shutdown().await;
}
