// SPDX-License-Identifier: AGPL-3.0-or-later
//! TLS end-to-end tests for `sglink-flow`: `Endpoint::new("wss://...")` behind a
//! TLS-terminating proxy (`tests/common/tls_proxy.rs`) with a self-signed CA
//! trusted via `FlowConfig::with_tls_extra_ca`.
//!
//! - L3: wss signaling + https `/api/relay-token` + wss `/relay` relay.
//! - L4: wss signaling + https `/api/turn-credentials` + mock TURN relay.

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use common::mock_turn::MockTurn;
use common::tls_proxy::{TlsProxy, test_pki};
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

async fn assert_bidirectional_messages(a: &mut Connection, b: &mut Connection) {
    a.send_text("hello over TLS").await.expect("A send_text");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv text"),
        Some(Message::Text("hello over TLS".to_string()))
    );
    b.send_text("reply over TLS").await.expect("B send_text");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv text"),
        Some(Message::Text("reply over TLS".to_string()))
    );
    let bytes = vec![0u8, 1, 2, 3, 254, 255];
    a.send_bytes(&bytes).await.expect("A send_bytes");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(10))
            .await
            .expect("B recv bytes"),
        Some(Message::Bytes(bytes))
    );
    b.send_bytes(&[9, 8, 7]).await.expect("B send_bytes");
    assert_eq!(
        a.recv_timeout(Duration::from_secs(10))
            .await
            .expect("A recv bytes"),
        Some(Message::Bytes(vec![9, 8, 7]))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wss_l3_relay_through_tls_proxy() {
    let (server, addr) = start_turn_server().await;
    let pki = test_pki();
    let proxy = TlsProxy::start(addr, &pki).await;
    let endpoint = format!("wss://{}", proxy.addr());

    let base = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_tls_extra_ca(&pki.ca_path)
        .with_connect_config(
            ConnectConfig::new()
                .disable(Level::P2p)
                .disable(Level::Turn)
                .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
        );
    let mut alice = Endpoint::new(&endpoint, "alice")
        .with_config(base.clone())
        .connect()
        .await
        .expect("alice registers over wss");
    let mut bob = Endpoint::new(&endpoint, "bob")
        .with_config(base)
        .connect()
        .await
        .expect("bob registers over wss");
    assert_eq!(alice.server(), endpoint);
    assert_eq!(bob.server(), endpoint);

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice L3 over TLS");
    let mut b = b.expect("bob L3 over TLS");
    assert!(matches!(a, Connection::Relay(_)), "alice: {a:?}");
    assert!(matches!(b, Connection::Relay(_)), "bob: {b:?}");
    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);
    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::TcpRelay), "{name}");
        assert_eq!(
            report
                .attempt_for(Level::TcpRelay)
                .expect("L3 attempt")
                .outcome,
            AttemptOutcome::Succeeded,
            "{name}"
        );
    }

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    proxy.shutdown().await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wss_l4_turn_fetches_https_credentials_through_tls_proxy() {
    let turn_a = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for alice");
    let turn_b = MockTurn::start(TURN_SECRET)
        .await
        .expect("start mock TURN for bob");
    let (server, addr) = start_turn_server().await;
    let pki = test_pki();
    let proxy = TlsProxy::start(addr, &pki).await;
    let endpoint = format!("wss://{}", proxy.addr());

    // L4-only: L1 unimplemented, L2/L3 disabled. The default
    // turn_credentials_url is derived as https://<endpoint>/api/turn-credentials.
    let base = FlowConfig::default()
        .with_relay_proto(RelayProto::Auto)
        .with_tls_extra_ca(&pki.ca_path)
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

    let mut alice = Endpoint::new(&endpoint, "alice")
        .with_config(alice_config)
        .connect()
        .await
        .expect("alice registers over wss");
    let mut bob = Endpoint::new(&endpoint, "bob")
        .with_config(bob_config)
        .connect()
        .await
        .expect("bob registers over wss");

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice L4 over TLS");
    let mut b = b.expect("bob L4 over TLS");
    assert_eq!(a.level(), Level::Turn, "alice: {a:?}");
    assert_eq!(b.level(), Level::Turn, "bob: {b:?}");
    assert_eq!(a.transport_label(), "TURN 中继");
    assert_eq!(b.transport_label(), "TURN 中继");

    // Credentials were fetched with POST https://<proxy>/api/turn-credentials.
    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let credentials = client
            .last_turn_credentials()
            .await
            .unwrap_or_else(|| panic!("{name}: TURN credentials over https"));
        assert!(
            credentials.username.ends_with(&format!(":{name}")),
            "{name}: unexpected username {}",
            credentials.username
        );
        assert_eq!(
            credentials.password,
            sglink_server::turn_password(TURN_SECRET, &credentials.username),
            "{name}"
        );
        let report = client
            .last_report()
            .unwrap_or_else(|| panic!("{name}: report"));
        assert_eq!(report.final_level, Some(Level::Turn), "{name}");
        assert_eq!(
            report.attempt_for(Level::Turn).expect("L4 attempt").outcome,
            AttemptOutcome::Succeeded,
            "{name}"
        );
    }

    assert_bidirectional_messages(&mut a, &mut b).await;

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    proxy.shutdown().await;
    server.shutdown().await;
    turn_a.shutdown().await;
    turn_b.shutdown().await;
}
