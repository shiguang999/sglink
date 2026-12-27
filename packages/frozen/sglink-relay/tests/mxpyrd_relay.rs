// SPDX-License-Identifier: AGPL-3.0-or-later
//! mxpyrd 裸 TCP 中继的端到端测试（全部走真实 TCP，不用 mock）。
//!
//! 覆盖：register→connect→incoming→accept→paired→relay→relay-ack→字节透传、
//! 未注册/离线、被控端不接单的超时、room busy、ping/pong、status、
//! relay-to/join 跳转、满载上限、并发 3+ 会话、64 KiB 帧上限。

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use sglink_relay::mxpyrd::{self, MxpyrdConfig, MxpyrdRelay, RelayLoad};
use sglink_relay::protocol::{MAX_FRAME, PROTO_VERSION, frame_type};

/// 起一台中继，返回 (relay, 地址)。
fn start_relay(config: MxpyrdConfig) -> (Arc<MxpyrdRelay>, String) {
    let relay = MxpyrdRelay::new(config);
    let address = relay.start("127.0.0.1:0").expect("bind epoll relay");
    (relay, address.to_string())
}

/// 64 个十六进制的房间键（mxpyrd 要求 `len(key) == 64`）。
fn room_key(seed: &str) -> String {
    let mut key = String::new();
    while key.len() < 64 {
        key.push_str(seed);
    }
    key.truncate(64);
    key
}

/// 被控端就绪通知：注册成功后主线程才连 viewer，避免与注册抢跑。
fn ready_channel() -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    std::sync::mpsc::channel()
}

#[test]
fn register_connect_pair_and_relay_bytes() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });
    let key = room_key("a");

    // 被控端注册 + 接单（另起线程，因为 accept 会阻塞到 viewer 到达）。
    let host_address = address.clone();
    let host_key = key.clone();
    let (ready_tx, ready_rx) = ready_channel();
    let host = std::thread::spawn(move || {
        let mut control =
            mxpyrd::register_host(&host_address, &host_key, "inst-1", None).expect("register host");
        ready_tx.send(()).expect("ready");
        let incoming = control.recv().expect("incoming");
        assert_eq!(incoming.t, frame_type::INCOMING);
        let mut session =
            mxpyrd::accept_session(&host_address, &host_key, incoming.sid()).expect("accept");
        // 信令：等到 viewer 要求切中继。
        let relay = session.recv().expect("relay frame");
        assert_eq!(relay.t, frame_type::RELAY);
        session
            .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY_ACK))
            .expect("relay ack");
        session.into_pipe()
    });

    ready_rx.recv().expect("host ready");
    let mut viewer = mxpyrd::connect_viewer(&address, &key, "relay", None).expect("connect");
    // paired 已由 connect_viewer 确认；现在要求切中继。
    viewer
        .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY))
        .expect("send relay");
    let ack = viewer.recv().expect("relay-ack");
    assert_eq!(ack.t, frame_type::RELAY_ACK);
    let mut viewer = viewer.into_pipe();

    let mut host_pipe = host.join().expect("host thread");

    // viewer → host：每个字节值都原样到达。
    let upstream: Vec<u8> = (0..=255).collect();
    viewer.write_all(&upstream).expect("write upstream");
    let mut buffer = vec![0u8; upstream.len()];
    host_pipe.read_exact(&mut buffer).expect("read upstream");
    assert_eq!(buffer, upstream);

    // host → viewer：128 KiB 大块也原样到达。
    let downstream = vec![0xA5u8; 128 * 1024];
    host_pipe.write_all(&downstream).expect("write downstream");
    let mut back = vec![0u8; downstream.len()];
    viewer.read_exact(&mut back).expect("read downstream");
    assert_eq!(back, downstream);

    // viewer 断开 → host 侧读到 EOF。
    viewer.shutdown();
    drop(viewer);
    let mut tail = [0u8; 1];
    match host_pipe.read(&mut tail) {
        Ok(0) | Err(_) => {}
        Ok(size) => panic!("unexpected trailing bytes: {size}"),
    }
}

#[test]
fn connect_to_unknown_room_is_offline() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });
    let error = mxpyrd::connect_viewer(&address, &room_key("nobody"), "relay", None)
        .expect_err("must fail");
    assert!(
        error.to_string().contains(mxpyrd::MSG_OFFLINE),
        "unexpected error: {error}"
    );
}

#[test]
fn short_key_and_unknown_frame_are_rejected() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });

    // key 长度不是 64 → bad key。
    let error = mxpyrd::register_host(&address, "short", "inst", None).expect_err("short key");
    assert!(error.to_string().contains(mxpyrd::MSG_BAD_KEY), "{error}");

    // 合法 key + 不认识的帧类型 → unknown request。
    let mut io = mxpyrd::FrameIo::connect(&address, Duration::from_secs(5)).expect("connect");
    io.send(&sglink_relay::protocol::Frame::new("nonsense").with_key(room_key("n")))
        .expect("send");
    let reply = io.recv().expect("reply");
    assert_eq!(reply.t, frame_type::ERROR);
    assert_eq!(reply.msg(), mxpyrd::MSG_UNKNOWN_REQUEST);
}

#[test]
fn pair_timeout_when_host_never_accepts() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        pair_timeout: Duration::from_millis(200),
        log: false,
        ..MxpyrdConfig::default()
    });
    let key = room_key("b");

    // 被控端注册后一直不接单。
    let mut _control = mxpyrd::register_host(&address, &key, "inst", None).expect("register");

    let error = mxpyrd::connect_viewer(&address, &key, "relay", None).expect_err("timeout");
    assert!(
        error.to_string().contains(mxpyrd::MSG_NO_ANSWER),
        "unexpected error: {error}"
    );
}

#[test]
fn room_busy_refuses_a_second_live_host() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });
    let key = room_key("c");

    let _first = mxpyrd::register_host(&address, &key, "inst-1", None).expect("first register");
    let error = mxpyrd::register_host(&address, &key, "inst-2", None).expect_err("room busy");
    assert!(
        error.to_string().contains(mxpyrd::MSG_ROOM_BUSY),
        "unexpected error: {error}"
    );

    // 同一实例重连（inst 相同）允许替换。
    let _again = mxpyrd::register_host(&address, &key, "inst-1", None).expect("same instance");
}

#[test]
fn ping_is_answered_with_pong() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });
    let mut control =
        mxpyrd::register_host(&address, &room_key("d"), "inst", None).expect("register");
    control
        .send(&sglink_relay::protocol::Frame::new(frame_type::PING))
        .expect("ping");
    assert_eq!(control.recv().expect("pong").t, frame_type::PONG);
}

#[test]
fn status_reports_load_and_cap() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        load: Arc::new(RelayLoad::new(7)),
        log: false,
        ..MxpyrdConfig::default()
    });
    let (n, max, ver) = mxpyrd::probe_status(&address).expect("status");
    assert_eq!(n, 0);
    assert_eq!(max, 7);
    assert_eq!(ver, PROTO_VERSION);
}

#[test]
fn relay_cap_refuses_the_second_session() {
    let load = Arc::new(RelayLoad::new(1));
    let (_relay, address) = start_relay(MxpyrdConfig {
        load: Arc::clone(&load),
        log: false,
        ..MxpyrdConfig::default()
    });

    // 第一条中继会话占满名额，并保持到测试主动放行。
    let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
    let (key, viewer, host_handle) = start_relay_session(&address, "cap", hold_rx);
    let mut first_pipe = viewer.into_pipe();
    first_pipe
        .write_all(b"hold")
        .expect("hold the relay session");
    first_pipe.flush().expect("flush");
    // 稍等让服务端把名额记上。
    for _ in 0..100 {
        if load.current() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        load.current(),
        1,
        "first relay session must occupy the only slot"
    );

    // 第二个会话要中继时被告知已满。
    let key_two = room_key("cap2");
    let host_address = address.clone();
    let host_key = key_two.clone();
    let (ready_tx, ready_rx) = ready_channel();
    let host = std::thread::spawn(move || {
        let mut control =
            mxpyrd::register_host(&host_address, &host_key, "inst", None).expect("register");
        ready_tx.send(()).expect("ready");
        let incoming = control.recv().expect("incoming");
        let mut session =
            mxpyrd::accept_session(&host_address, &host_key, incoming.sid()).expect("accept");
        // 被拒时 host 侧收不到 relay 帧，读超时即可退出。
        session.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = session.recv();
        session.shutdown();
    });
    ready_rx.recv().expect("host ready");
    let mut second = mxpyrd::connect_viewer(&address, &key_two, "relay", None).expect("connect");
    second
        .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY))
        .expect("relay");
    let reply = second.recv().expect("reply");
    assert_eq!(reply.t, frame_type::ERROR);
    assert_eq!(reply.msg(), mxpyrd::MSG_RELAY_FULL);
    second.shutdown();
    host.join().expect("host thread");

    // 放行第一条：名额归还。
    let _ = hold_tx.send(());
    host_handle.join().expect("first host");
    drop(first_pipe);
    drop(key);
    for _ in 0..100 {
        if load.current() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        load.current(),
        0,
        "slot must come back after the session ends"
    );
}

/// 起一条完整的中继会话：被控端在 `paired` 后等到 `hold` 收到信号才断开，
/// 便于测试稳定地占住名额。返回 (房间键, 已配对的 viewer, 被控端线程)。
#[allow(clippy::type_complexity)]
fn start_relay_session(
    address: &str,
    seed: &str,
    hold: std::sync::mpsc::Receiver<()>,
) -> (String, mxpyrd::FrameIo, std::thread::JoinHandle<()>) {
    let key = room_key(seed);
    let host_address = address.to_string();
    let host_key = key.clone();
    let (ready_tx, ready_rx) = ready_channel();
    let host = std::thread::spawn(move || {
        let mut control =
            mxpyrd::register_host(&host_address, &host_key, "inst", None).expect("register");
        ready_tx.send(()).expect("ready");
        let incoming = control.recv().expect("incoming");
        let mut session =
            mxpyrd::accept_session(&host_address, &host_key, incoming.sid()).expect("accept");
        let frame = session.recv().expect("relay");
        assert_eq!(frame.t, frame_type::RELAY);
        session
            .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY_ACK))
            .expect("ack");
        let mut pipe = session.into_pipe();
        let _ = pipe.flush();
        let _ = hold.recv_timeout(Duration::from_secs(10));
    });
    ready_rx.recv().expect("host ready");
    let mut viewer = mxpyrd::connect_viewer(address, &key, "relay", None).expect("connect viewer");
    viewer
        .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY))
        .expect("relay");
    let ack = viewer.recv().expect("relay-ack");
    assert_eq!(ack.t, frame_type::RELAY_ACK);
    (key, viewer, host)
}

#[test]
fn three_concurrent_sessions_stay_isolated() {
    let (relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });

    let mut joins = Vec::new();
    for index in 0..3 {
        let address = address.clone();
        joins.push(std::thread::spawn(move || {
            let key = room_key(&format!("c{index}"));
            let host_address = address.clone();
            let host_key = key.clone();
            let (ready_tx, ready_rx) = ready_channel();
            let host = std::thread::spawn(move || {
                let mut control = mxpyrd::register_host(&host_address, &host_key, "inst", None)
                    .expect("register");
                ready_tx.send(()).expect("ready");
                let incoming = control.recv().expect("incoming");
                let mut session = mxpyrd::accept_session(&host_address, &host_key, incoming.sid())
                    .expect("accept");
                let frame = session.recv().expect("relay");
                assert_eq!(frame.t, frame_type::RELAY);
                session
                    .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY_ACK))
                    .expect("ack");
                let mut pipe = session.into_pipe();
                let mut buffer = [0u8; 16];
                let read = pipe.read(&mut buffer).expect("host read");
                let mut reply = buffer[..read].to_vec();
                reply.extend_from_slice(b"-ok");
                pipe.write_all(&reply).expect("host write");
                pipe.flush().expect("flush");
                std::thread::sleep(Duration::from_millis(300));
            });

            ready_rx.recv().expect("host ready");
            let mut viewer =
                mxpyrd::connect_viewer(&address, &key, "relay", None).expect("connect viewer");
            viewer
                .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY))
                .expect("relay");
            assert_eq!(viewer.recv().expect("ack").t, frame_type::RELAY_ACK);
            let mut pipe = viewer.into_pipe();
            let payload = format!("session-{index}");
            pipe.write_all(payload.as_bytes()).expect("write");
            pipe.flush().expect("flush");
            let mut buffer = [0u8; 32];
            let read = pipe.read(&mut buffer).expect("read reply");
            let reply = String::from_utf8_lossy(&buffer[..read]).to_string();
            assert_eq!(
                reply,
                format!("{payload}-ok"),
                "session {index} crossed wires"
            );
            host.join().expect("host");
        }));
    }
    for join in joins {
        join.join().expect("session thread");
    }
    // 全部会话结束后计数归零。
    for _ in 0..100 {
        if relay.relays() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(relay.relays(), 0, "all relay slots must be released");
}

#[test]
fn relay_to_moves_the_session_to_another_relay() {
    // 第二台中继：只做中继，用 secret 校验工单。
    let secret = b"shared-secret".to_vec();
    let (_far, far_address) = start_relay(MxpyrdConfig {
        relay_only: true,
        relay_secret: Some(secret.clone()),
        log: false,
        ..MxpyrdConfig::default()
    });

    // 第一台：把会话导到第二台。
    let (_near, near_address) = start_relay(MxpyrdConfig {
        relay_secret: Some(secret.clone()),
        relay_nodes: vec![far_address.clone()],
        log: false,
        ..MxpyrdConfig::default()
    });

    let key = room_key("mv");
    let near_for_host = near_address.clone();
    let key_for_host = key.clone();
    let (ready_tx, ready_rx) = ready_channel();
    let host = std::thread::spawn(move || {
        let mut control =
            mxpyrd::register_host(&near_for_host, &key_for_host, "inst", None).expect("register");
        ready_tx.send(()).expect("ready");
        let incoming = control.recv().expect("incoming");
        let mut session =
            mxpyrd::accept_session(&near_for_host, &key_for_host, incoming.sid()).expect("accept");
        let frame = session.recv().expect("signalling");
        assert_eq!(
            frame.t,
            frame_type::RELAY_TO,
            "both ends must be redirected"
        );
        let addr = frame.addr.clone().expect("addr");
        let tok = frame.tok.clone().expect("tok");
        mxpyrd::join_relay(&addr, &tok, "h").expect("host joins far relay")
    });

    ready_rx.recv().expect("host ready");
    let mut viewer =
        mxpyrd::connect_viewer(&near_address, &key, "relay", None).expect("connect viewer");
    viewer
        .send(&sglink_relay::protocol::Frame::new(frame_type::RELAY))
        .expect("relay");
    let redirect = viewer.recv().expect("relay-to");
    assert_eq!(redirect.t, frame_type::RELAY_TO);
    let addr = redirect.addr.clone().expect("addr");
    let tok = redirect.tok.clone().expect("tok");
    let mut viewer_pipe = mxpyrd::join_relay(&addr, &tok, "v").expect("viewer joins far relay");
    let mut host_pipe = host.join().expect("host thread");

    // 跨中继的裸字节透传。
    viewer_pipe.write_all(b"via-far-relay").expect("write");
    viewer_pipe.flush().expect("flush");
    let mut buffer = [0u8; 16];
    let read = host_pipe.read(&mut buffer).expect("read");
    assert_eq!(&buffer[..read], b"via-far-relay");
    host_pipe.write_all(b"ack").expect("write back");
    host_pipe.flush().expect("flush");
    let read = viewer_pipe.read(&mut buffer).expect("read back");
    assert_eq!(&buffer[..read], b"ack");
    drop(host_pipe);
    drop(viewer_pipe);
}

#[test]
fn join_rejects_bad_tickets_and_sides() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        relay_only: true,
        relay_secret: Some(b"secret".to_vec()),
        log: false,
        ..MxpyrdConfig::default()
    });

    // 格式错误的工单。
    let error = mxpyrd::join_relay(&address, "not-a-ticket", "v").expect_err("bad ticket");
    assert!(
        error.to_string().contains(mxpyrd::MSG_BAD_TICKET),
        "{error}"
    );

    // 工单有效但 mode 不是 v/h。
    let ticket = mxpyrd::make_relay_ticket(
        b"secret",
        "sid-1",
        std::time::SystemTime::now() + Duration::from_secs(30),
    );
    let error = mxpyrd::join_relay(&address, &ticket, "x").expect_err("bad side");
    assert!(error.to_string().contains(mxpyrd::MSG_BAD_SIDE), "{error}");
}

#[test]
fn relay_only_node_refuses_registration() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        relay_only: true,
        log: false,
        ..MxpyrdConfig::default()
    });
    let error =
        mxpyrd::register_host(&address, &room_key("z"), "inst", None).expect_err("relay only");
    assert!(
        error.to_string().contains(mxpyrd::MSG_RELAY_ONLY),
        "unexpected error: {error}"
    );
}

#[test]
fn frames_above_64_kib_are_rejected_on_the_wire() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        log: false,
        ..MxpyrdConfig::default()
    });
    let _control =
        mxpyrd::register_host(&address, &room_key("big"), "inst", None).expect("register");

    // 直接往线路上写一个声明 64 KiB + 1 的长度前缀：服务端必须断开而不是分配内存。
    let mut stream = std::net::TcpStream::connect(&address).expect("raw connect");
    stream
        .write_all(&((MAX_FRAME as u32) + 1).to_be_bytes())
        .expect("write bad length");
    stream.flush().expect("flush");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut buffer = [0u8; 1];
    // 服务端直接关连接：读到 0 或连接被重置都算通过。
    match stream.read(&mut buffer) {
        Ok(0) | Err(_) => {}
        Ok(size) => panic!("expected the connection to be dropped, read {size} bytes"),
    }
}

#[test]
fn access_key_gate_rejects_and_accepts() {
    let (_relay, address) = start_relay(MxpyrdConfig {
        access_key: Some(b"k3y".to_vec()),
        log: false,
        ..MxpyrdConfig::default()
    });
    let key = room_key("acc");

    // 不带准入证明 → 拒绝。
    let error = mxpyrd::register_host(&address, &key, "inst", None).expect_err("no access key");
    assert!(
        error.to_string().contains(mxpyrd::MSG_NEED_ACCESS_KEY),
        "{error}"
    );
    // 错误密钥 → 拒绝。
    let error =
        mxpyrd::register_host(&address, &key, "inst", Some("wrong")).expect_err("wrong key");
    assert!(
        error.to_string().contains(mxpyrd::MSG_BAD_ACCESS_KEY),
        "{error}"
    );
    // 正确密钥 → 放行（register_host 内部已确认 `registered`）。
    let _control =
        mxpyrd::register_host(&address, &key, "inst", Some("k3y")).expect("with access key");
}
