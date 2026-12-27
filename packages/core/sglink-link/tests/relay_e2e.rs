// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end tests for the L3 relay client against a real `sglink-server`
//! listener bound to `127.0.0.1:0` (ephemeral port).

use std::net::SocketAddr;
use std::time::Duration;

use sglink_connect::{AttemptOutcome, ConnectConfig, Level, connect_with};
use sglink_identity::AuthError;
use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_link::{LinkError, RelayClient, RelayConnection, TcpRelayProbe};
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
    start_server_with(TEST_TTL, TEST_PAIR_TIMEOUT).await
}

async fn start_server_with(token_ttl: Duration, pair_timeout: Duration) -> RunningServer {
    // `start_with` keeps the v2 SQLite state in memory and ignores process-wide
    // `SGLINK_*` environment variables, so tests stay hermetic.
    let options = ServerOptions {
        db_path: ":memory:".into(),
        ..ServerOptions::default()
    };
    RunningServer::start_with(test_config(token_ttl, pair_timeout), options)
        .await
        .expect("start sglink-server on an ephemeral port")
}

fn signal_addr(server: &RunningServer) -> SocketAddr {
    server.signal_addr().expect("signal listener is bound")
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

// ---------------------------------------------------------------------------
// Pairing + LinkMessage exchange
// ---------------------------------------------------------------------------

#[tokio::test]
async fn relay_pairs_and_exchanges_media_and_input() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client_a = RelayClient::from_addr(addr);
    let client_b = RelayClient::from_addr(addr);

    // A requests a token and connects with it (`connect()` = token + WS).
    let mut a = client_a.connect().await.expect("A connect()");
    let token = a
        .token()
        .expect("connect() keeps the fetched token metadata")
        .clone();
    assert_eq!(token.token.len(), 32);
    assert!(
        token
            .token
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    );
    assert_eq!(token.relay_path, format!("/relay?token={}", token.token));
    assert_eq!(a.relay_path(), token.relay_path);
    assert_eq!(token.expires_in_secs, 10);
    assert_eq!(token.pair_timeout_secs, 5);
    assert_eq!(token.device_id, None);

    // B uses the same single-use token (shared over signaling in production).
    let mut b = client_b
        .connect_with_token(&token.token)
        .await
        .expect("B connect_with_token");
    assert!(b.token().is_none());

    // A -> B: H.264 Annex-B media frame.
    let media = h264_media_packet();
    let sent_media = LinkMessage::Media(media.clone());
    a.send_message(&sent_media).await.expect("A send Media");
    let received = recv_message(&mut b, "B").await.expect("B receives Media");
    assert_eq!(received, sent_media);
    match received {
        LinkMessage::Media(packet) => {
            assert_eq!(packet.codec, 1);
            assert_eq!(packet.width, 1920);
            assert_eq!(packet.height, 1080);
            assert_eq!(packet.pts_ms, 1_767_000_000_123);
            assert!(packet.is_keyframe());
            assert_eq!(packet.payload, media.payload);
            assert_eq!(packet.payload.len(), 32 * 1024 + 21);
        }
        other => panic!("expected Media, got {other:?}"),
    }

    // B -> A: reverse control input.
    let sent_input = LinkMessage::Input(InputEvent::Swipe {
        from_x: 0.25,
        from_y: 0.75,
        to_x: 0.5,
        to_y: 0.5,
        duration_ms: 120,
    });
    b.send_message(&sent_input).await.expect("B send Input");
    let received = recv_message(&mut a, "A").await.expect("A receives Input");
    assert_eq!(received, sent_input);

    // Closing one side ends the peer's stream cleanly and blocks further sends.
    close_and_drain(&mut a, &mut b).await;
    assert!(a.is_closed());
    assert!(matches!(
        a.send_message(&sent_input).await,
        Err(LinkError::Closed)
    ));
    assert!(matches!(
        b.send_message(&sent_input).await,
        Err(LinkError::Closed)
    ));
    drop((a, b));
    server.shutdown().await;
}

#[tokio::test]
async fn relay_raw_frames_roundtrip_and_reject_malformed_message() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client_a = RelayClient::from_addr(addr);
    let client_b = RelayClient::from_addr(addr);

    let mut a = client_a.connect().await.expect("A connect()");
    let token = a
        .token()
        .expect("connect() keeps the fetched token")
        .token
        .clone();
    let mut b = client_b
        .connect_with_token(&token)
        .await
        .expect("B connect");

    let raw = vec![0x00, 0x01, 0x02, 0xff, 0xfe, 0x80];
    a.send_raw(&raw).await.expect("A send raw binary frame");
    let received = tokio::time::timeout(RECV_TIMEOUT, b.recv_raw())
        .await
        .expect("raw frame timeout")
        .expect("raw recv failed")
        .expect("raw frame present");
    assert_eq!(received, raw);

    // A frame that is not a valid LinkMessage is rejected by the decoder.
    a.send_raw(&[0x7f]).await.expect("A send malformed frame");
    let error = tokio::time::timeout(RECV_TIMEOUT, b.recv_message())
        .await
        .expect("decode timeout")
        .expect_err("malformed frame must fail");
    assert!(
        matches!(error, LinkError::Frame(_)),
        "unexpected error: {error:?}"
    );

    close_and_drain(&mut a, &mut b).await;
    drop((a, b));
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Token errors and timeouts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn relay_reports_invalid_and_missing_tokens() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client = RelayClient::from_addr(addr);

    // Unknown token: the WS upgrade succeeds, then the server sends an error
    // text frame and closes the session.
    let mut connection = client
        .connect_with_token("0123456789abcdef0123456789abcdef")
        .await
        .expect("WS upgrade succeeds for an unknown token");
    let error = tokio::time::timeout(RECV_TIMEOUT, connection.recv_message())
        .await
        .expect("timeout waiting for relay_token_invalid")
        .expect_err("unknown token must be rejected");
    assert_eq!(error.relay_code(), Some("relay_token_invalid"));
    assert!(error.to_string().contains("relay_token_invalid"));
    let end = tokio::time::timeout(RECV_TIMEOUT, connection.recv_message())
        .await
        .expect("timeout waiting for Close")
        .expect("recv after error failed");
    assert!(end.is_none(), "server closes after the error frame");
    drop(connection);

    // Empty token: `/relay` answers HTTP 400 before upgrading.
    let error = client
        .connect_with_token("")
        .await
        .expect_err("empty token must not upgrade");
    assert!(matches!(error, LinkError::WebSocket(_)), "got {error:?}");
    assert!(
        error.to_string().contains("400"),
        "expected HTTP 400, got: {error}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn relay_reports_pair_timeout_and_cancelled_token() {
    let server = start_server_with(TEST_TTL, Duration::from_millis(250)).await;
    let addr = signal_addr(&server);
    let client = RelayClient::from_addr(addr);
    let token = client.request_token().await.expect("request relay token");

    // Only one side connects: the server cancels the token after pair_timeout.
    let mut loner = client
        .connect_with_token(&token.token)
        .await
        .expect("loner connect");
    let error = tokio::time::timeout(RECV_TIMEOUT, loner.recv_message())
        .await
        .expect("timeout waiting for relay_pair_timeout")
        .expect_err("pair timeout must fail the waiting client");
    assert_eq!(error.relay_code(), Some("relay_pair_timeout"));
    let end = tokio::time::timeout(RECV_TIMEOUT, loner.recv_message())
        .await
        .expect("timeout waiting for Close")
        .expect("recv after error failed");
    assert!(end.is_none(), "server closes after the error frame");
    drop(loner);

    // The token is single-use: a late second client sees relay_token_invalid.
    let mut late = client
        .connect_with_token(&token.token)
        .await
        .expect("late WS upgrade");
    let error = tokio::time::timeout(RECV_TIMEOUT, late.recv_message())
        .await
        .expect("timeout waiting for relay_token_invalid")
        .expect_err("cancelled token must be rejected");
    assert_eq!(error.relay_code(), Some("relay_token_invalid"));
    let end = tokio::time::timeout(RECV_TIMEOUT, late.recv_message())
        .await
        .expect("timeout waiting for Close")
        .expect("recv after error failed");
    assert!(end.is_none());
    drop(late);

    server.shutdown().await;
}

#[tokio::test]
async fn relay_reports_expired_token() {
    let server = start_server_with(Duration::from_millis(150), TEST_PAIR_TIMEOUT).await;
    let addr = signal_addr(&server);
    let client = RelayClient::from_addr(addr);
    let token = client.request_token().await.expect("request relay token");

    // Let the token TTL (150 ms) pass before the first client connects.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut expired = client
        .connect_with_token(&token.token)
        .await
        .expect("WS upgrade succeeds for an expired token");
    let error = tokio::time::timeout(RECV_TIMEOUT, expired.recv_message())
        .await
        .expect("timeout waiting for relay_token_expired")
        .expect_err("expired token must be rejected");
    assert_eq!(error.relay_code(), Some("relay_token_expired"));
    let end = tokio::time::timeout(RECV_TIMEOUT, expired.recv_message())
        .await
        .expect("timeout waiting for Close")
        .expect("recv after error failed");
    assert!(end.is_none());
    drop(expired);

    server.shutdown().await;
}

#[tokio::test]
async fn relay_reports_unreachable_server_and_timeouts() {
    // A port that was just closed: TCP connect is refused immediately.
    let closed_addr = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let addr = listener.local_addr().expect("local address");
        drop(listener);
        addr
    };
    let refused = RelayClient::from_addr(closed_addr);
    let error = refused
        .request_token()
        .await
        .expect_err("token request to a closed port must fail");
    assert!(
        matches!(error, LinkError::Http(_)),
        "unexpected error: {error:?}"
    );
    let error = refused
        .connect_with_token("0123456789abcdef0123456789abcdef")
        .await
        .expect_err("WS connect to a closed port must fail");
    assert!(
        matches!(error, LinkError::WebSocket(_)),
        "unexpected error: {error:?}"
    );

    // A listener that never accepts: both configured client-side timeouts fire.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind silent listener");
    let silent_addr = silent.local_addr().expect("local address");
    let stalled = RelayClient::from_addr(silent_addr)
        .with_http_timeout(Duration::from_millis(120))
        .with_connect_timeout(Duration::from_millis(120));
    let error = stalled
        .request_token()
        .await
        .expect_err("token request must time out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "relay token request",
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
    let error = stalled
        .connect_with_token("0123456789abcdef0123456789abcdef")
        .await
        .expect_err("WS connect must time out");
    assert!(
        matches!(
            error,
            LinkError::Timeout {
                operation: "relay websocket connect",
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
    drop(silent);
}

#[tokio::test]
async fn token_request_echoes_device_id_and_validates_endpoint() {
    let server = start_server().await;
    let addr = signal_addr(&server);

    let token = RelayClient::from_addr(addr)
        .with_device_id("alice")
        .request_token()
        .await
        .expect("request token with device_id");
    assert_eq!(token.device_id.as_deref(), Some("alice"));
    assert_eq!(token.expires_in_secs, 10);
    assert_eq!(token.pair_timeout_secs, 5);

    let error = RelayClient::from_addr(addr)
        .with_device_id("bad id")
        .request_token()
        .await
        .expect_err("invalid device_id must be rejected");
    match error {
        LinkError::TokenHttp { status, body } => {
            assert_eq!(status, 400);
            assert!(body.contains("invalid_request"), "body: {body}");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let parsed = RelayClient::new("http://127.0.0.1:9585/").expect("http base accepted");
    assert_eq!(parsed.endpoint(), "127.0.0.1:9585");
    let parsed = RelayClient::new("ws://relay.example.com:9585").expect("ws base accepted");
    assert_eq!(parsed.endpoint(), "relay.example.com:9585");
    for tls in [
        "wss://relay.example.com:9585",
        "https://relay.example.com:9585",
    ] {
        let parsed = RelayClient::new(tls).unwrap_or_else(|error| panic!("{tls:?}: {error}"));
        assert_eq!(parsed.endpoint(), "wss://relay.example.com:9585");
        assert!(parsed.is_tls(), "{tls:?}");
    }
    for bad in [
        "relay.example.com",
        "http://127.0.0.1:9585/path",
        "wss://relay.example.com:9585/relay",
    ] {
        assert!(RelayClient::new(bad).is_err(), "{bad:?} must be rejected");
    }

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Optional connection-code handshake over the relay
// ---------------------------------------------------------------------------

fn hello(role: LinkRole, device_id: &str, name: &str) -> InterconnectHello {
    InterconnectHello::new(role, device_id, name)
}

#[tokio::test]
async fn auth_handshake_succeeds_then_media_flows() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client_a = RelayClient::from_addr(addr);
    let client_b = RelayClient::from_addr(addr);
    let token = client_a.request_token().await.expect("request token");

    let mut a = client_a
        .connect_with_token(&token.token)
        .await
        .expect("connect A");
    let mut b = client_b
        .connect_with_token(&token.token)
        .await
        .expect("connect B");

    let hello_a = hello(LinkRole::Pc, "00112233445566778899aabbccddeeff", "pc");
    let hello_b = hello(LinkRole::Phone, "ffeeddccbbaa99887766554433221100", "phone");

    let (initiator, responder) = tokio::join!(
        a.handshake_initiator_with_code(&hello_a, "ABCDEF"),
        b.handshake_responder_with_code(&hello_b, "ABCDEF"),
    );
    let link_a = initiator.expect("initiator handshake");
    let link_b = responder.expect("responder handshake");
    assert_eq!(link_a.local, LinkRole::Pc);
    assert_eq!(link_a.peer_role, LinkRole::Phone);
    assert_eq!(link_a.peer.device_id, hello_b.device_id);
    assert_eq!(link_b.local, LinkRole::Phone);
    assert_eq!(link_b.peer_role, LinkRole::Pc);
    assert_eq!(link_b.peer.device_id, hello_a.device_id);

    // Auth frames are ordinary LinkMessages: Media continues on the same socket.
    let media = LinkMessage::Media(h264_media_packet());
    a.send_message(&media)
        .await
        .expect("A send Media after auth");
    let received = recv_message(&mut b, "B")
        .await
        .expect("B receives Media after auth");
    assert_eq!(received, media);

    close_and_drain(&mut a, &mut b).await;
    drop((a, b));
    server.shutdown().await;
}

#[tokio::test]
async fn auth_handshake_rejects_wrong_connection_code() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client_a = RelayClient::from_addr(addr);
    let client_b = RelayClient::from_addr(addr);
    let token = client_a.request_token().await.expect("request token");

    let mut a = client_a
        .connect_with_token(&token.token)
        .await
        .expect("connect A");
    let mut b = client_b
        .connect_with_token(&token.token)
        .await
        .expect("connect B");

    let hello_a = hello(LinkRole::Pc, "00112233445566778899aabbccddeeff", "pc");
    let hello_b = hello(LinkRole::Phone, "ffeeddccbbaa99887766554433221100", "phone");

    // The responder owns the real code ("ABCDEF"); the initiator guesses wrong.
    let responder = tokio::spawn(async move {
        let result = b.handshake_responder_with_code(&hello_b, "ABCDEF").await;
        (b, result)
    });
    let error = a
        .handshake_initiator_with_code(&hello_a, "GHJKLM")
        .await
        .expect_err("wrong connection code must fail");
    assert!(
        matches!(error, LinkError::Auth(AuthError::InvalidChallengeProof)),
        "unexpected initiator error: {error:?}"
    );
    // Dropping our socket lets the responder's pending read finish.
    drop(a);
    let (_b, responder_result) = tokio::time::timeout(RECV_TIMEOUT, responder)
        .await
        .expect("responder task timeout")
        .expect("responder task join");
    let error = responder_result.expect_err("responder must not accept an abandoned handshake");
    assert!(
        matches!(error, LinkError::Protocol(_)),
        "unexpected responder error: {error:?}"
    );

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// sglink-connect fallback integration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn connect_with_falls_back_to_tcp_relay_probe() {
    let server = start_server().await;
    let addr = signal_addr(&server);
    let client_a = RelayClient::from_addr(addr);
    let client_b = RelayClient::from_addr(addr);
    let token = client_a
        .request_token()
        .await
        .expect("request shared token")
        .token;

    let probe_a = TcpRelayProbe::new(client_a, &token);
    let probe_b = TcpRelayProbe::new(client_b, &token);
    let config = ConnectConfig::new()
        .with_timeout(Level::LanDirect, Duration::from_millis(100))
        .with_timeout(Level::P2p, Duration::from_millis(100))
        .with_timeout(Level::TcpRelay, Duration::from_secs(5))
        .with_timeout(Level::Turn, Duration::from_millis(100));

    let (report_a, report_b) = tokio::join!(
        connect_with(&probe_a, &config),
        connect_with(&probe_b, &config),
    );
    for report in [&report_a, &report_b] {
        assert_eq!(report.final_level, Some(Level::TcpRelay));
        assert_eq!(report.attempts.len(), 3, "L1, L2 and L3 are attempted");
        assert_eq!(report.attempts[0].level, Level::LanDirect);
        assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
        assert_eq!(report.attempts[1].level, Level::P2p);
        assert_eq!(report.attempts[1].outcome, AttemptOutcome::Failed);
        assert_eq!(report.attempts[2].level, Level::TcpRelay);
        assert_eq!(report.attempts[2].outcome, AttemptOutcome::Succeeded);
    }

    let mut a = probe_a
        .take_connection()
        .await
        .expect("probe A stored a connection");
    let mut b = probe_b
        .take_connection()
        .await
        .expect("probe B stored a connection");
    let message = LinkMessage::Media(h264_media_packet());
    a.send_message(&message)
        .await
        .expect("send Media through the probe connection");
    let received = recv_message(&mut b, "B")
        .await
        .expect("B receives Media through the probe connection");
    assert_eq!(received, message);

    close_and_drain(&mut a, &mut b).await;
    drop((a, b));
    server.shutdown().await;
}
