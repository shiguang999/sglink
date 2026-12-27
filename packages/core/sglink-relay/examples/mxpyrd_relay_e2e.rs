// SPDX-License-Identifier: AGPL-3.0-or-later
//! 用 Rust 客户端把 mxpyrd 中继协议完整跑一遍（也用作手工冒烟工具）。
//!
//! ```bash
//! # 终端 A：起中继（默认 mxpyrd 帧协议）
//! cargo run -p sglink-relay -- 127.0.0.1:19090
//! # 终端 B：本示例（默认连 127.0.0.1:19090；参数：<中继地址> [房间号]）
//! cargo run -p sglink-relay --example mxpyrd_relay_e2e -- 127.0.0.1:19090 demo-room
//! ```
//!
//! 示例在**同一个进程**里起两个线程模拟两端（真实验证走的是同一个中继的裸 TCP）：
//!
//! 1. 被控端 `register` → 服务器回 `registered`；
//! 2. viewer `connect` → 服务器给被控端发 `incoming`；
//! 3. 被控端另起连接 `accept` → 双方各收到 `paired`；
//! 4. viewer 发 `relay` → 被控端回 `relay-ack` → 之后是裸字节管道；
//! 5. `status` 探针看负载。

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sglink_relay::mxpyrd::{self, FrameIo};
use sglink_relay::protocol::{Frame, frame_type};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:19090".to_string());
    let room = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "demo-room".to_string());

    // 房间键：mxpyrd 客户端算的是 sha256("mxpyrd-room-v1\0" + room + "\0" + token)。
    // 示例里用固定 token，保证两端一致。
    let key = room_key(&room, "demo-token-0123456789");

    println!("[example] 中继 {address}，房间 {room}，key {}", &key[..16]);
    let (n, max, ver) = mxpyrd::probe_status(&address)?;
    println!("[example] status: n={n} max={max} ver={ver}");

    let (relay_tx, relay_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();

    let host_address = address.clone();
    let host_key = key.clone();
    let host = std::thread::spawn(move || -> Result<(), String> {
        let mut control = mxpyrd::register_host(&host_address, &host_key, "example-instance", None)
            .map_err(|error| error.to_string())?;
        println!("[host] registered");
        ready_tx.send(()).map_err(|error| error.to_string())?;

        let incoming = control.recv().map_err(|error| error.to_string())?;
        println!(
            "[host] incoming sid={} mode={}",
            incoming.sid(),
            incoming.mode()
        );
        let mut session = mxpyrd::accept_session(&host_address, &host_key, incoming.sid())
            .map_err(|error| error.to_string())?;
        println!("[host] paired");

        let frame = session.recv().map_err(|error| error.to_string())?;
        println!("[host] 收到 {} 帧", frame.t);
        if frame.t == frame_type::RELAY {
            session
                .send(&Frame::new(frame_type::RELAY_ACK))
                .map_err(|error| error.to_string())?;
            let mut pipe = session.into_pipe();
            let mut buffer = [0u8; 128];
            let read = pipe.read(&mut buffer).map_err(|error| error.to_string())?;
            let received = buffer[..read].to_vec();
            println!(
                "[host] 中继收到 {} 字节: {:?}",
                received.len(),
                String::from_utf8_lossy(&received)
            );
            relay_tx
                .send(received.clone())
                .map_err(|error| error.to_string())?;
            pipe.write_all(format!("echo:{}", received.len()).as_bytes())
                .map_err(|error| error.to_string())?;
            pipe.flush().map_err(|error| error.to_string())?;
        }
        // 保持控制连接一会儿，让日志按顺序打印完。
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    });

    ready_rx.recv()?;
    let started = Instant::now();
    let mut viewer = mxpyrd::connect_viewer(&address, &key, "relay", None)?;
    println!("[viewer] paired（{} ms）", started.elapsed().as_millis());
    viewer.send(&Frame::new(frame_type::RELAY))?;
    let ack = viewer.recv()?;
    println!("[viewer] 收到 {} 帧", ack.t);
    let mut pipe = viewer.into_pipe();
    pipe.write_all(b"hello-from-rust-viewer")?;
    pipe.flush()?;
    let mut buffer = [0u8; 64];
    let read = pipe.read(&mut buffer)?;
    println!(
        "[viewer] 中继回包 {} 字节: {:?}",
        read,
        String::from_utf8_lossy(&buffer[..read])
    );

    let echoed = relay_rx.recv_timeout(Duration::from_secs(3))?;
    assert_eq!(echoed, b"hello-from-rust-viewer");
    host.join().map_err(|_| "host thread panicked")??;

    let (n, max, _) = mxpyrd::probe_status(&address)?;
    println!("[example] OK：register→connect→paired→relay 字节透传完成（当前 n={n} max={max}）");
    Ok(())
}

/// 客户端算房间键：`sha256("mxpyrd-room-v1\0" + room + "\0" + token)` 的十六进制。
fn room_key(room: &str, token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"mxpyrd-room-v1\0");
    hasher.update(room.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(token.as_bytes());
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 让示例也能直接用 [`FrameIo`]，避免 unused import 警告。
#[allow(dead_code)]
fn _touch(_: &FrameIo, _: &Arc<()>) {}
