// SPDX-License-Identifier: AGPL-3.0-or-later
//! 媒体接收端探针：监听 → 握手 → 接收 H.264 帧 → 解码 → 保存 PNG（验证镜像链路）。
//!
//! 用法：media_sink <端口> <输出前缀> [最大帧数]

use std::io::Write;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use openh264::decoder::Decoder;
use sglink_interconnect::channel::{Inbound, Link, receive_inbound};
use sglink_interconnect::{InterconnectHello, LinkRole};

#[path = "../src/video.rs"]
#[allow(dead_code)]
mod video;

fn main() -> std::io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(19222);
    let prefix = std::env::args().nth(2).unwrap_or_else(|| "frame".into());
    let max_frames: u32 = std::env::args()
        .nth(3)
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);

    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("[media_sink] 监听 {port}，等待手机连入…");
    let (mut stream, addr) = listener.accept()?;
    stream.set_nodelay(true).ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok();
    println!("[media_sink] 手机已连入 {addr}");

    let hello = InterconnectHello::new(
        LinkRole::Pc,
        "ffeeddccbbaa99887766554433221100",
        "media-sink",
    );
    Link::handshake_responder(&mut stream, &hello).expect("handshake");

    let mut decoder = Decoder::new().expect("decoder");
    let mut frames = 0u32;
    let mut saved = 0u32;
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline && saved < max_frames {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Media(packet))) => {
                frames += 1;
                if packet.is_keyframe() {
                    println!(
                        "[media_sink] 关键帧 #{} {}x{} {} bytes",
                        frames,
                        packet.width,
                        packet.height,
                        packet.payload.len()
                    );
                }
                match video::decode_frame(&mut decoder, &packet.payload) {
                    Ok(Some(decoded)) => {
                        let path = format!("{prefix}-{saved}.png");
                        write_png(&path, &decoded.rgba, decoded.width, decoded.height)?;
                        println!(
                            "[media_sink] 解码 {}x{} → {path}",
                            decoded.width, decoded.height
                        );
                        saved += 1;
                    }
                    Ok(None) => {}
                    Err(error) => println!("[media_sink] 解码失败: {error}"),
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(sglink_interconnect::channel::ChannelError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(error) => {
                println!("[media_sink] 接收错误: {error}");
                break;
            }
        }
    }
    println!("[media_sink] 结束：收到 {frames} 帧，保存 {saved} 张 PNG");
    Ok(())
}

/// 最小 PNG 编码（RGBA → RGB，zlib stored 块，便于离线验证无需额外依赖）。
fn write_png(path: &str, rgba: &[u8], width: u32, height: u32) -> std::io::Result<()> {
    let w = width as usize;
    let h = height as usize;
    let mut raw = Vec::with_capacity(h * (w * 3 + 1));
    for row in 0..h {
        raw.push(0); // filter: none
        for col in 0..w {
            let index = (row * w + col) * 4;
            raw.push(rgba[index]);
            raw.push(rgba[index + 1]);
            raw.push(rgba[index + 2]);
        }
    }
    let mut idat = vec![0x78, 0x01];
    let mut offset = 0;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65_535);
        let final_block = offset + len == raw.len();
        idat.push(if final_block { 1 } else { 0 });
        idat.extend_from_slice(&(len as u16).to_le_bytes());
        idat.extend_from_slice(&(!(len as u16)).to_le_bytes());
        idat.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let ihdr = [
        width.to_be_bytes().as_slice(),
        height.to_be_bytes().as_slice(),
        &[8, 2, 0, 0, 0],
    ]
    .concat();
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);

    let mut file = std::fs::File::create(path)?;
    file.write_all(&out)?;
    Ok(())
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}
