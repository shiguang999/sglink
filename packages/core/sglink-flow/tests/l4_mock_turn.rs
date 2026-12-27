// SPDX-License-Identifier: AGPL-3.0-or-later
//! **L4 TURN 端到端测试**（mock TURN，非真实 coturn）：
//!
//! `RunningServer`（配置 `turn_secret`）→ 两端 `FlowConfig` 禁用 L2/L3、强制走 L4 →
//! 各自 `POST /api/turn-credentials` 取临时凭据 → `RtcConfig::l4_url(...)`（`Relay`
//! 策略）→ 经 `/ws` signal 交换 SDP（`"level":"turn"`）→ 两个 mock TURN 夹具
//! （offerer / answerer 各一个）转发 UDP → DataChannel 双向文本/二进制。
//!
//! 该测试证明 `sglink-flow` 的 L4 编排、TURN 凭据获取与 Relay 策略可用；**真实
//! coturn 9586/UDP（multiplex-peer 补丁）未验证**（见 README「遗留」）。
//!
//! 另有 `accept_incoming_answers_l4_turn_offer_with_credentials`：被动接收 L4 时
//! answerer 同样先取 `/api/turn-credentials` 凭据再应答 `level:"turn"` 的 offer。
//! 以及 `forced_offerer_connects_to_smaller_id_acceptor_l4`：发起方 id 更大时用
//! `connect_peer_as_offerer` 强制 offerer，被控端 `accept_incoming` 仍能接上（L4）。

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use common::mock_turn::MockTurn;
use sglink_connect::{AttemptOutcome, ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowConfig, Message, RelayProto};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

const TURN_SECRET: &str = "sglink-flow-test-turn-secret";

async fn start_turn_server() -> (RunningServer, SocketAddr) {
    let config = ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    };
    let options = ServerOptions {
        db_path: PathBuf::from(":memory:"),
        turn_secret: Some(TURN_SECRET.to_string()),
        ..Default::default()
    };
    let server = RunningServer::start_with(config, options)
        .await
        .expect("start sglink-server with TURN enabled");
    let addr = server.signal_addr().expect("signal listener bound");
    (server, addr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l4_turn_forced_relay_through_mock_turn() {
    let turn_a = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for alice");
    let turn_b = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for bob");
    let (server, addr) = start_turn_server().await;

    // L4-only：L1 未实现、L2/L3 禁用 → 只有 L4 会成功。
    let base = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .disable(Level::TcpRelay)
                .with_timeout(Level::Turn, Duration::from_secs(20)),
        )
        .with_udp_addrs(["127.0.0.1:0"]);
    let alice_config = base
        .clone()
        .with_turn_url(format!("turn:{}?transport=udp", turn_a.addr()));
    let bob_config = base.with_turn_url(format!("turn:{}?transport=udp", turn_b.addr()));

    let mut alice = Endpoint::new(addr.to_string(), "alice")
        .with_config(alice_config)
        .connect()
        .await
        .expect("alice register");
    let mut bob = Endpoint::new(addr.to_string(), "bob")
        .with_config(bob_config)
        .connect()
        .await
        .expect("bob register");

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice L4 connect");
    let mut b = b.expect("bob L4 connect");

    assert!(
        matches!(a, Connection::Rtc(_)),
        "alice should use L4 RTC: {a:?}"
    );
    assert!(
        matches!(b, Connection::Rtc(_)),
        "bob should use L4 RTC: {b:?}"
    );
    assert_eq!(a.level(), Level::Turn);
    assert_eq!(b.level(), Level::Turn);
    assert_eq!(a.transport_label(), "TURN 中继");
    assert_eq!(b.transport_label(), "TURN 中继");
    assert!(a.is_rtc() && !a.is_relay());

    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::Turn), "{name}");
        assert_eq!(report.attempts.len(), 2, "{name}: {report:?}");
        assert_eq!(report.attempts[0].level, Level::LanDirect);
        assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
        assert_eq!(report.attempts[1].level, Level::Turn);
        assert_eq!(report.attempts[1].outcome, AttemptOutcome::Succeeded);
        assert!(report.attempt_for(Level::P2p).is_none(), "{name}");
        assert!(report.attempt_for(Level::TcpRelay).is_none(), "{name}");
    }

    // 凭据来自 POST /api/turn-credentials：username = "<expires>:<device_id>"，
    // password = base64(HMAC-SHA1(secret, username))。
    let alice_creds = alice
        .last_turn_credentials()
        .await
        .expect("alice TURN credentials");
    assert!(
        alice_creds.username.ends_with(":alice"),
        "unexpected alice TURN username: {}",
        alice_creds.username
    );
    assert_eq!(
        alice_creds.password,
        sglink_server::turn_password(TURN_SECRET, &alice_creds.username)
    );
    assert!(alice_creds.expires_at.is_some());
    let bob_creds = bob
        .last_turn_credentials()
        .await
        .expect("bob TURN credentials");
    assert!(
        bob_creds.username.ends_with(":bob"),
        "unexpected bob TURN username: {}",
        bob_creds.username
    );
    assert_ne!(alice_creds.username, bob_creds.username);

    // DataChannel over TURN relay: 双向文本 + 二进制。
    a.send_text("hello via TURN").await.expect("A send text");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv text"),
        Some(Message::Text("hello via TURN".to_string()))
    );
    b.send_text("reply via TURN").await.expect("B send text");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv text"),
        Some(Message::Text("reply via TURN".to_string()))
    );
    let bytes = vec![0u8, 1, 2, 3, 254, 255];
    a.send_bytes(&bytes).await.expect("A send bytes");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv bytes"),
        Some(Message::Bytes(bytes))
    );
    b.send_bytes(&[9, 8, 7]).await.expect("B send bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv bytes"),
        Some(Message::Bytes(vec![9, 8, 7]))
    );

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
    turn_a.shutdown().await;
    turn_b.shutdown().await;
}

/// L4 凭据端点不可用（服务端未配置 `SGLINK_TURN_SECRET`）时，L4 探针失败并给出
/// HTTP 503 的 detail；全部层级失败时返回 `ConnectFailed` 且报告含 L4 失败记录。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l4_reports_turn_disabled_when_server_has_no_secret() {
    // 默认 ServerOptions：turn_secret = None → POST /api/turn-credentials 返回 503。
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
        .expect("start sglink-server without TURN");
    let addr = server.signal_addr().expect("signal listener bound");

    let flow_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .disable(Level::TcpRelay)
                .with_timeout(Level::Turn, Duration::from_secs(5)),
        )
        .with_turn_url("turn:127.0.0.1:1?transport=udp");
    let mut alice = Endpoint::new(addr.to_string(), "alice")
        .with_config(flow_config.clone())
        .connect()
        .await
        .expect("alice register");
    let mut bob = Endpoint::new(addr.to_string(), "bob")
        .with_config(flow_config)
        .connect()
        .await
        .expect("bob register");

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let error_a = a.expect_err("L4 must fail without TURN secret");
    let error_b = b.expect_err("L4 must fail without TURN secret");
    for (name, error) in [("alice", &error_a), ("bob", &error_b)] {
        let report = error
            .connect_report()
            .unwrap_or_else(|| panic!("{name}: expected ConnectFailed report, got {error}"));
        assert_eq!(report.final_level, None, "{name}");
        assert_eq!(report.attempts.len(), 2, "{name}: {report:?}");
        let l4 = report.attempt_for(Level::Turn).expect("L4 attempt");
        assert_eq!(l4.outcome, AttemptOutcome::Failed, "{name}: {report:?}");
        let detail = l4.detail.clone().unwrap_or_default();
        assert!(
            detail.contains("503") && detail.contains("turn_disabled"),
            "{name}: L4 detail should mention HTTP 503 turn_disabled: {detail}"
        );
    }

    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 被动接收 L4：alice `connect_peer("bob")`（L4-only）与 bob `accept_incoming` 并发 →
/// bob 作为 **answerer 也先 `POST /api/turn-credentials` 取凭据**，再经自己的 mock TURN
/// 应答 `level:"turn"` 的 offer → DataChannel 双向文本/二进制。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accept_incoming_answers_l4_turn_offer_with_credentials() {
    let turn_a = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for alice");
    let turn_b = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for bob");
    let (server, addr) = start_turn_server().await;

    let base = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .disable(Level::TcpRelay)
                .with_timeout(Level::Turn, Duration::from_secs(20)),
        )
        .with_udp_addrs(["127.0.0.1:0"]);
    let alice_config = base
        .clone()
        .with_turn_url(format!("turn:{}?transport=udp", turn_a.addr()));
    let bob_config = base.with_turn_url(format!("turn:{}?transport=udp", turn_b.addr()));

    let mut alice = Endpoint::new(addr.to_string(), "alice")
        .with_config(alice_config)
        .connect()
        .await
        .expect("alice register");
    let mut bob = Endpoint::new(addr.to_string(), "bob")
        .with_config(bob_config)
        .connect()
        .await
        .expect("bob register");

    let (a, incoming) = tokio::join!(
        alice.connect_peer("bob"),
        bob.accept_incoming(Duration::from_secs(20))
    );
    let mut a = a.expect("alice L4 connect");
    let incoming = incoming
        .expect("bob accept_incoming")
        .expect("an incoming L4 connection");
    assert_eq!(incoming.peer_id, "alice");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::Turn);
    assert_eq!(b.level(), Level::Turn);
    assert_eq!(b.transport_label(), "TURN 中继");
    assert!(b.is_rtc() && !b.is_relay());

    // L4 answerer 同样取 TURN 凭据：username = "<expires>:bob"。
    let bob_creds = bob
        .last_turn_credentials()
        .await
        .expect("bob (answerer) TURN credentials");
    assert!(
        bob_creds.username.ends_with(":bob"),
        "unexpected bob TURN username: {}",
        bob_creds.username
    );
    assert_eq!(
        bob_creds.password,
        sglink_server::turn_password(TURN_SECRET, &bob_creds.username)
    );

    a.send_text("hello via accepted TURN")
        .await
        .expect("A send text");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv text"),
        Some(Message::Text("hello via accepted TURN".to_string()))
    );
    b.send_text("reply via accepted TURN")
        .await
        .expect("B send text");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv text"),
        Some(Message::Text("reply via accepted TURN".to_string()))
    );
    let bytes = vec![0u8, 1, 2, 3, 254, 255];
    a.send_bytes(&bytes).await.expect("A send bytes");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv bytes"),
        Some(Message::Bytes(bytes))
    );
    b.send_bytes(&[9, 8, 7]).await.expect("B send bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv bytes"),
        Some(Message::Bytes(vec![9, 8, 7]))
    );

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
    turn_a.shutdown().await;
    turn_b.shutdown().await;
}

/// 发起方 id 更大（"zoe" > "alex"）的 L4：`zoe.connect_peer_as_offerer("alex")` 强制
/// offerer（取凭据 → `rtc_offer` + `level:"turn"`），alex 的 `accept_incoming` 作为
/// answerer 也取凭据并应答 → 两个 mock TURN 转发 → DataChannel 双向文本/二进制。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_offerer_connects_to_smaller_id_acceptor_l4() {
    let turn_zoe = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for zoe");
    let turn_alex = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for alex");
    let (server, addr) = start_turn_server().await;

    let base = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .disable(Level::TcpRelay)
                .with_timeout(Level::Turn, Duration::from_secs(20)),
        )
        .with_udp_addrs(["127.0.0.1:0"]);
    let zoe_config = base
        .clone()
        .with_turn_url(format!("turn:{}?transport=udp", turn_zoe.addr()));
    let alex_config = base.with_turn_url(format!("turn:{}?transport=udp", turn_alex.addr()));

    let mut zoe = Endpoint::new(addr.to_string(), "zoe")
        .with_config(zoe_config)
        .connect()
        .await
        .expect("zoe register");
    let mut alex = Endpoint::new(addr.to_string(), "alex")
        .with_config(alex_config)
        .connect()
        .await
        .expect("alex register");
    assert!("zoe" > "alex");

    let (a, incoming) = tokio::join!(
        zoe.connect_peer_as_offerer("alex"),
        alex.accept_incoming(Duration::from_secs(20))
    );
    let mut a = a.expect("zoe L4 forced-offerer connect");
    let incoming = incoming
        .expect("alex accept_incoming")
        .expect("an incoming L4 connection");
    assert_eq!(incoming.peer_id, "zoe");
    let mut b = incoming.connection;

    assert_eq!(a.level(), Level::Turn);
    assert_eq!(b.level(), Level::Turn);
    assert_eq!(
        zoe.last_report().and_then(|report| report.final_level),
        Some(Level::Turn)
    );

    // 两侧都从 /api/turn-credentials 取了各自凭据（answerer 也需要）。
    let alex_creds = alex
        .last_turn_credentials()
        .await
        .expect("alex (answerer) TURN credentials");
    assert!(
        alex_creds.username.ends_with(":alex"),
        "unexpected alex TURN username: {}",
        alex_creds.username
    );
    let zoe_creds = zoe
        .last_turn_credentials()
        .await
        .expect("zoe (offerer) TURN credentials");
    assert!(zoe_creds.username.ends_with(":zoe"));

    a.send_text("hello from forced L4 offerer")
        .await
        .expect("A send text");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv text"),
        Some(Message::Text("hello from forced L4 offerer".to_string()))
    );
    b.send_bytes(&[1, 2, 3, 4]).await.expect("B send bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv bytes"),
        Some(Message::Bytes(vec![1, 2, 3, 4]))
    );

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    zoe.close().await.expect("zoe signal close");
    alex.close().await.expect("alex signal close");
    server.shutdown().await;
    turn_zoe.shutdown().await;
    turn_alex.shutdown().await;
}
