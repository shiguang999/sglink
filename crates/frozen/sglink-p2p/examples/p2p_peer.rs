// SPDX-License-Identifier: AGPL-3.0-or-later
//! P2P 对端（PC 角色，主叫方）：经中继信箱交换候选 → 打洞 → QUIC → 互联握手 → 收发消息。
//!
//! 用法：p2p_peer <中继地址:端口> <房间号> [发送文本]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use sglink_interconnect::channel::{ChatMessage, Inbound, Link, receive_inbound, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, punch};
use sglink_p2p::tunnel::P2pTunnel;

fn signal(server: &str, line: &str) -> String {
    let mut stream = TcpStream::connect(server).expect("connect relay");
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

fn main() {
    let server = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:19090".to_string());
    let room = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "p2p-demo".to_string());
    let text = std::env::args()
        .nth(3)
        .unwrap_or_else(|| "P2P 直连测试消息".to_string());

    // 1) 绑定 UDP + STUN 拿公网候选
    let socket = bind_socket(false).expect("bind socket");
    let local = socket.local_addr().expect("local addr").to_string();
    let candidate = sglink_p2p::stun::default_servers()
        .iter()
        .filter_map(|server_name| {
            let address = server_name.to_socket_addrs().ok()?.next()?;
            sglink_p2p::stun::query(&address, Duration::from_secs(2)).ok()
        })
        .next()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|| {
            println!("[p2p_peer] STUN 不可用，使用局域网候选 {local}");
            local
        });
    println!("[p2p_peer] 候选 {candidate}");

    // 2) 投递候选（主叫方信箱 a）并等待对端（信箱 b）
    signal(&server, &format!("SGLINK-SIGNAL PUT {room} a {candidate}"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut peer: Option<String> = None;
    while std::time::Instant::now() < deadline {
        let reply = signal(&server, &format!("SGLINK-SIGNAL TAKE {room} b"));
        if reply != "SGLINK-NONE" && !reply.is_empty() {
            peer = Some(reply);
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let Some(peer) = peer else {
        eprintln!("[p2p_peer] 等待对端候选超时（对端需同时在线）");
        std::process::exit(2);
    };
    println!("[p2p_peer] 对端候选 {peer}");

    // 3) 打洞
    let peer_addr: std::net::SocketAddr = peer.parse().expect("peer addr");
    let mut token = [0u8; 16];
    for (i, byte) in room
        .bytes()
        .chain("ffeeddccbbaa99887766554433221100".bytes())
        .enumerate()
    {
        token[i % 16] = token[i % 16].wrapping_add(byte).rotate_left(1);
    }
    let punched = match punch(socket, &[peer_addr], &token, PunchConfig::default()) {
        PunchOutcome::Punched { socket, peer } => {
            println!("[p2p_peer] 打洞成功，对端 {peer}");
            (socket, peer)
        }
        PunchOutcome::Timeout => {
            eprintln!("[p2p_peer] 打洞超时");
            std::process::exit(3);
        }
    };
    let (socket, peer) = punched;

    // 4) QUIC + 握手 + 发消息
    let tunnel = P2pTunnel::connect(socket, peer).expect("quic tunnel");
    let mut stream = tunnel.into_stream();
    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake(&mut stream, &hello).expect("handshake");
    println!("[p2p_peer] P2P 直连已建立（QUIC）");
    send_chat(
        &mut stream,
        &ChatMessage::new("电脑", &text, 1_700_000_000_000),
    )
    .expect("send chat");
    println!("[p2p_peer] 已发送：{text}");

    // 5) 收对端消息（最多 30 秒）
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Chat(message))) => {
                println!("[p2p_peer] 收到：{}: {}", message.sender, message.body);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    println!("[p2p_peer] 结束");
}
