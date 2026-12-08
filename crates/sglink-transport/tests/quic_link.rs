// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end QUIC test: two real endpoints, handshake, events and a file over
//! the same interconnect channel that runs over TCP.

use std::net::SocketAddr;
use std::path::Path;

use sglink_interconnect::channel::{Inbound, receive_inbound, send_file_raw};
use sglink_interconnect::{
    InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent, PhoneCapabilities,
};
use sglink_transport::{
    accept, client_endpoint, connect, handshake_initiator, handshake_responder, server_endpoint,
};

fn phone_hello() -> InterconnectHello {
    let mut hello = InterconnectHello::new(
        LinkRole::Phone,
        "00112233445566778899aabbccddeeff",
        "quic-phone",
    );
    hello.phone = PhoneCapabilities::android();
    hello
}

fn pc_hello() -> InterconnectHello {
    InterconnectHello::new(LinkRole::Pc, "ffeeddccbbaa99887766554433221100", "quic-pc")
}

#[test]
fn quic_handshake_clipboard_and_file() {
    let save_dir = std::env::temp_dir().join(format!("quic-recv-{}", std::process::id()));
    std::fs::create_dir_all(&save_dir).expect("save dir");
    let server = server_endpoint("127.0.0.1:0".parse().expect("addr")).expect("server endpoint");
    let addr: SocketAddr = server.local_addr().expect("local addr");

    let server_dir = save_dir.clone();
    let server_thread = std::thread::spawn(move || {
        let (_connection, mut stream) = accept(&server).expect("accept");
        let link = handshake_responder(&mut stream, &phone_hello()).expect("responder handshake");
        assert_eq!(link.peer_role, LinkRole::Pc);

        let mut clipboard: Option<String> = None;
        let mut file_size = 0u64;
        while clipboard.is_none() || file_size == 0 {
            match receive_inbound(&mut stream, Some(&server_dir)).expect("read") {
                Some(Inbound::Event(InterconnectEvent::ClipboardText(text))) => {
                    clipboard = Some(text)
                }
                Some(Inbound::File { size, .. }) => {
                    file_size = size;
                }
                Some(_) => {}
                None => break,
            }
        }
        link.send_event(
            &mut stream,
            &InterconnectEvent::Battery {
                level_percent: 55,
                charging: true,
            },
        )
        .expect("reply battery");
        link.send_event(
            &mut stream,
            &InterconnectEvent::Notification(NotificationEvent {
                app: "quic".into(),
                title: "phone".into(),
                body: "hello quic".into(),
                posted_at_ms: 0,
            }),
        )
        .expect("reply notification");
        // Give the client a moment to drain the replies before this thread
        // (and with it the QUIC connection handle) is dropped.
        std::thread::sleep(std::time::Duration::from_millis(800));
        (clipboard, file_size)
    });

    let client = client_endpoint().expect("client endpoint");
    let (_conn, mut stream) = connect(&client, addr).expect("connect");
    let link = handshake_initiator(&mut stream, &pc_hello()).expect("initiator handshake");
    assert_eq!(link.peer_role, LinkRole::Phone);

    link.send_event(
        &mut stream,
        &InterconnectEvent::ClipboardText("quic clipboard".into()),
    )
    .expect("send clipboard");
    let payload = std::env::temp_dir().join(format!("quic-link-{}.bin", std::process::id()));
    std::fs::write(&payload, vec![7u8; 64 * 1024]).expect("write payload");
    send_file_raw(&mut stream, Path::new(&payload), 5).expect("send file");

    let mut battery = None;
    let mut notification = None;
    while battery.is_none() || notification.is_none() {
        match receive_inbound(&mut stream, Some(&save_dir)).expect("read reply") {
            Some(Inbound::Event(InterconnectEvent::Battery {
                level_percent,
                charging,
            })) => {
                battery = Some((level_percent, charging));
            }
            Some(Inbound::Event(InterconnectEvent::Notification(n))) => notification = Some(n.body),
            Some(_) => {}
            None => break,
        }
    }
    let (clipboard, file_size) = server_thread.join().expect("server thread");
    std::fs::remove_file(&payload).ok();

    assert_eq!(clipboard.as_deref(), Some("quic clipboard"));
    assert_eq!(file_size, 64 * 1024);
    assert_eq!(battery, Some((55, true)));
    assert_eq!(notification.as_deref(), Some("hello quic"));
}
