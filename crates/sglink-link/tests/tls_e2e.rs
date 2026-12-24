// SPDX-License-Identifier: AGPL-3.0-or-later
//! TLS end-to-end tests: a real `sglink-server` behind a TLS-terminating proxy
//! (`tests/support`), reached as `wss://` / `https://` with a self-signed CA
//! trusted through `with_tls_extra_ca` (or `SGLINK_TLS_EXTRA_CA` in
//! `tls_env_e2e.rs`).
//!
//! Covers: `SignalClient` over wss (register / lookup / signal / unregister),
//! `RelayClient` token request over https + `/relay` over wss + paired
//! Media/Input exchange, and negative checks (untrusted CA is rejected).

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::json;
use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_link::{LinkError, RelayClient, SignalClient, pair_via_signal};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use support::{TlsProxy, test_pki};

const RECV_TIMEOUT: Duration = Duration::from_secs(5);
const TEST_TTL: Duration = Duration::from_secs(10);
const TEST_PAIR_TIMEOUT: Duration = Duration::from_secs(5);

fn test_config() -> ServerConfig {
    ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        bind_admin: "127.0.0.1:0".parse().expect("valid bind address"),
        bind_web: "127.0.0.1:0".parse().expect("valid bind address"),
        relay_token_ttl: TEST_TTL,
        relay_pair_timeout: TEST_PAIR_TIMEOUT,
    }
}

async fn start_server() -> RunningServer {
    let options = ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    };
    RunningServer::start_with(test_config(), options)
        .await
        .expect("start sglink-server on an ephemeral port")
}

fn signal_addr(server: &RunningServer) -> SocketAddr {
    server.signal_addr().expect("signal listener is bound")
}

fn media_packet() -> MediaPacket {
    let mut payload = vec![
        0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x1f, // SPS
        0x00, 0x00, 0x00, 0x01, 0x68, 0xee, 0x3c, 0x80, // PPS
        0x00, 0x00, 0x00, 0x01, 0x65, // IDR
    ];
    payload.extend((0..8 * 1024).map(|index| (index % 251) as u8));
    MediaPacket {
        codec: 1,
        flags: 0b1,
        width: 1920,
        height: 1080,
        pts_ms: 1_767_000_000_123,
        payload,
    }
}

async fn recv_message(connection: &mut sglink_link::RelayConnection, label: &str) -> LinkMessage {
    tokio::time::timeout(RECV_TIMEOUT, connection.recv_message())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a LinkMessage on {label}"))
        .unwrap_or_else(|error| panic!("recv_message on {label} failed: {error}"))
        .unwrap_or_else(|| panic!("{label} closed before a message arrived"))
}

#[tokio::test]
async fn wss_signal_and_relay_roundtrip_through_tls_proxy() {
    let server = start_server().await;
    let pki = test_pki();
    let proxy = TlsProxy::start(signal_addr(&server), &pki).await;
    let endpoint = format!("wss://{}", proxy.addr());
    let https_endpoint = format!("https://{}", proxy.addr());

    // wss:// endpoint for alice; https:// endpoint for bob (both select TLS and
    // normalize to wss://host:port for the WebSocket client).
    let mut alice = SignalClient::new(&endpoint)
        .expect("parse wss endpoint")
        .with_tls_extra_ca(&pki.ca_path)
        .open()
        .await
        .expect("alice opens wss signaling");
    let mut bob = SignalClient::new(&https_endpoint)
        .expect("parse https endpoint")
        .with_tls_extra_ca(&pki.ca_path)
        .open()
        .await
        .expect("bob opens wss signaling via https:// endpoint");
    assert_eq!(alice.endpoint(), endpoint);
    assert_eq!(bob.endpoint(), endpoint);
    assert!(alice.is_tls() && bob.is_tls());

    // register / lookup / bidirectional signal over wss.
    alice.register("alice").await.expect("register alice");
    bob.register("bob").await.expect("register bob");
    assert!(alice.lookup("bob").await.expect("lookup bob").is_online());
    alice
        .send_signal("bob", json!({"hello": "wss"}))
        .await
        .expect("alice signal bob");
    let signal = bob
        .recv_signal_timeout(RECV_TIMEOUT)
        .await
        .expect("bob recv timeout")
        .expect("bob recv signal");
    assert_eq!(signal.from, "alice");
    assert_eq!(signal.to, "bob");
    assert_eq!(signal.data, json!({"hello": "wss"}));
    bob.send_signal("alice", json!({"reply": 42}))
        .await
        .expect("bob signal alice");
    let signal = alice
        .recv_signal_timeout(RECV_TIMEOUT)
        .await
        .expect("alice recv timeout")
        .expect("alice recv signal");
    assert_eq!(signal.from, "bob");
    assert_eq!(signal.data, json!({"reply": 42}));

    // Relay: token request goes over https, `/relay` over wss; the token is
    // exchanged through wss signaling by `pair_via_signal`.
    let relay_a = RelayClient::new(&endpoint)
        .expect("parse relay wss endpoint")
        .with_tls_extra_ca(&pki.ca_path);
    let relay_b = RelayClient::new(&https_endpoint)
        .expect("parse relay https endpoint")
        .with_tls_extra_ca(&pki.ca_path);
    assert_eq!(relay_a.endpoint(), endpoint);
    assert!(relay_a.is_tls() && relay_b.is_tls());
    let (a, b) = tokio::join!(
        pair_via_signal(&mut alice, &relay_a, "bob"),
        pair_via_signal(&mut bob, &relay_b, "alice")
    );
    let mut a = a.expect("alice pairs relay over TLS");
    let mut b = b.expect("bob pairs relay over TLS");

    let media = LinkMessage::Media(media_packet());
    a.send_message(&media).await.expect("A send Media");
    assert_eq!(recv_message(&mut b, "B").await, media);
    let input = LinkMessage::Input(InputEvent::Swipe {
        from_x: 0.25,
        from_y: 0.75,
        to_x: 0.5,
        to_y: 0.5,
        duration_ms: 120,
    });
    b.send_message(&input).await.expect("B send Input");
    assert_eq!(recv_message(&mut a, "A").await, input);

    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.unregister().await.expect("unregister alice");
    bob.unregister().await.expect("unregister bob");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");

    proxy.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn tls_rejects_untrusted_ca_for_wss_and_https() {
    let server = start_server().await;
    let pki = test_pki();
    let wrong_pki = test_pki();
    let proxy = TlsProxy::start(signal_addr(&server), &pki).await;
    let endpoint = format!("wss://{}", proxy.addr());

    // wss: the proxy's certificate is signed by `pki`, not `wrong_pki`.
    let error = SignalClient::new(&endpoint)
        .expect("parse wss endpoint")
        .with_tls_extra_ca(&wrong_pki.ca_path)
        .open()
        .await
        .expect_err("untrusted CA must reject the wss connection");
    assert!(matches!(error, LinkError::WebSocket(_)), "got {error:?}");

    // https: token request fails during TLS setup/handshake.
    let relay = RelayClient::new(&endpoint)
        .expect("parse relay endpoint")
        .with_tls_extra_ca(&wrong_pki.ca_path);
    let error = relay
        .request_token()
        .await
        .expect_err("untrusted CA must reject the https token request");
    assert!(matches!(error, LinkError::Tls(_)), "got {error:?}");

    // A missing extra CA file is reported clearly, not silently ignored.
    let missing = RelayClient::new(&endpoint)
        .expect("parse relay endpoint")
        .with_tls_extra_ca("/definitely/not/a/ca.pem");
    let error = missing
        .request_token()
        .await
        .expect_err("missing extra CA file must fail");
    assert!(matches!(error, LinkError::Tls(_)), "got {error:?}");

    // Plaintext behavior is unchanged: the plain listener still works.
    let mut plain = SignalClient::connect(signal_addr(&server).to_string())
        .await
        .expect("plain ws signaling still works");
    plain.register("plain").await.expect("plain register");
    plain.close().await.expect("plain close");

    proxy.shutdown().await;
    server.shutdown().await;
}
