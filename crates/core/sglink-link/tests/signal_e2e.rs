// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end tests for the `/ws` signaling client and the relay-token
//! exchange against a real `sglink-server` listener on an ephemeral port.

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::json;
use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_link::{
    LinkError, LookupResult, RegisterAck, RelayClient, RelayConnection, RelayTokenOffer, Signal,
    SignalAck, SignalClient, UnregisterAck, pair_via_signal,
};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

const RECV_TIMEOUT: Duration = Duration::from_secs(5);
const TEST_TTL: Duration = Duration::from_secs(10);
const TEST_PAIR_TIMEOUT: Duration = Duration::from_secs(5);

fn test_config(token_ttl: Duration, pair_timeout: Duration) -> ServerConfig {
    ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        bind_admin: "127.0.0.1:0".parse().expect("valid bind address"),
        bind_web: "127.0.0.1:0".parse().expect("valid bind address"),
        relay_token_ttl: token_ttl,
        relay_pair_timeout: pair_timeout,
    }
}

async fn start_server() -> RunningServer {
    // `start_with` keeps the v2 SQLite state in memory and ignores process-wide
    // `SGLINK_*` environment variables, so tests stay hermetic.
    let options = ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    };
    RunningServer::start_with(test_config(TEST_TTL, TEST_PAIR_TIMEOUT), options)
        .await
        .expect("start sglink-server on an ephemeral port")
}

fn signal_addr(server: &RunningServer) -> SocketAddr {
    server.signal_addr().expect("signal listener is bound")
}

async fn connect(addr: SocketAddr) -> SignalClient {
    SignalClient::connect(addr.to_string())
        .await
        .expect("connect signaling client")
}

async fn recv_signal(client: &mut SignalClient, label: &str) -> Signal {
    tokio::time::timeout(RECV_TIMEOUT, client.recv_signal())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a signal on {label}"))
        .unwrap_or_else(|error| panic!("recv_signal on {label} failed: {error}"))
        .unwrap_or_else(|| panic!("{label} observed an unexpected close before a signal arrived"))
}

async fn recv_message(connection: &mut RelayConnection, label: &str) -> Option<LinkMessage> {
    tokio::time::timeout(RECV_TIMEOUT, connection.recv_message())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a LinkMessage on {label}"))
        .unwrap_or_else(|error| panic!("recv_message on {label} failed: {error}"))
}

/// A realistic H.264 Annex-B keyframe: SPS + PPS + IDR header followed by a
/// 32 KiB payload with every byte value represented.
fn h264_media_packet() -> MediaPacket {
    let mut payload = vec![
        0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x1f, // SPS
        0x00, 0x00, 0x00, 0x01, 0x68, 0xee, 0x3c, 0x80, // PPS
        0x00, 0x00, 0x00, 0x01, 0x65, // IDR slice header
    ];
    payload.extend((0..32 * 1024).map(|index| (index % 251) as u8));
    MediaPacket {
        codec: 1,
        flags: 0b1,
        width: 1920,
        height: 1080,
        pts_ms: 1_767_000_000_123,
        payload,
    }
}

async fn close_and_drain(connection: &mut RelayConnection, peer: &mut RelayConnection) {
    connection.close().await.expect("close the first side");
    let end = tokio::time::timeout(RECV_TIMEOUT, peer.recv_message())
        .await
        .expect("timeout waiting for the peer to observe Close")
        .expect("recv_message after close failed");
    assert!(end.is_none(), "peer must observe a clean end of stream");
    assert!(peer.is_closed());
}

async fn assert_media_and_input_flow(conn_a: &mut RelayConnection, conn_b: &mut RelayConnection) {
    let media = LinkMessage::Media(h264_media_packet());
    conn_a.send_message(&media).await.expect("A send Media");
    let received = recv_message(conn_b, "B").await.expect("B receives Media");
    assert_eq!(received, media);
    match received {
        LinkMessage::Media(packet) => {
            assert_eq!(packet.codec, 1);
            assert_eq!(packet.width, 1920);
            assert_eq!(packet.height, 1080);
            assert_eq!(packet.pts_ms, 1_767_000_000_123);
            assert!(packet.is_keyframe());
            assert_eq!(packet.payload.len(), 32 * 1024 + 21);
        }
        other => panic!("expected Media, got {other:?}"),
    }

    let input = LinkMessage::Input(InputEvent::Swipe {
        from_x: 0.25,
        from_y: 0.75,
        to_x: 0.5,
        to_y: 0.5,
        duration_ms: 120,
    });
    conn_b.send_message(&input).await.expect("B send Input");
    let received = recv_message(conn_a, "A").await.expect("A receives Input");
    assert_eq!(received, input);
}

// ---------------------------------------------------------------------------
// Signaling: register / lookup / signal / unregister / close
// ---------------------------------------------------------------------------

#[tokio::test]
async fn signal_register_lookup_and_bidirectional_forwarding() {
    let server = start_server().await;
    let addr = signal_addr(&server);

    // Both endpoint spellings accepted: a full `ws://host:port/ws` URL and plain
    // `host:port` (the client always opens `/ws` and strips an input `/ws`).
    let mut alice = SignalClient::connect(format!("ws://{addr}/ws"))
        .await
        .expect("connect alice via a full ws://host:port/ws URL");
    let mut bob = SignalClient::from_addr(addr)
        .open()
        .await
        .expect("connect bob via host:port endpoint");
    assert_eq!(alice.endpoint(), addr.to_string());
    assert_eq!(bob.endpoint(), addr.to_string());
    assert!(alice.is_connected());
    assert!(!alice.is_closed());
    assert_eq!(alice.registered_device(), None);

    // register → ack
    let ack = alice.register("alice").await.expect("register alice");
    assert_eq!(
        ack,
        RegisterAck {
            device_id: "alice".to_string(),
            connections: 1,
        }
    );
    assert_eq!(alice.registered_device(), Some("alice"));
    let ack = bob.register("bob").await.expect("register bob");
    assert_eq!(
        ack,
        RegisterAck {
            device_id: "bob".to_string(),
            connections: 1,
        }
    );

    // lookup an online device → typed result
    let found = alice.lookup("bob").await.expect("lookup bob");
    assert_eq!(
        found,
        LookupResult {
            device_id: "bob".to_string(),
            online: true,
            connections: 1,
        }
    );
    assert!(found.is_online());

    // A → B: arbitrary nested JSON data is forwarded verbatim with `from` set.
    let offer = json!({"kind": "offer", "sdp": "v=0\r\n", "nested": {"seq": 7}});
    let ack = alice
        .send_signal("bob", offer.clone())
        .await
        .expect("A send signal");
    assert_eq!(
        ack,
        SignalAck {
            to: "bob".to_string(),
            delivered: 1,
        }
    );
    let forwarded = recv_signal(&mut bob, "bob").await;
    assert_eq!(
        forwarded,
        Signal {
            from: "alice".to_string(),
            to: "bob".to_string(),
            data: offer,
        }
    );

    // B → A: reverse direction with a different payload type.
    let answer = json!({"kind": "answer", "sdp": "v=0\r\n"});
    let ack = bob
        .send_signal("alice", answer.clone())
        .await
        .expect("B send signal");
    assert_eq!(ack.delivered, 1);
    let forwarded = recv_signal(&mut alice, "alice").await;
    assert_eq!(forwarded.from, "bob");
    assert_eq!(forwarded.to, "alice");
    assert_eq!(forwarded.data, answer);

    // No pending signal: the caller-facing timeout fires cleanly.
    let error = alice
        .recv_signal_timeout(Duration::from_millis(80))
        .await
        .expect_err("idle recv must time out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "signal recv",
                elapsed,
            } if elapsed == Duration::from_millis(80)
        ),
        "unexpected error: {error:?}"
    );

    // unregister → ack, then lookup/signal report the device as gone and the
    // now-unregistered connection can no longer send.
    let unregistered = alice.unregister().await.expect("unregister alice");
    assert_eq!(
        unregistered,
        UnregisterAck {
            device_id: "alice".to_string(),
        }
    );
    assert_eq!(alice.registered_device(), None);
    let error = bob
        .lookup("alice")
        .await
        .expect_err("alice is offline after unregister");
    assert_eq!(error.signal_code(), Some("device_not_found"), "{error:?}");
    let error = bob
        .send_signal("alice", json!({"kind": "ping"}))
        .await
        .expect_err("signal to an offline device must fail");
    assert_eq!(error.signal_code(), Some("device_offline"), "{error:?}");
    let error = alice
        .send_signal("bob", json!({"kind": "ping"}))
        .await
        .expect_err("unregistered connection must not send");
    assert_eq!(error.signal_code(), Some("not_registered"), "{error:?}");

    // The same connection can register again after unregistering.
    alice.register("alice").await.expect("re-register alice");
    assert!(alice.lookup("bob").await.expect("lookup bob").online);

    // Local close is idempotent, blocks further sends and ends recv with None;
    // the server drops the registration and the peer observes device_not_found.
    alice.close().await.expect("close alice");
    assert!(alice.is_closed());
    assert!(!alice.is_connected());
    assert!(matches!(
        alice.send_signal("bob", json!({})).await,
        Err(LinkError::SignalClosed)
    ));
    assert!(matches!(alice.recv_signal().await, Ok(None)));
    alice.close().await.expect("close is idempotent");

    let deadline = tokio::time::Instant::now() + RECV_TIMEOUT;
    loop {
        match bob.lookup("alice").await {
            Err(error) if error.signal_code() == Some("device_not_found") => break,
            Ok(result) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "alice stayed online after close: {result:?}"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(other) => panic!("unexpected lookup error after close: {other}"),
        }
    }

    bob.close().await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn signal_errors_for_unregistered_offline_and_invalid_requests() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice = connect(addr).await;
    let mut bob = connect(addr).await;

    // Before register: lookup is allowed, signal/unregister are not.
    let error = alice
        .send_signal("bob", json!({"kind": "hello"}))
        .await
        .expect_err("signal before register must fail");
    assert_eq!(error.signal_code(), Some("not_registered"), "{error:?}");
    let error = alice
        .unregister()
        .await
        .expect_err("unregister before register must fail");
    assert_eq!(error.signal_code(), Some("not_registered"), "{error:?}");
    let error = alice
        .lookup("ghost")
        .await
        .expect_err("lookup of a missing device must fail");
    assert_eq!(error.signal_code(), Some("device_not_found"), "{error:?}");
    assert_eq!(alice.registered_device(), None);

    // Invalid device ids are rejected without changing the registration state.
    for bad in ["", "has space", "x".repeat(129).as_str()] {
        let error = alice
            .register(bad)
            .await
            .expect_err("invalid device id must be rejected");
        assert_eq!(error.signal_code(), Some("invalid_request"), "{error:?}");
        assert_eq!(alice.registered_device(), None);
    }

    let ack = alice.register("alice").await.expect("register alice");
    assert_eq!(ack.connections, 1);
    bob.register("bob").await.expect("register bob");

    // Duplicate register on the same connection is idempotent.
    let ack = alice
        .register("alice")
        .await
        .expect("duplicate register is idempotent");
    assert_eq!(
        ack,
        RegisterAck {
            device_id: "alice".to_string(),
            connections: 1,
        }
    );
    assert_eq!(
        bob.lookup("alice").await.expect("lookup alice").connections,
        1
    );

    // Signal targets: offline device → device_offline; malformed id →
    // invalid_request.
    let error = alice
        .send_signal("ghost", json!({"kind": "x"}))
        .await
        .expect_err("signal to an offline target must fail");
    assert_eq!(error.signal_code(), Some("device_offline"), "{error:?}");
    let error = alice
        .send_signal("bad id", json!({"kind": "x"}))
        .await
        .expect_err("invalid target id must fail");
    assert_eq!(error.signal_code(), Some("invalid_request"), "{error:?}");

    // Unregistering another device id is rejected and leaves the registration.
    let error = alice
        .unregister_device("bob")
        .await
        .expect_err("mismatched unregister must fail");
    assert_eq!(error.signal_code(), Some("not_registered"), "{error:?}");
    assert_eq!(alice.registered_device(), Some("alice"));
    assert!(
        bob.lookup("alice")
            .await
            .expect("alice still online")
            .online
    );

    // Registering a different id on the same connection moves the registration.
    let ack = bob
        .register("alice2")
        .await
        .expect("switch the connection to alice2");
    assert_eq!(ack.device_id, "alice2");
    assert_eq!(ack.connections, 1);
    assert_eq!(bob.registered_device(), Some("alice2"));
    let error = alice
        .lookup("bob")
        .await
        .expect_err("old id must be offline after the switch");
    assert_eq!(error.signal_code(), Some("device_not_found"), "{error:?}");
    assert_eq!(
        alice
            .lookup("alice2")
            .await
            .expect("new id online")
            .connections,
        1
    );

    // Signals are stamped with the connection's current device id.
    bob.send_signal("alice", json!({"kind": "from-alice2"}))
        .await
        .expect("send as the switched device id");
    let signal = recv_signal(&mut alice, "alice").await;
    assert_eq!(signal.from, "alice2");

    // Unregister by explicit matching device id.
    let ack = bob
        .unregister_device("alice2")
        .await
        .expect("unregister the current device id");
    assert_eq!(ack.device_id, "alice2");
    assert_eq!(bob.registered_device(), None);
    let error = bob
        .unregister()
        .await
        .expect_err("second unregister must fail");
    assert_eq!(error.signal_code(), Some("not_registered"), "{error:?}");

    alice.close().await.expect("close alice");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn signal_fans_out_to_every_connection_of_a_device() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice_one = connect(addr).await;
    let mut alice_two = connect(addr).await;
    let mut bob = connect(addr).await;

    assert_eq!(
        alice_one
            .register("alice")
            .await
            .expect("register alice #1")
            .connections,
        1
    );
    assert_eq!(
        alice_two
            .register("alice")
            .await
            .expect("register alice #2")
            .connections,
        2
    );
    bob.register("bob").await.expect("register bob");
    assert_eq!(
        bob.lookup("alice").await.expect("lookup alice"),
        LookupResult {
            device_id: "alice".to_string(),
            online: true,
            connections: 2,
        }
    );

    // A signal to a multi-connection device is delivered to every connection.
    let ack = bob
        .send_signal("alice", json!({"n": 1}))
        .await
        .expect("signal fan-out");
    assert_eq!(
        ack,
        SignalAck {
            to: "alice".to_string(),
            delivered: 2,
        }
    );
    for (client, label) in [
        (&mut alice_one, "alice connection #1"),
        (&mut alice_two, "alice connection #2"),
    ] {
        let signal = recv_signal(client, label).await;
        assert_eq!(
            signal,
            Signal {
                from: "bob".to_string(),
                to: "alice".to_string(),
                data: json!({"n": 1}),
            }
        );
    }

    // Unregistering one connection keeps the device online with one left.
    alice_one.unregister().await.expect("unregister alice #1");
    assert_eq!(
        bob.lookup("alice").await.expect("lookup alice").connections,
        1
    );
    let ack = bob
        .send_signal("alice", json!({"n": 2}))
        .await
        .expect("signal after one unregister");
    assert_eq!(ack.delivered, 1);
    let signal = recv_signal(&mut alice_two, "alice connection #2").await;
    assert_eq!(signal.data, json!({"n": 2}));

    // The unregistered connection must not receive the next signal.
    let error = alice_one
        .recv_signal_timeout(Duration::from_millis(120))
        .await
        .expect_err("unregistered connection must not receive the fan-out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "signal recv",
                ..
            }
        ),
        "unexpected error: {error:?}"
    );

    // The last connection unregisters → device offline.
    alice_two.unregister().await.expect("unregister alice #2");
    let error = bob
        .lookup("alice")
        .await
        .expect_err("device must be offline when the last connection leaves");
    assert_eq!(error.signal_code(), Some("device_not_found"), "{error:?}");

    alice_one.close().await.expect("close alice #1");
    alice_two.close().await.expect("close alice #2");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Relay token over signaling → paired /relay → LinkMessage exchange
// ---------------------------------------------------------------------------

#[tokio::test]
async fn relay_token_signal_pairs_relay_and_exchanges_media_input() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice = connect(addr).await;
    let mut bob = connect(addr).await;
    alice.register("alice").await.expect("register alice");
    bob.register("bob").await.expect("register bob");
    assert!(alice.lookup("bob").await.expect("lookup bob").online);

    let relay_a = RelayClient::from_addr(addr).with_device_id("alice");
    let relay_b = RelayClient::from_addr(addr);

    // A requests the token (device_id is echoed) and sends the documented
    // `{"type":"relay_token","token":...}` JSON as signal data.
    let token = relay_a.request_token().await.expect("request relay token");
    assert_eq!(token.device_id.as_deref(), Some("alice"));
    let offer = RelayTokenOffer::from_token(&token);
    let data = serde_json::to_value(&offer).expect("encode relay token offer");
    assert_eq!(data["type"], json!("relay_token"));
    assert_eq!(data["token"], json!(token.token));
    assert_eq!(data["relay_path"], json!(token.relay_path));
    assert_eq!(data["device_id"], json!("alice"));
    let ack = alice
        .send_signal("bob", data)
        .await
        .expect("signal the relay token to bob");
    assert_eq!(ack.delivered, 1);

    // B receives the raw signal and parses the token out of `data`.
    let signal = recv_signal(&mut bob, "bob").await;
    assert_eq!(signal.from, "alice");
    assert_eq!(signal.to, "bob");
    assert_eq!(signal.data["type"], json!("relay_token"));
    let parsed = RelayTokenOffer::parse(&signal.data).expect("data is a relay_token offer");
    assert_eq!(parsed.kind, RelayTokenOffer::KIND);
    assert_eq!(parsed.token, token.token);
    assert_eq!(
        parsed.relay_path.as_deref(),
        Some(token.relay_path.as_str())
    );
    assert_eq!(parsed.expires_in_secs, Some(TEST_TTL.as_secs()));
    assert_eq!(parsed.pair_timeout_secs, Some(TEST_PAIR_TIMEOUT.as_secs()));

    // Both sides open /relay with the same single-use token.
    let mut conn_a = relay_a
        .connect_with_token(&parsed.token)
        .await
        .expect("A connect /relay");
    let mut conn_b = relay_b
        .connect_with_token(&parsed.token)
        .await
        .expect("B connect /relay");

    assert_media_and_input_flow(&mut conn_a, &mut conn_b).await;
    close_and_drain(&mut conn_a, &mut conn_b).await;

    alice.close().await.expect("close alice");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn relay_token_offer_and_accept_helpers_pair_and_exchange_media_input() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice = connect(addr).await;
    let mut bob = connect(addr).await;
    alice.register("alice").await.expect("register alice");
    bob.register("bob").await.expect("register bob");
    assert!(bob.lookup("alice").await.expect("lookup alice").online);

    let relay_a = RelayClient::from_addr(addr).with_device_id("alice");
    let relay_b = RelayClient::from_addr(addr);

    // Offer and accept run concurrently: A gets a token, signals it, and opens
    // /relay; B waits for the offer and opens /relay with the same token.
    let (offered, accepted) = tokio::join!(
        alice.offer_relay_token(&relay_a, "bob"),
        bob.accept_relay_token(&relay_b, "alice"),
    );
    let mut conn_a = offered.expect("offer side returns a paired RelayConnection");
    let mut conn_b = accepted.expect("accept side returns a paired RelayConnection");
    assert!(
        conn_a.token().is_none(),
        "connect_with_token does not retain token"
    );
    assert!(conn_b.token().is_none());

    assert_media_and_input_flow(&mut conn_a, &mut conn_b).await;
    close_and_drain(&mut conn_a, &mut conn_b).await;

    // The signal channel itself is still usable after the relay exchange.
    alice
        .send_signal("bob", json!({"kind": "after-relay"}))
        .await
        .expect("signal after pairing");
    let signal = recv_signal(&mut bob, "bob").await;
    assert_eq!(signal.from, "alice");
    assert_eq!(signal.data, json!({"kind": "after-relay"}));

    alice.close().await.expect("close alice");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn pair_via_signal_auto_elects_offerer_and_preserves_other_signals() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice = connect(addr).await;
    let mut bob = connect(addr).await;
    alice.register("alice").await.expect("register alice");
    bob.register("bob").await.expect("register bob");
    let relay_a = RelayClient::from_addr(addr);
    let relay_b = RelayClient::from_addr(addr);

    // `pair_via_signal` needs a registered device id and a distinct peer.
    let mut unregistered = connect(addr).await;
    let error = pair_via_signal(&mut unregistered, &relay_a, "alice")
        .await
        .expect_err("unregistered client must not pair");
    assert!(
        matches!(error, LinkError::SignalProtocol(_)),
        "unexpected error: {error:?}"
    );
    let error = pair_via_signal(&mut alice, &relay_a, "alice")
        .await
        .expect_err("self pairing must fail");
    assert!(
        matches!(error, LinkError::SignalProtocol(_)),
        "unexpected error: {error:?}"
    );

    // Send an ordinary signal before pairing: the accept side must not lose it.
    let chat = json!({"kind": "chat", "text": "hello before token"});
    alice
        .send_signal("bob", chat.clone())
        .await
        .expect("chat signal before pairing");

    // "alice" < "bob" → alice offers (requests + signals the token), bob accepts.
    let (offered, accepted) = tokio::join!(
        pair_via_signal(&mut alice, &relay_a, "bob"),
        pair_via_signal(&mut bob, &relay_b, "alice"),
    );
    let mut conn_a = offered.expect("alice (offerer) pairs");
    let mut conn_b = accepted.expect("bob (acceptor) pairs");

    // The chat signal skipped while waiting for the relay-token offer is still
    // queued on bob's client.
    let preserved = recv_signal(&mut bob, "bob").await;
    assert_eq!(
        preserved,
        Signal {
            from: "alice".to_string(),
            to: "bob".to_string(),
            data: chat,
        }
    );

    assert_media_and_input_flow(&mut conn_a, &mut conn_b).await;
    close_and_drain(&mut conn_a, &mut conn_b).await;

    drop(unregistered);
    alice.close().await.expect("close alice");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}

#[tokio::test]
async fn accept_relay_token_times_out_without_an_offer() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut bob = SignalClient::from_addr(addr)
        .with_pair_timeout(Duration::from_millis(150))
        .open()
        .await
        .expect("connect bob");
    bob.register("bob").await.expect("register bob");
    let relay_b = RelayClient::from_addr(addr);

    let started = tokio::time::Instant::now();
    let error = bob
        .accept_relay_token(&relay_b, "alice")
        .await
        .expect_err("accept without a peer offer must time out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "relay token exchange",
                elapsed,
            } if elapsed == Duration::from_millis(150)
        ),
        "unexpected error: {error:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(150));

    // The timed-out wait does not wedge the signaling client.
    assert!(
        bob.lookup("bob")
            .await
            .expect("lookup after timeout")
            .online
    );

    // Offering to an offline peer fails fast with the server's device_offline.
    let error = bob
        .offer_relay_token(&relay_b, "ghost")
        .await
        .expect_err("offer to an offline peer must fail");
    assert_eq!(error.signal_code(), Some("device_offline"), "{error:?}");
    assert_eq!(bob.registered_device(), Some("bob"));

    bob.close().await.expect("close bob");
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Connection errors, endpoint parsing, heartbeat
// ---------------------------------------------------------------------------

#[tokio::test]
async fn connect_reports_unreachable_server_and_validates_endpoint() {
    let parsed = SignalClient::new("http://127.0.0.1:9585/").expect("http base accepted");
    assert_eq!(parsed.endpoint(), "127.0.0.1:9585");
    let parsed = SignalClient::new("ws://signal.example.com:9585").expect("ws base accepted");
    assert_eq!(parsed.endpoint(), "signal.example.com:9585");
    let parsed =
        SignalClient::new("ws://signal.example.com:9585/ws").expect("full /ws URL accepted");
    assert_eq!(parsed.endpoint(), "signal.example.com:9585");
    let parsed = SignalClient::new("127.0.0.1:9585").expect("host:port accepted");
    assert_eq!(parsed.endpoint(), "127.0.0.1:9585");
    for tls in [
        "wss://signal.example.com:9585",
        "https://signal.example.com:9585",
        "wss://signal.example.com:9585/ws",
    ] {
        let parsed = SignalClient::new(tls).unwrap_or_else(|error| panic!("{tls:?}: {error}"));
        assert_eq!(parsed.endpoint(), "wss://signal.example.com:9585");
        assert!(parsed.is_tls(), "{tls:?}");
    }
    for bad in [
        "signal.example.com",
        "http://127.0.0.1:9585/path",
        "wss://signal.example.com:9585/relay",
        "ws://signal.example.com:9585/ws/extra",
        "ws://signal.example.com:9585/relay",
        "ftp://signal.example.com:9585",
    ] {
        assert!(SignalClient::new(bad).is_err(), "{bad:?} must be rejected");
    }

    // A port that was just closed: TCP connect is refused immediately.
    let closed_addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let addr = listener.local_addr().expect("local address");
        drop(listener);
        addr
    };
    let error = SignalClient::connect(closed_addr.to_string())
        .await
        .expect_err("connect to a closed port must fail");
    assert!(
        matches!(error, LinkError::WebSocket(_)),
        "unexpected error: {error:?}"
    );

    // A listener that never accepts: the client-side connect timeout fires.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind silent listener");
    let silent_addr = silent.local_addr().expect("local address");
    let error = tokio::time::timeout(
        RECV_TIMEOUT,
        SignalClient::from_addr(silent_addr)
            .with_connect_timeout(Duration::from_millis(120))
            .open(),
    )
    .await
    .expect("outer timeout")
    .expect_err("WS upgrade must time out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "signal websocket connect",
                elapsed,
            } if elapsed == Duration::from_millis(120)
        ),
        "unexpected error: {error:?}"
    );
    drop(silent);
}

#[tokio::test]
async fn heartbeat_and_ping_keep_idle_signaling_usable() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let mut alice = SignalClient::from_addr(addr)
        .with_heartbeat_interval(Duration::from_millis(20))
        .open()
        .await
        .expect("connect with heartbeat");
    let mut bob = connect(addr).await;
    alice.register("alice").await.expect("register alice");
    bob.register("bob").await.expect("register bob");

    // Let several heartbeat Pings go out while the connection is idle.
    tokio::time::sleep(Duration::from_millis(90)).await;
    alice
        .ping()
        .await
        .expect("explicit ping on a heartbeat connection");
    assert!(
        alice
            .lookup("bob")
            .await
            .expect("lookup after pings")
            .online
    );

    alice
        .send_signal("bob", json!({"kind": "after-heartbeat"}))
        .await
        .expect("signal after pings");
    let signal = recv_signal(&mut bob, "bob").await;
    assert_eq!(signal.data, json!({"kind": "after-heartbeat"}));

    alice.close().await.expect("close alice");
    bob.close().await.expect("close bob");
    server.shutdown().await;
}
