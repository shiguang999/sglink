// SPDX-License-Identifier: AGPL-3.0-or-later
//! 互联媒体帧链路的端到端测试：PC 端监听 + 手机端推流，验证 Media 帧可送达。

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use sglink_interconnect::channel::{Inbound, Link, MediaPacket, receive_inbound, send_media};
use sglink_interconnect::{InterconnectHello, LinkRole};

#[test]
fn media_frames_are_delivered() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();

    let pc = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .ok();
        let hello = InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "pc");
        Link::handshake_responder(&mut stream, &hello).expect("responder handshake");
        let mut received = 0;
        while received < 3 {
            match receive_inbound(&mut stream, None) {
                Ok(Some(Inbound::Media(packet))) => {
                    assert_eq!(packet.codec, 1);
                    assert!(!packet.payload.is_empty());
                    received += 1;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(sglink_interconnect::channel::ChannelError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(error) => panic!("receive error: {error}"),
            }
        }
        received
    });

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_nodelay(true).ok();
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake");
    for index in 0..3u64 {
        let packet = MediaPacket {
            codec: 1,
            flags: if index == 0 { 1 } else { 0 },
            width: 320,
            height: 568,
            pts_ms: index * 33,
            payload: vec![0u8; 1024],
        };
        send_media(&mut stream, &packet).expect("send media");
        stream.flush().ok();
    }

    let received = pc.join().expect("pc thread");
    assert_eq!(received, 3, "应收到 3 帧媒体数据");
}
