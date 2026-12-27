// SPDX-License-Identifier: AGPL-3.0-or-later
//! 经服务器的会话测试：LinkService 作为 PC 侧加入中继房间，手机侧加入后握手并推帧。

use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use openh264::encoder::Encoder;
use sglink_interconnect::channel::{Link, MediaPacket, send_media};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_relay::Relay;
use sglink_ui::link_service::LinkService;
use sglink_ui::video;

#[test]
fn relay_session_receives_frames() {
    // 1) 启动中继
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind relay"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    // 2) PC 侧（UI 服务）加入房间
    let service = LinkService::new();
    service.start_via_relay(
        address.clone(),
        "test-room".to_string(),
        "ffeeddccbbaa99887766554433221100".to_string(),
    );
    std::thread::sleep(Duration::from_millis(400));

    // 3) 手机侧加入同一房间并握手
    let mut stream = TcpStream::connect(&address).expect("connect relay");
    stream.set_nodelay(true).ok();
    stream
        .write_all(b"SGLINK-JOIN test-room\n")
        .expect("join room");
    stream.flush().ok();
    std::thread::sleep(Duration::from_millis(300));

    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake via relay");

    // 4) 推一帧 → PC 侧应收到并解码
    let mut encoder = Encoder::new().expect("encoder");
    let yuv = video::YuvFrame::test_pattern(320, 568, 1);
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

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = None;
    while Instant::now() < deadline {
        if let Some(frame) = service.take_media() {
            received = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let snapshot = service.snapshot();
    service.stop();
    let frame = received.expect("经中继应收到镜像帧");
    assert_eq!(frame.width, 320);
    assert!(!frame.payload.is_empty());
    assert!(snapshot.connected, "中继会话应处于已连接状态");
}
