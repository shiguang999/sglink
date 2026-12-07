// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fake phone interconnect peer over TCP (for PC-side E2E without a device).
//!
//! Usage: tcp_phone <listen-port> [seconds]
//! Prints every event it receives and replies with a battery + notification.

use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{Link, LinkMessage, read_message, write_message};
use sglink_interconnect::{
    DiscoveryAnnouncement, DiscoverySocket, InterconnectEvent, InterconnectHello, LinkRole,
    PhoneCapabilities,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(19176);
    let seconds: u64 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(60);

    // Announce over UDP discovery so a PC can find and auto-connect to us.
    {
        let announce = DiscoveryAnnouncement::new(
            LinkRole::Phone,
            "00112233445566778899aabbccddeeff",
            "fake-phone",
            port,
        );
        let announce_secs = seconds + 5;
        std::thread::spawn(move || {
            let Ok(socket) = DiscoverySocket::bind(0) else {
                return;
            };
            let target: SocketAddr = "255.255.255.255:1716".parse().unwrap();
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(announce_secs) {
                let _ = socket.announce(&announce, target);
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    let listener = TcpListener::bind(("0.0.0.0", port)).expect("bind tcp");
    listener.set_nonblocking(true).expect("nonblocking");
    println!("tcp phone peer listening on {port} for {seconds}s");
    let started = Instant::now();
    let mut hello = InterconnectHello::new(
        LinkRole::Phone,
        "00112233445566778899aabbccddeeff",
        "fake-phone",
    );
    hello.phone = PhoneCapabilities::android();
    while started.elapsed() < Duration::from_secs(seconds) {
        match listener.accept() {
            Ok((mut stream, from)) => {
                stream.set_nonblocking(false).expect("blocking");
                println!("connected from {from}");
                match Link::handshake_responder(&mut stream, &hello) {
                    Ok(link) => {
                        println!(
                            "handshake ok, peer role={:?} name={}",
                            link.peer_role, link.peer.name
                        );
                        let _ = write_message(
                            &mut stream,
                            &LinkMessage::Event(InterconnectEvent::Battery {
                                level_percent: 88,
                                charging: false,
                            }),
                        );
                        let _ = write_message(
                            &mut stream,
                            &LinkMessage::Event(InterconnectEvent::ClipboardText(
                                "from phone".into(),
                            )),
                        );
                        let _ = write_message(
                            &mut stream,
                            &LinkMessage::Event(InterconnectEvent::Notification(
                                sglink_interconnect::NotificationEvent {
                                    app: "chat".into(),
                                    title: "phone notification".into(),
                                    body: "from fake phone".into(),
                                    posted_at_ms: 1,
                                },
                            )),
                        );
                        loop {
                            match read_message(&mut stream) {
                                Ok(Some(LinkMessage::Event(event))) => println!("event: {event:?}"),
                                Ok(Some(_)) => {}
                                Ok(None) => break,
                                Err(err) => {
                                    println!("link error: {err}");
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => println!("handshake failed: {err}"),
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                println!("accept error: {err}");
                break;
            }
        }
    }
    println!("tcp phone peer done");
}
