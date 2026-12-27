// SPDX-License-Identifier: AGPL-3.0-or-later
//! 系统按键对端（PC 角色）：监听 → 握手 → 依次发送返回/主页/最近。
//!
//! 用法：key_peer <端口>

use std::net::TcpListener;
use std::time::Duration;

use sglink_interconnect::channel::{InputEvent, Link, send_input};
use sglink_interconnect::{InterconnectHello, LinkRole};

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(19222);
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("[key_peer] 监听 {port}");
    let (mut stream, addr) = listener.accept()?;
    stream.set_nodelay(true).ok();
    println!("[key_peer] 已连接 {addr}");
    let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "电脑");
    Link::handshake_responder(&mut stream, &hello).expect("handshake");

    for (label, code) in [("返回", 4u32), ("主页", 3), ("最近", 187)] {
        send_input(&mut stream, &InputEvent::Key { code, down: true }).expect("send key");
        println!("[key_peer] 已发送 {label} (keycode {code})");
        std::thread::sleep(Duration::from_millis(1500));
    }
    std::thread::sleep(Duration::from_secs(1));
    println!("[key_peer] 结束");
    Ok(())
}
