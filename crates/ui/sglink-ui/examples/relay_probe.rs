// SPDX-License-Identifier: AGPL-3.0-or-later
//! 中继联调探针（PC 角色）：加入房间 → 握手 → 收帧 / 收聊天 / 发点击。
//!
//! 用法：relay_probe <中继地址:端口> <房间号>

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
    let relay = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:19090".to_string());
    let room = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "demo".to_string());

    println!("[relay_probe] 加入中继 {relay} 房间 {room}");
    let mut stream = std::net::TcpStream::connect(&relay)?;
    stream.set_nodelay(true).ok();
    use std::io::Write;
    stream.write_all(format!("SGLINK-JOIN {room}\n").as_bytes())?;
    stream.flush()?;

    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake_responder(&mut stream, &hello).expect("handshake");
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .ok();
    println!("[relay_probe] 中继握手成功（房间 {room}）");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    send_chat(
        &mut stream,
        &ChatMessage::new("电脑", "中继链路测试：你好手机", now),
    )
    .expect("chat");
    send_input(&mut stream, &InputEvent::Tap { x: 0.5, y: 0.5 }).expect("tap");
    println!("[relay_probe] 已发送聊天 + 点击");

    let mut decoder = Decoder::new().expect("decoder");
    let mut frames = 0u32;
    let mut decoded = 0u32;
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Media(packet))) => {
                frames += 1;
                if frames.is_multiple_of(60) {
                    println!("[relay_probe] 已收 {frames} 帧（解码 {decoded}）");
                }
                if let Ok(Some(frame)) = video::decode_frame(&mut decoder, &packet.payload) {
                    decoded += 1;
                    if decoded == 1 {
                        println!(
                            "[relay_probe] 首帧解码成功 {}x{}",
                            frame.width, frame.height
                        );
                        let path = std::path::Path::new("/tmp/relay-first-frame.png");
                        match video::write_png(path, &frame.rgba, frame.width, frame.height) {
                            Ok(()) => println!("[relay_probe] 首帧已保存 {}", path.display()),
                            Err(error) => println!("[relay_probe] 首帧保存失败: {error}"),
                        }
                    }
                }
            }
            Ok(Some(Inbound::Chat(message))) => {
                println!(
                    "[relay_probe] 收到聊天：{}: {}",
                    message.sender, message.body
                );
            }
            Ok(Some(other)) => println!("[relay_probe] 事件：{other:?}"),
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    println!("[relay_probe] 汇总：媒体帧 {frames}，解码成功 {decoded}");
    Ok(())
}
