// SPDX-License-Identifier: AGPL-3.0-or-later
//! 整链联调探针（PC 角色）：监听 → 握手 → 收镜像帧 → 发聊天 → 发点击/按键。
//!
//! 用法：session_probe <端口>
//! 输出：收到多少帧、解码是否成功、发送事件的结果。

use std::net::TcpListener;
use std::time::{Duration, Instant};

use openh264::decoder::Decoder;
use sglink_interconnect::channel::{
    ChatMessage, Inbound, InputEvent, Link, receive_inbound, send_chat, send_input,
};
use sglink_interconnect::{InterconnectHello, LinkRole};

#[path = "../src/video.rs"]
#[allow(dead_code)]
mod video;

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(19222);
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("[session] 监听 {port}，等待手机连入…");
    let (mut stream, addr) = listener.accept()?;
    stream.set_nodelay(true).ok();

    println!("[session] 手机已连入 {addr}");

    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake_responder(&mut stream, &hello).expect("handshake");
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .ok();

    // 1) 发聊天
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    send_chat(
        &mut stream,
        &ChatMessage::new("电脑", "整链联调：你好手机", now),
    )
    .expect("chat");
    println!("[session] 已发送聊天消息");

    // 2) 发点击 + 系统按键
    send_input(&mut stream, &InputEvent::Tap { x: 0.5, y: 0.5 }).expect("tap");
    println!("[session] 已发送点击(0.5, 0.5)");

    // 3) 收镜像帧 + 收到的事件
    let mut decoder = Decoder::new().expect("decoder");
    let mut frames = 0u32;
    let mut decoded = 0u32;
    let mut chats = 0u32;
    let deadline = Instant::now() + Duration::from_secs(70);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Media(packet))) => {
                frames += 1;
                if packet.is_keyframe() {
                    println!(
                        "[session] 关键帧 {}x{} {} bytes",
                        packet.width,
                        packet.height,
                        packet.payload.len()
                    );
                }
                if let Ok(Some(frame)) = video::decode_frame(&mut decoder, &packet.payload) {
                    decoded += 1;
                    if decoded == 1 {
                        println!("[session] 首帧解码成功 {}x{}", frame.width, frame.height);
                    }
                }
            }
            Ok(Some(Inbound::Chat(message))) => {
                chats += 1;
                println!("[session] 收到聊天：{}: {}", message.sender, message.body);
            }
            Ok(Some(other)) => println!("[session] 收到事件：{other:?}"),
            Ok(None) => break,
            Err(_) => continue,
        }
    }

    // 4) 收尾：发主页键，验证按键通道
    send_input(
        &mut stream,
        &InputEvent::Key {
            code: 3,
            down: true,
        },
    )
    .expect("key");
    println!("[session] 已发送主页键(keycode 3)");
    println!("[session] 汇总：媒体帧 {frames}，解码成功 {decoded}，聊天 {chats}");
    Ok(())
}
