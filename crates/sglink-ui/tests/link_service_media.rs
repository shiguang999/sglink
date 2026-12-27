// SPDX-License-Identifier: AGPL-3.0-or-later
//! LinkService 媒体接收链路测试：服务端监听 → 手机端推帧 → 取到最新帧。

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{Link, MediaPacket, send_media};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_ui::link_service::LinkService;

#[test]
fn link_service_receives_media_frame() {
    let service = LinkService::new();
    // 用临时端口：固定端口在 CI/并行测试机器上可能被占用或处于 TIME_WAIT，导致
    // `LinkService::start` 未真正监听、客户端握到别的监听者（peer closed during handshake）。
    // 端口 0 = 让内核分配，再从 snapshot 读实际端口：避免「先抢一个临时端口再重绑」
    // 在并发测试间被复用的竞态（曾导致 CI/本机偶发 peer closed during handshake）。
    service.start(0, "ffeeddccbbaa99887766554433221100".to_string());
    std::thread::sleep(Duration::from_millis(200));
    assert!(service.snapshot().listening, "监听应已启动");
    let port = service.snapshot().port;
    assert!(port > 0, "监听端口应已分配");

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_nodelay(true).ok();
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake");

    let payload = vec![7u8; 2048];
    send_media(
        &mut stream,
        &MediaPacket {
            codec: 1,
            flags: 1,
            width: 320,
            height: 568,
            pts_ms: 0,
            payload: payload.clone(),
        },
    )
    .expect("send media");
    stream.flush().ok();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut frame = None;
    while Instant::now() < deadline {
        if let Some(candidate) = service.take_media() {
            frame = Some(candidate);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    service.stop();

    let frame = frame.expect("应在 3 秒内收到媒体帧");
    assert_eq!(frame.codec, 1);
    assert_eq!(frame.width, 320);
    assert_eq!(frame.payload, payload);
}
