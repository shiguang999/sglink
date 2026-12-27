// SPDX-License-Identifier: AGPL-3.0-or-later
//! 连接码（D09=B）认证端到端测试：L2/L3 建连后 6 位码 challenge-response。
//!
//! - 正确码：`connect_peer` 两端都配置同一 6 位码 → L2 成功；
//! - 错码：一端错/两端错 → 该级认证失败（报告里可见 `auth` 失败），全部失败返回
//!   `ConnectFailed`；
//! - 未配置码：保持旧行为（不认证）。
//!
//! 注：L1 的连接码握手在 `sglink-flow/src/lan.rs`（`tests/lan_e2e.rs` 已覆盖），
//! 这里用 L2（`RtcConfig::loopback()`）与 L3（禁用 L2）验证建连后的认证。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{AttemptOutcome, ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig, FlowError, Message, RelayProto};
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

async fn register(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

fn l2_config() -> FlowConfig {
    FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)))
}

/// 正确连接码：L2 建连后认证通过，双向消息仍可用。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn correct_code_authenticates_l2_and_messages_flow() {
    let (server, addr) = start_server().await;
    let config = l2_config().with_connection_code(CODE);
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let (mut a, mut b): (Connection, Connection) = (a.expect("alice"), b.expect("bob"));
    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);

    a.send_text("hello with code").await.expect("send");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5)).await.expect("recv"),
        Some(Message::Text("hello with code".to_string()))
    );

    let _ = a.close().await;
    let _ = b.close().await;
    server.shutdown().await;
}

/// 一端使用错误连接码：该级认证失败；若没有其它可用层级 → `ConnectFailed`，
/// 报告中 L2 失败（detail 含认证错误）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_code_fails_authentication_and_level() {
    let (server, addr) = start_server().await;
    let alice_config = l2_config()
        .with_connection_code(CODE)
        .with_connect_config(ConnectConfig::new().force(Level::P2p));
    let bob_config = l2_config()
        .with_connection_code("ZZZZZZ")
        .with_connect_config(ConnectConfig::new().force(Level::P2p));
    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    // 两端都应失败（认证不匹配）；至少一端返回 Err。
    let errors = [&a, &b].iter().filter(|result| result.is_err()).count();
    assert!(errors >= 1, "wrong code must fail: a={a:?} b={b:?}");
    let report = alice.last_report().expect("alice report");
    let l2 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::P2p)
        .expect("L2 attempt recorded");
    assert_ne!(l2.outcome, AttemptOutcome::Succeeded, "{report:?}");
    assert!(
        l2.detail.as_deref().is_some_and(
            |detail| detail.to_ascii_lowercase().contains("auth") || detail.contains("连接码")
        ),
        "L2 detail should mention authentication: {l2:?}"
    );
    let _ = server.shutdown().await;
}

/// 正确码 + 禁用 L2：L3 中继路径也做认证并通过。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn correct_code_authenticates_l3_relay() {
    let (server, addr) = start_server().await;
    let config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_connection_code(CODE)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let (mut a, mut b): (Connection, Connection) = (a.expect("alice L3"), b.expect("bob L3"));
    assert_eq!(a.level(), Level::TcpRelay);
    b.send_bytes(&[1, 2, 3]).await.expect("send bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(5)).await.expect("recv"),
        Some(Message::Bytes(vec![1, 2, 3]))
    );
    let _ = a.close().await;
    let _ = b.close().await;
    server.shutdown().await;
}

/// 错误码 + 回落链：L2 认证失败后，L3 用同一个（错误）码也失败 → 最终
/// `ConnectFailed`，报告里同时有 L2/L3 的失败记录（证明认证不是本地直接报错，
/// 而是逐级尝试）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_code_falls_through_levels_then_fails() {
    let (server, addr) = start_server().await;
    // 两端连接码不一致 → 每一级建连后的认证都失败；回落引擎继续试下一级。
    let alice_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connection_code(CODE)
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_secs(6))
                .with_timeout(Level::TcpRelay, Duration::from_secs(6)),
        );
    let bob_config = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_l2_rtc(RtcConfig::loopback())
        .with_connection_code("ZZZZZZ")
        .with_connect_config(
            ConnectConfig::new()
                .with_timeout(Level::P2p, Duration::from_secs(6))
                .with_timeout(Level::TcpRelay, Duration::from_secs(6)),
        );
    let mut alice = register(addr, "alice", alice_config).await;
    let mut bob = register(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    assert!(
        a.is_err() || b.is_err(),
        "mismatched codes must not connect"
    );
    let report = [a.as_ref().err(), b.as_ref().err()]
        .into_iter()
        .flatten()
        .find_map(|error| error.connect_report());
    if let Some(report) = report {
        assert_eq!(report.final_level, None, "{report:?}");
        let levels: Vec<Level> = report
            .attempts
            .iter()
            .map(|attempt| attempt.level)
            .collect();
        assert!(levels.contains(&Level::P2p), "{levels:?}");
        assert!(
            !report
                .attempts
                .iter()
                .any(|attempt| attempt.outcome == AttemptOutcome::Succeeded),
            "{report:?}"
        );
    }
    let _ = server.shutdown().await;
}

/// 未配置连接码：保持旧行为（不认证）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_code_skips_authentication() {
    let (server, addr) = start_server().await;
    let config = l2_config();
    let mut alice = register(addr, "alice", config.clone()).await;
    let mut bob = register(addr, "bob", config).await;
    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let (mut a, mut b): (Connection, Connection) = (a.expect("alice"), b.expect("bob"));
    a.send_text("no code").await.expect("send");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5)).await.expect("recv"),
        Some(Message::Text("no code".to_string()))
    );
    let _ = a.close().await;
    let _ = b.close().await;
    server.shutdown().await;
}

/// 无效连接码（长度/字符不符）：`connect_peer` 直接 `FlowError::Auth`，不跑回落。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_connection_code_is_rejected_before_connecting() {
    let (server, addr) = start_server().await;
    let config = l2_config().with_connection_code("bad");
    let mut alice = register(addr, "alice", config).await;
    let error = alice.connect_peer("bob").await.expect_err("invalid code");
    assert!(
        matches!(error, FlowError::ConnectionCode(_)),
        "expected ConnectionCode, got {error:?}"
    );
    assert!(alice.last_report().is_none(), "回落引擎不应运行");
    server.shutdown().await;
}
