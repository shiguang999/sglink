// SPDX-License-Identifier: AGPL-3.0-or-later
//! Link probe: connect to a SgLink peer over TCP, handshake, exchange events/files.
//!
//! Usage:
//!   link_probe connect <host:port> [clipboard-text] [file-to-send]
//!   link_probe listen  <port> [save-dir]
//!
//! Both roles print every inbound event and assemble incoming files on disk.

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{
    Inbound, Link, LinkMessage, receive_inbound, send_file_raw, write_message,
};
use sglink_interconnect::{
    InterconnectEvent, InterconnectHello, InterconnectSettings, LinkRole, NotificationEvent,
    PhoneCapabilities,
};

fn hello(role: LinkRole) -> InterconnectHello {
    let (id, name) = if role == LinkRole::Pc {
        ("ffeeddccbbaa99887766554433221100", "sglink-pc")
    } else {
        ("00112233445566778899aabbccddeeff", "android-phone")
    };
    let mut hello = InterconnectHello::new(role, id, name);
    hello.phone = PhoneCapabilities::android();
    hello.settings = InterconnectSettings::default();
    hello
}

fn drain(mut stream: TcpStream, save_dir: PathBuf, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, Some(&save_dir)) {
            Ok(Some(Inbound::Event(event))) => match event {
                InterconnectEvent::ClipboardText(text) => println!("[probe] clipboard: {text}"),
                InterconnectEvent::Notification(n) => {
                    println!("[probe] notification: {} | {} | {}", n.app, n.title, n.body)
                }
                InterconnectEvent::Battery {
                    level_percent,
                    charging,
                } => {
                    println!("[probe] battery: {level_percent}% charging={charging}")
                }
                other => println!("[probe] event: {other:?}"),
            },
            Ok(Some(Inbound::Input(event))) => println!("[probe] input: {event:?}"),
            Ok(Some(Inbound::Chat(message))) => {
                println!("[probe] chat: {}: {}", message.sender, message.body)
            }
            Ok(Some(Inbound::Media(packet))) => {
                println!(
                    "[probe] media frame: codec={} {}x{} {} bytes",
                    packet.codec,
                    packet.width,
                    packet.height,
                    packet.payload.len()
                )
            }
            Ok(Some(Inbound::File { path, name, size })) => {
                println!(
                    "[probe] file received: {name} ({size} bytes) -> {}",
                    path.display()
                )
            }
            Ok(None) => {
                println!("[probe] peer closed");
                break;
            }
            Err(err) => {
                println!("[probe] link ended: {err}");
                break;
            }
        }
    }
}

fn connect(addr: &str, text: Option<&str>, file: Option<&str>) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    let link = Link::handshake(&mut stream, &hello(LinkRole::Pc)).expect("handshake");
    println!(
        "[probe] connected, peer role={:?} name={}",
        link.peer_role, link.peer.name
    );
    if let Some(text) = text {
        link.send_event(
            &mut stream,
            &InterconnectEvent::ClipboardText(text.to_string()),
        )
        .expect("send clipboard");
        println!("[probe] sent clipboard: {text}");
    }
    if let Some(path) = file {
        match send_file_raw(&mut stream, std::path::Path::new(path), 11) {
            Ok(size) => println!("[probe] sent file {path} ({size} bytes)"),
            Err(err) => println!("[probe] file send failed: {err}"),
        }
    } else {
        let _ = write_message(
            &mut stream,
            &LinkMessage::Event(InterconnectEvent::Notification(NotificationEvent {
                app: "probe".into(),
                title: "linked".into(),
                body: "probe".into(),
                posted_at_ms: 0,
            })),
        );
    }
    let save = std::env::var("PROBE_SAVE_DIR").unwrap_or_else(|_| "/tmp/probe-files".into());
    drain(stream, PathBuf::from(save), 20);
}

fn listen(port: u16, save: PathBuf) {
    let listener = TcpListener::bind(("0.0.0.0", port)).expect("bind");
    println!(
        "[probe] phone role listening on {port}, saving to {}",
        save.display()
    );
    let (mut stream, from) = listener.accept().expect("accept");
    let link = Link::handshake_responder(&mut stream, &hello(LinkRole::Phone)).expect("handshake");
    println!("[probe] accepted {from}, peer role={:?}", link.peer_role);
    let _ = link.send_event(
        &mut stream,
        &InterconnectEvent::Battery {
            level_percent: 64,
            charging: true,
        },
    );
    let _ = link.send_event(
        &mut stream,
        &InterconnectEvent::ClipboardText("clipboard from phone".into()),
    );
    let _ = link.send_event(
        &mut stream,
        &InterconnectEvent::Notification(NotificationEvent {
            app: "wechat".into(),
            title: "new message".into(),
            body: "hello from android".into(),
            posted_at_ms: 1,
        }),
    );
    // Send a small deterministic file so the PC side can verify assembly.
    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 253) as u8).collect();
    let path = save.join("probe_from_phone.bin");
    std::fs::create_dir_all(&save).ok();
    if std::fs::write(&path, &payload).is_ok() {
        match send_file_raw(&mut stream, &path, 12) {
            Ok(size) => println!("[probe] sent file probe_from_phone.bin ({size} bytes)"),
            Err(err) => println!("[probe] file send failed: {err}"),
        }
        std::fs::remove_file(&path).ok();
    }
    drain(stream, save, 25);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("connect") => connect(
            args.get(2).expect("addr"),
            args.get(3).map(String::as_str),
            args.get(4).map(String::as_str),
        ),
        Some("listen") => {
            let port = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(19176);
            let save = args
                .get(3)
                .cloned()
                .unwrap_or_else(|| "/tmp/phone-recv".into());
            listen(port, PathBuf::from(save));
        }
        _ => {
            eprintln!(
                "usage: link_probe connect <host:port> [text] [file] | listen <port> [save-dir]"
            );
            std::process::exit(2);
        }
    }
}
