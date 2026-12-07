// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fake phone interconnect peer over TCP (for PC-side E2E without a device).
//!
//! Usage: tcp_phone <listen-port> [seconds]
//! Prints every event it receives and replies with a battery + notification.

use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{Link, LinkMessage, read_message, send_file_raw, write_message};
use sglink_interconnect::{
    DiscoveryAnnouncement, DiscoverySocket, FileReceiver, InterconnectEvent, InterconnectHello,
    LinkRole, PhoneCapabilities,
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

    let listener = {
        let mut attempts = 0;
        loop {
            match TcpListener::bind(("0.0.0.0", port)) {
                Ok(listener) => break listener,
                Err(err) if attempts < 70 => {
                    println!("bind {port} failed ({err}), retrying");
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(500));
                }
                Err(err) => panic!("bind tcp: {err}"),
            }
        }
    };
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
                        // Send our file to the PC (200 KiB deterministic payload).
                        let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
                        let send_path = std::path::Path::new("/tmp/fake_phone_file.bin");
                        std::fs::write(send_path, &payload).ok();
                        match send_file_raw(&mut stream, send_path, 7) {
                            Ok(size) => println!("sent file fake_phone_file.bin ({size} bytes)"),
                            Err(err) => println!("file send failed: {err}"),
                        }
                        let mut receiver: Option<FileReceiver> = None;
                        let connected_at = Instant::now();
                        stream
                            .set_read_timeout(Some(Duration::from_millis(200)))
                            .ok();
                        loop {
                            if connected_at.elapsed() > Duration::from_secs(seconds) {
                                println!("lifetime reached, closing link");
                                break;
                            }
                            match read_message(&mut stream) {
                                Err(err) => {
                                    if let sglink_interconnect::channel::ChannelError::Io(ref io) =
                                        err
                                        && matches!(
                                            io.kind(),
                                            std::io::ErrorKind::WouldBlock
                                                | std::io::ErrorKind::TimedOut
                                        )
                                    {
                                        continue;
                                    }
                                    println!("link error: {err}");
                                    break;
                                }
                                Ok(Some(LinkMessage::Event(InterconnectEvent::FileStart {
                                    transfer_id,
                                    name,
                                    size,
                                    blake3,
                                }))) => {
                                    println!("file start: {name} ({size} bytes)");
                                    receiver = Some(FileReceiver::new(name, size, blake3));
                                    let _ = transfer_id;
                                }
                                Ok(Some(LinkMessage::Event(InterconnectEvent::FileChunk {
                                    transfer_id,
                                    offset,
                                    data,
                                }))) => {
                                    let _ = transfer_id;
                                    if let Some(active) = receiver.as_mut()
                                        && let Err(err) = active.push(1, offset, &data)
                                    {
                                        println!("chunk error: {err}");
                                    }
                                }
                                Ok(Some(LinkMessage::Event(InterconnectEvent::FileEnd {
                                    ..
                                }))) => {
                                    if let Some(done) = receiver.take() {
                                        match done.finish() {
                                            Ok((name, bytes)) => {
                                                std::fs::create_dir_all("/tmp/phone-recv").ok();
                                                let path = std::path::Path::new("/tmp/phone-recv")
                                                    .join(&name);
                                                std::fs::write(&path, &bytes).ok();
                                                println!(
                                                    "received file: {} ({} bytes)",
                                                    path.display(),
                                                    bytes.len()
                                                );
                                            }
                                            Err(err) => println!("file verify failed: {err}"),
                                        }
                                    }
                                }
                                Ok(Some(LinkMessage::Event(event))) => println!("event: {event:?}"),
                                Ok(Some(_)) => {}
                                Ok(None) => break,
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
