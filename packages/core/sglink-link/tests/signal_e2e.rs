// SPDX-License-Identifier: AGPL-3.0-or-later
//! `/ws` 信令客户端与 relay-token 交换的端到端测试，
//! 对接绑定在临时端口上的真实 `sglink-server` 监听。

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
    // `start_with` 把 v2 SQLite 状态保留在内存中，并忽略进程级的
    // `SGLINK_*` 环境变量，因此测试保持自洽（hermetic）。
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

/// 一个贴近真实的 H.264 Annex-B 关键帧：SPS + PPS + IDR 头，后面跟着
/// 32 KiB、覆盖每个字节值的 payload。
fn h264_media_packet() -> MediaPacket {
    let mut payload = vec![
        0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x1f, // SPS
        0x00, 0x00, 0x00, 0x01, 0x68, 0xee, 0x3c, 0x80, // PPS
        0x00, 0x00, 0x00, 0x01, 0x65, // IDR 分片头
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
// 信令：register / lookup / signal / unregister / close
// ---------------------------------------------------------------------------

#[tokio::test]
async fn signal_register_lookup_and_bidirectional_forwarding() {
    let server = start_server().await;
    let addr = signal_addr(&server);

    // 两种端点写法都接受：完整的 `ws://host:port/ws` URL 与纯 `host:port`
    // （客户端总是打开 `/ws`，并去掉输入里的 `/ws`）。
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

    // lookup 在线设备 → 类型化结果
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

    // A → B：任意嵌套 JSON 数据原样转发，`from` 为发送方。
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

    // B → A：反方向，payload 类型不同。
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

    // 没有待处理信令：面向调用方的超时正常触发。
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

    // unregister → ack；随后 lookup/signal 都报告设备已不在，
    // 且这个已注销的连接不能再发送。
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

    // 同一连接可以在注销后再次注册。
    alice.register("alice").await.expect("re-register alice");
    assert!(alice.lookup("bob").await.expect("lookup bob").online);

    // 本地关闭是幂等的，会阻止后续发送，并让 recv 以 None 结束；
    // 服务端会去掉注册，对端观察到 device_not_found。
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

    // register 之前：允许 lookup，不允许 signal/unregister。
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

    // 无效设备 ID 会被拒绝，且不改变注册状态。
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

    // 同一连接重复 register 是幂等的。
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

    // signal 目标：离线设备 → device_offline；格式错误的 ID →
    // invalid_request。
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

    // 注销另一个设备 ID 会被拒绝，且保持原注册不变。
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

    // 在同一连接上注册不同 ID 会迁移注册。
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

    // 信令会带上连接当前的设备 ID。
    bob.send_signal("alice", json!({"kind": "from-alice2"}))
        .await
        .expect("send as the switched device id");
    let signal = recv_signal(&mut alice, "alice").await;
    assert_eq!(signal.from, "alice2");

    // 用显式匹配的设备 ID 注销。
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

    // 发给多连接设备的信令会投递给它的每个连接。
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

    // 注销其中一个连接后，设备仍在线，还剩一个连接。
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

    // 已注销的连接不应再收到下一条信令。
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

    // 最后一个连接注销 → 设备离线。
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
// 经信令的 relay token → 配对 `/relay` → LinkMessage 交换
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

    // A 请求 token（device_id 会回显），并把文档中的
    // `{"type":"relay_token","token":...}` JSON 作为 signal data 发送。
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

    // B 收到原始信令，并从 `data` 中解析出 token。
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

    // 双方用同一个一次性 token 打开 /relay。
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

    // 提供与接受并发进行：A 取到 token、将它发出并打开 /relay；
    // B 等 offer，然后用同一个 token 打开 /relay。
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

    // relay 交换之后，信令通道本身仍然可用。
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

    // `pair_via_signal` 需要已注册的设备 ID 和不同的对端。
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

    // 配对之前发送一条普通信令：接受方不能把它弄丢。
    let chat = json!({"kind": "chat", "text": "hello before token"});
    alice
        .send_signal("bob", chat.clone())
        .await
        .expect("chat signal before pairing");

    // "alice" < "bob" → alice 提供（请求并发出 token），bob 接受。
    let (offered, accepted) = tokio::join!(
        pair_via_signal(&mut alice, &relay_a, "bob"),
        pair_via_signal(&mut bob, &relay_b, "alice"),
    );
    let mut conn_a = offered.expect("alice (offerer) pairs");
    let mut conn_b = accepted.expect("bob (acceptor) pairs");

    // 在等待 relay-token offer 期间被跳过的聊天信令，
    // 仍排在 bob 客户端里。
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

    // 超时的等待不会卡死信令客户端。
    assert!(
        bob.lookup("bob")
            .await
            .expect("lookup after timeout")
            .online
    );

    // 向离线对端提供会快速失败，返回服务端的 device_offline。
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
// 连接错误、端点解析、心跳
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

    // 刚刚关闭的端口：TCP 连接会立即被拒绝。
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

    // 从不 accept 的监听器：客户端连接超时会触发。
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

    // 在连接空闲期间让几次心跳 Ping 发出去。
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
