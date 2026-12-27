// SPDX-License-Identifier: AGPL-3.0-or-later
//! 媒体推流探针：模拟手机端把 H.264 帧推给 PC（验证镜像接收链路）。
//!
//! 用法：media_probe <host:port> [帧数] [宽] [高]

use std::io::Write;
use std::net::TcpStream;
use std::time::Duration;

use openh264::encoder::Encoder;
use sglink_interconnect::channel::{Link, MediaPacket, send_media};
use sglink_interconnect::{InterconnectHello, LinkRole};

#[path = "../src/video.rs"]
#[allow(dead_code)] // 例子里只用编码部分
mod video;

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let target = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:19222".into());
    let frames: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(300);
    let width: usize = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(320);
    let height: usize = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(568);

    let mut stream = TcpStream::connect(&target)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let mut hello = InterconnectHello::new(
        LinkRole::Phone,
        "00112233445566778899aabbccddeeff",
        "media-probe",
    );
    hello.phone.clipboard = true;
    hello.phone.notifications = true;
    hello.phone.files = true;
    Link::handshake(&mut stream, &hello).expect("handshake");
    println!("[media_probe] 已连接到 {target}，开始推流 {frames} 帧 {width}x{height}");

    let mut encoder = Encoder::new().expect("encoder");
    for index in 0..frames {
        let yuv = video::YuvFrame::test_pattern(width, height, index);
        let payload = video::encode_frame(&mut encoder, &yuv).expect("encode");
        let packet = MediaPacket {
            codec: 1,
            // 每 2 秒一个关键帧（与 Android 侧 IFRAME_INTERVAL 一致），便于解码器重新同步
            flags: if index % 60 == 0 { 1 } else { 0 },
            width: width as u16,
            height: height as u16,
            pts_ms: u64::from(index) * 33,
            payload,
        };
        send_media(&mut stream, &packet).expect("send media");
        stream.flush()?;
        if index % 30 == 0 {
            println!("[media_probe] 已发送 {index} 帧");
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    println!("[media_probe] 推流结束");
    Ok(())
}
