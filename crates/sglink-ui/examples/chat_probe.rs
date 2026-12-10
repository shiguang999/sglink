// SPDX-License-Identifier: AGPL-3.0-or-later
//! 聊天探针：模拟手机端连接并发一条聊天消息（验证 PC 端聊天页）。
//!
//! 用法：chat_probe <host:port> [消息文本]

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{ChatMessage, Inbound, Link, receive_inbound, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};

fn main() -> std::io::Result<()> {
    let target = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:19222".into());
    let text = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "来自手机的聊天消息".into());

    let mut stream = TcpStream::connect(&target)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_millis(300)))?;
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "手机");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake");
    println!("[chat_probe] 已连接到 {target}");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    send_chat(&mut stream, &ChatMessage::new("手机", &text, now)).expect("send chat");
    stream.flush()?;
    println!("[chat_probe] 已发送聊天：{text}");

    // 等待 PC 端回复（最多 20 秒）
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Chat(message))) => {
                println!(
                    "[chat_probe] 收到回复：{}: {}",
                    message.sender, message.body
                );
                return Ok(());
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    println!("[chat_probe] 结束（无回复）");
    Ok(())
}
