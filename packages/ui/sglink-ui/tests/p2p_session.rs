// SPDX-License-Identifier: AGPL-3.0-or-later
//! P2P 会话端到端测试：经中继信箱交换候选 → 打洞 → QUIC → 互联握手 + 双向聊天。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use sglink_interconnect::channel::{ChatMessage, Link, LinkMessage, read_message, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, punch};
use sglink_p2p::tunnel::P2pTunnel;
use sglink_relay::Relay;

/// 把绑定在 0.0.0.0 的本地地址转成对端可达的形式。
fn reachable(addr: std::net::SocketAddr) -> std::net::SocketAddr {
    if addr.ip().is_unspecified() {
        std::net::SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            addr.port(),
        )
    } else {
        addr
    }
}

fn signal(address: &str, line: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("connect relay");
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
    stream
        .write_all(format!("{line}\n").as_bytes())
        .expect("signal write");
    stream.flush().ok();
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .expect("signal read");
    reply.trim().to_string()
}

fn exchange(address: &str, room: &str, my_box: &str, peer_box: &str, candidate: &str) -> String {
    // PUT 只存入信箱，服务器返回 SGLINK-NONE 表示「当前没有要给我的消息」
    let _ = signal(
        address,
        &format!("SGLINK-SIGNAL PUT {room} {my_box} {candidate}"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let reply = signal(address, &format!("SGLINK-SIGNAL TAKE {room} {peer_box}"));
        if reply != "SGLINK-NONE" && !reply.is_empty() {
            return reply;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("等对端候选超时");
}

#[test]
fn p2p_session_over_relay_signaling() {
    // 1) 启动中继（同时提供信令信箱）
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind relay"));
    let relay_address = relay.local_addr().expect("relay addr").to_string();
    let _paired = relay.spawn();

    let room = "p2p-test";
    let token = [0x4Bu8; 16];

    // 2) 手机侧（被叫方）：绑定 socket → 交换候选 → 打洞 → QUIC 接受 → 握手/收消息
    let phone = {
        let relay_address = relay_address.clone();
        std::thread::spawn(move || {
            let socket = bind_socket(false).expect("phone socket");
            let local: String = reachable(socket.local_addr().expect("phone addr")).to_string();
            let peer = exchange(&relay_address, room, "b", "a", &local);
            let peer_addr = peer.parse().expect("peer addr");
            let PunchOutcome::Punched { socket, .. } = punch(
                socket,
                &[peer_addr],
                &token,
                PunchConfig {
                    timeout: Duration::from_secs(20),
                    interval: Duration::from_millis(20),
                },
            ) else {
                panic!("手机端打洞失败");
            };
            let tunnel = P2pTunnel::accept(socket).expect("accept tunnel");
            let mut stream = tunnel.into_stream();
            let hello = InterconnectHello::new(
                LinkRole::Phone,
                "00112233445566778899aabbccddeeff",
                "phone",
            );
            Link::handshake_responder(&mut stream, &hello).expect("phone handshake");
            // 收两条聊天消息
            let mut received = Vec::new();
            for _ in 0..2 {
                match read_message(&mut stream) {
                    Ok(Some(LinkMessage::Chat(message))) => received.push(message.body),
                    other => panic!("手机端收到意外消息：{other:?}"),
                }
            }
            received
        })
    };

    // 3) 电脑侧（主叫方）
    std::thread::sleep(Duration::from_millis(200));
    let socket = bind_socket(false).expect("pc socket");
    let local: String = reachable(socket.local_addr().expect("pc addr")).to_string();
    let peer = exchange(&relay_address, room, "a", "b", &local);
    let peer_addr: std::net::SocketAddr = peer.parse().expect("peer addr");
    let PunchOutcome::Punched { socket, peer } = punch(
        socket,
        &[peer_addr],
        &token,
        PunchConfig {
            timeout: Duration::from_secs(20),
            interval: Duration::from_millis(20),
        },
    ) else {
        panic!("电脑端打洞失败");
    };
    let tunnel = P2pTunnel::connect(socket, peer).expect("connect tunnel");
    let mut stream = tunnel.into_stream();
    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "pc");
    Link::handshake(&mut stream, &hello).expect("pc handshake");
    // 发两条消息（验证双向流可持续）
    for (index, body) in ["hello-p2p-1", "hello-p2p-2"].into_iter().enumerate() {
        send_chat(
            &mut stream,
            &ChatMessage::new("电脑", body, 1_700_000_000_000 + index as u64),
        )
        .expect("send chat");
    }

    let received = phone.join().expect("join phone");
    assert_eq!(received, vec!["hello-p2p-1", "hello-p2p-2"]);
}
