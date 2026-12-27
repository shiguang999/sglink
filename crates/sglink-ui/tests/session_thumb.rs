// SPDX-License-Identifier: AGPL-3.0-or-later
//! 会话缩略图测试：推一帧 H.264 → 断开 → 应保存 PNG 缩略图。

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use openh264::encoder::Encoder;
use sglink_interconnect::channel::{Link, MediaPacket, send_media};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_ui::link_service::LinkService;
use sglink_ui::video;

#[test]
fn session_end_saves_thumbnail() {
    let service = LinkService::new();
    // 用临时端口：固定端口在 CI/并行测试机器上可能被占用或处于 TIME_WAIT，导致
    // `LinkService::start` 未真正监听、客户端握到别的监听者（peer closed during handshake）。
    // 端口 0 = 让内核分配，再从 snapshot 读实际端口：避免「先抢一个临时端口再重绑」
    // 在并发测试间被复用的竞态（曾导致 CI/本机偶发 peer closed during handshake）。
    service.start(0, "ffeeddccbbaa99887766554433221100".to_string());
    std::thread::sleep(Duration::from_millis(200));
    assert!(service.snapshot().listening);
    let port = service.snapshot().port;
    assert!(port > 0, "监听端口应已分配");

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_nodelay(true).ok();
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake");

    let mut encoder = Encoder::new().expect("encoder");
    let yuv = video::YuvFrame::test_pattern(320, 568, 3);
    let payload = video::encode_frame(&mut encoder, &yuv).expect("encode");
    send_media(
        &mut stream,
        &MediaPacket {
            codec: 1,
            flags: 1,
            width: 320,
            height: 568,
            pts_ms: 0,
            payload,
        },
    )
    .expect("send media");
    stream.flush().ok();
    std::thread::sleep(Duration::from_millis(300));

    // 断开 → 触发缩略图保存
    drop(stream);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut thumbs = Vec::new();
    while Instant::now() < deadline {
        thumbs = service.snapshot().thumbs;
        if !thumbs.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    service.stop();
    assert!(!thumbs.is_empty(), "会话结束后应生成缩略图");
    let path = &thumbs[0].path;
    let bytes = std::fs::read(path).expect("读取缩略图");
    assert!(
        bytes.starts_with(&[0x89, b'P', b'N', b'G']),
        "应为 PNG 文件"
    );
    assert!(bytes.len() > 1000, "缩略图不应为空");
    let _ = std::fs::remove_file(path);
}
