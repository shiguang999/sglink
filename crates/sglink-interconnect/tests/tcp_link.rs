// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end interconnect channel over a real TCP socket (no mocks).

use std::net::{TcpListener, TcpStream};
use std::thread;

use sglink_interconnect::channel::{Link, LinkMessage, read_message, write_message};
use sglink_interconnect::{
    FileOffer, InterconnectEvent, InterconnectHello, LinkRole, PhoneCapabilities,
};

fn phone_hello() -> InterconnectHello {
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "pixel");
    hello.phone = PhoneCapabilities::android();
    hello
}

fn pc_hello() -> InterconnectHello {
    InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "desk")
}

#[test]
fn tcp_handshake_and_event_exchange() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");

    let phone = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let link = Link::handshake_responder(&mut stream, &phone_hello()).expect("phone handshake");
        assert_eq!(link.peer_role, LinkRole::Pc);
        // Receive a clipboard text and a file offer from the PC.
        let mut seen = Vec::new();
        while seen.len() < 2 {
            match read_message(&mut stream).expect("read") {
                Some(LinkMessage::Event(event)) => seen.push(event),
                Some(_) => {}
                None => break,
            }
        }
        assert!(matches!(seen[0], InterconnectEvent::ClipboardText(_)));
        assert!(matches!(seen[1], InterconnectEvent::FileOffer(_)));
        // Reply with phone-only events (battery + notification).
        write_message(
            &mut stream,
            &LinkMessage::Event(InterconnectEvent::Battery {
                level_percent: 77,
                charging: true,
            }),
        )
        .unwrap();
        write_message(
            &mut stream,
            &LinkMessage::Event(InterconnectEvent::Notification(
                sglink_interconnect::NotificationEvent {
                    app: "chat".into(),
                    title: "hi".into(),
                    body: "from phone".into(),
                    posted_at_ms: 1,
                },
            )),
        )
        .unwrap();
        seen
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let link = Link::handshake(&mut stream, &pc_hello()).expect("pc handshake");
    assert_eq!(link.peer_role, LinkRole::Phone);

    link.send_event(
        &mut stream,
        &InterconnectEvent::ClipboardText("from pc".into()),
    )
    .expect("clipboard");
    link.send_event(
        &mut stream,
        &InterconnectEvent::FileOffer(FileOffer {
            name: "a.txt".into(),
            size: 4,
            blake3: None,
        }),
    )
    .expect("file offer");

    let mut replies = Vec::new();
    while replies.len() < 2 {
        match read_message(&mut stream).expect("read reply") {
            Some(LinkMessage::Event(event)) => replies.push(event),
            Some(_) => {}
            None => break,
        }
    }
    assert!(matches!(
        replies[0],
        InterconnectEvent::Battery {
            level_percent: 77,
            ..
        }
    ));
    assert!(matches!(replies[1], InterconnectEvent::Notification(_)));

    let phone_events = phone.join().expect("phone thread");
    assert_eq!(phone_events.len(), 2);
}
