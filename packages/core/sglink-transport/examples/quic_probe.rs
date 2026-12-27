// SPDX-License-Identifier: AGPL-3.0-or-later
//! QUIC interconnect probe: `listen <port>` (phone/PC) or `connect <host:port>`.
//!
//! Demonstrates that the same interconnect frames/handshake/events run over
//! QUIC without changing `sglink-interconnect`.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::Inbound;
use sglink_interconnect::{
    InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent, PhoneCapabilities,
};
use sglink_transport::{
    accept, client_endpoint, connect, handshake_initiator, handshake_responder, server_endpoint,
};

fn hello(role: LinkRole) -> InterconnectHello {
    let (id, name) = match role {
        LinkRole::Pc => ("ffeeddccbbaa99887766554433221100", "quic-pc"),
        LinkRole::Phone => ("00112233445566778899aabbccddeeff", "quic-phone"),
    };
    let mut hello = InterconnectHello::new(role, id, name);
    hello.phone = PhoneCapabilities::android();
    hello
}

fn drain(mut stream: sglink_transport::QuicStream, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let dir = std::env::temp_dir().join("sglink-quic-recv");
    while Instant::now() < deadline {
        match sglink_interconnect::channel::receive_inbound(&mut stream, Some(&dir)) {
            Ok(Some(Inbound::Event(event))) => println!("[quic] event: {event:?}"),
            Ok(Some(Inbound::Input(event))) => println!("[quic] input: {event:?}"),
            Ok(Some(Inbound::Chat(message))) => {
                println!("[quic] chat: {}: {}", message.sender, message.body)
            }
            Ok(Some(Inbound::Media(packet))) => println!(
                "[quic] media: codec={} {}x{} {} bytes",
                packet.codec,
                packet.width,
                packet.height,
                packet.payload.len()
            ),
            Ok(Some(Inbound::File { name, size, .. })) => {
                println!("[quic] file: {name} ({size} bytes)")
            }
            Ok(None) => {
                println!("[quic] peer closed");
                break;
            }
            Err(err) => {
                println!("[quic] ended: {err}");
                break;
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("listen") => {
            let port: u16 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(19222);
            let endpoint = server_endpoint(SocketAddr::from(([0, 0, 0, 0], port))).expect("server");
            println!("[quic] phone role listening on udp/{port}");
            let (_conn, mut stream) = accept(&endpoint).expect("accept");
            let link =
                handshake_responder(&mut stream, &hello(LinkRole::Phone)).expect("handshake");
            println!("[quic] accepted, peer role={:?}", link.peer_role);
            link.send_event(
                &mut stream,
                &InterconnectEvent::Battery {
                    level_percent: 73,
                    charging: true,
                },
            )
            .ok();
            link.send_event(
                &mut stream,
                &InterconnectEvent::ClipboardText("clipboard from QUIC phone".into()),
            )
            .ok();
            link.send_event(
                &mut stream,
                &InterconnectEvent::Notification(NotificationEvent {
                    app: "quic".into(),
                    title: "hello".into(),
                    body: "over quic".into(),
                    posted_at_ms: 0,
                }),
            )
            .ok();
            drain(stream, 20);
        }
        Some("connect") => {
            let addr: SocketAddr = args.get(2).expect("host:port").parse().expect("addr");
            let endpoint = client_endpoint().expect("client");
            let (_conn, mut stream) = connect(&endpoint, addr).expect("connect");
            let link = handshake_initiator(&mut stream, &hello(LinkRole::Pc)).expect("handshake");
            println!("[quic] connected, peer role={:?}", link.peer_role);
            link.send_event(
                &mut stream,
                &InterconnectEvent::ClipboardText("clipboard from QUIC pc".into()),
            )
            .ok();
            drain(stream, 20);
        }
        _ => {
            eprintln!("usage: quic_probe listen <port> | connect <host:port>");
            std::process::exit(2);
        }
    }
}
