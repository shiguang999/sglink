// SPDX-License-Identifier: AGPL-3.0-or-later
//! 反向控制对端（PC 角色）：监听 → 握手 → 发送点击事件（验证手机端注入）。
//!
//! 用法：input_peer <端口> [x] [y]（归一化 0.0–1.0，默认 0.5 0.5）

use std::net::TcpListener;
use std::time::Duration;

use sglink_interconnect::channel::{InputEvent, Link, send_input};
use sglink_interconnect::{InterconnectHello, LinkRole};

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(19222);
    let x: f32 = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.5);
    let y: f32 = std::env::args()
        .nth(3)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.5);

    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("[input_peer] 监听 {port}");
    let (mut stream, addr) = listener.accept()?;
    stream.set_nodelay(true).ok();
    println!("[input_peer] 已连接 {addr}");

    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake_responder(&mut stream, &hello).expect("handshake");

    for round in 0..3 {
        send_input(&mut stream, &InputEvent::Tap { x, y }).expect("send tap");
        println!("[input_peer] 已发送 Tap({x:.2}, {y:.2}) #{round}");
        std::thread::sleep(Duration::from_millis(1200));
    }
    std::thread::sleep(Duration::from_secs(2));
    println!("[input_peer] 结束");
    Ok(())
}
