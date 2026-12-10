// SPDX-License-Identifier: AGPL-3.0-or-later
//! 关键验证：**互联协议直接跑在 P2P 打洞 + QUIC 隧道上**。
//!
//! 流程：两个 UDP socket 打洞 → 各自建 QUIC → 双向流 → 用 sglink-interconnect
//! 的握手与聊天消息收发，证明业务协议无需改动即可走 P2P。

use std::net::SocketAddr;
use std::time::Duration;

use sglink_interconnect::channel::{ChatMessage, Link, LinkMessage, read_message, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};

/// 把绑定在 0.0.0.0 的本地地址转成对端可达的形式（Linux 上发往 0.0.0.0 是无效的）。
fn reachable(addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            addr.port(),
        )
    } else {
        addr
    }
}

use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, punch};
use sglink_p2p::tunnel::P2pTunnel;

#[test]
fn interconnect_over_p2p_tunnel() {
    let a = bind_socket(false).expect("bind a");
    let b = bind_socket(false).expect("bind b");
    let addr_a = reachable(a.local_addr().expect("addr a"));
    let addr_b = reachable(b.local_addr().expect("addr b"));
    let token = [0x33u8; 16];

    // 1) 双向打洞
    let handle_a = std::thread::spawn(move || {
        punch(
            a,
            &[addr_b],
            &token,
            PunchConfig {
                timeout: Duration::from_secs(15),
                interval: Duration::from_millis(20),
            },
        )
    });
    let handle_b = std::thread::spawn(move || {
        punch(
            b,
            &[addr_a],
            &token,
            PunchConfig {
                timeout: Duration::from_secs(15),
                interval: Duration::from_millis(20),
            },
        )
    });
    let PunchOutcome::Punched {
        peer: peer_a,
        socket: socket_a,
    } = handle_a.join().unwrap()
    else {
        panic!("A 打洞失败");
    };
    let PunchOutcome::Punched {
        socket: socket_b, ..
    } = handle_b.join().unwrap()
    else {
        panic!("B 打洞失败");
    };

    // 2) 被叫方（手机）先在后台等 QUIC 连入并收消息
    let phone = std::thread::spawn(move || {
        let tunnel = P2pTunnel::accept(socket_b).expect("accept tunnel");
        let mut stream = tunnel.into_stream();
        let hello =
            InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
        Link::handshake_responder(&mut stream, &hello).expect("handshake over p2p");
        // 收一条聊天消息
        match read_message(&mut stream) {
            Ok(Some(LinkMessage::Chat(message))) => message.body,
            other => format!("unexpected: {other:?}"),
        }
    });

    // 3) 主叫方（电脑）连入并握手 + 发消息
    std::thread::sleep(Duration::from_millis(300));
    let tunnel = P2pTunnel::connect(socket_a, peer_a).expect("connect tunnel");
    let mut stream = tunnel.into_stream();
    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "pc");
    Link::handshake(&mut stream, &hello).expect("handshake as caller");
    send_chat(
        &mut stream,
        &ChatMessage::new("电脑", "hello over p2p quic", 1_700_000_000_000),
    )
    .expect("send chat");

    let received = phone.join().expect("join phone");
    assert_eq!(received, "hello over p2p quic", "互联聊天应经 P2P 隧道到达");
}
