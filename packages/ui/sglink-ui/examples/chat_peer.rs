// SPDX-License-Identifier: AGPL-3.0-or-later
//! 聊天对端（PC 角色）：监听 → 握手 → 主动发一条聊天消息 → 打印收到的消息。
//!
//! 用法：chat_peer <端口> [发送文本]

use std::io::Write;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{ChatMessage, Inbound, Link, receive_inbound, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(19222);
    let text = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "来自电脑的聊天消息".into());

    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("[chat_peer] 监听 {port}");
    let (mut stream, addr) = listener.accept()?;
    stream.set_nodelay(true).ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .ok();
    println!("[chat_peer] 已连接 {addr}");

    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake_responder(&mut stream, &hello).expect("handshake");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    send_chat(&mut stream, &ChatMessage::new("电脑", &text, now)).expect("send chat");
    stream.flush()?;
    println!("[chat_peer] 已发送：{text}");

    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Chat(message))) => {
                println!("[chat_peer] 收到：{}: {}", message.sender, message.body);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    Ok(())
}
