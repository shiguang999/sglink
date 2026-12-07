// SPDX-License-Identifier: AGPL-3.0-or-later
//! Link probe: connect to a SgLink peer over TCP, handshake, exchange events.
//!
//! Usage:
//!   link_probe connect <host:port> [text]   # PC role: connect, send clipboard (+notification), print events
//!   link_probe listen  <port>               # phone role: accept, send battery+clipboard+notification

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use sglink_interconnect::channel::{Link, LinkMessage, read_message};
use sglink_interconnect::{InterconnectEvent, InterconnectHello, LinkRole, PhoneCapabilities};

fn hello(role: LinkRole) -> InterconnectHello {
    let (id, name) = if role == LinkRole::Pc {
        ("ffeeddccbbaa99887766554433221100", "sglink-pc")
    } else {
        ("00112233445566778899aabbccddeeff", "android-phone")
    };
    let mut hello = InterconnectHello::new(role, id, name);
    hello.phone = PhoneCapabilities::android();
    hello
}

fn connect(addr: &str, send_text: Option<&str>) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok();
    let link = Link::handshake(&mut stream, &hello(LinkRole::Pc)).expect("handshake");
    println!(
        "[probe] connected, peer role={:?} name={}",
        link.peer_role, link.peer.name
    );
    if let Some(text) = send_text {
        link.send_event(
            &mut stream,
            &InterconnectEvent::ClipboardText(text.to_string()),
        )
        .expect("send clipboard");
        println!("[probe] sent clipboard: {text}");
    } else {
        let _ = link.send_event(
            &mut stream,
            &InterconnectEvent::ClipboardText("hello from probe".into()),
        );
        let _ = link.send_event(
            &mut stream,
            &InterconnectEvent::Notification(sglink_interconnect::NotificationEvent {
                app: "probe".into(),
                title: "linked".into(),
                body: "probe".into(),
                posted_at_ms: 0,
            }),
        );
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        match read_message(&mut stream) {
            Ok(Some(LinkMessage::Event(event))) => println!("[probe] event: {event:?}"),
            Ok(Some(_)) => {}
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

fn listen(port: u16) {
    let listener = TcpListener::bind(("0.0.0.0", port)).expect("bind");
    println!("[probe] phone role listening on {port}");
    let (mut stream, from) = listener.accept().expect("accept");
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok();
    let link = Link::handshake_responder(&mut stream, &hello(LinkRole::Phone)).expect("handshake");
    println!("[probe] accepted {from}, peer role={:?}", link.peer_role);
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let _ = link.send_event(
        &mut out,
        &InterconnectEvent::Battery {
            level_percent: 64,
            charging: true,
        },
    );
    let _ = link.send_event(
        &mut out,
        &InterconnectEvent::ClipboardText("clipboard from phone".into()),
    );
    let _ = link.send_event(
        &mut out,
        &InterconnectEvent::Notification(sglink_interconnect::NotificationEvent {
            app: "wechat".into(),
            title: "new message".into(),
            body: "hello from android".into(),
            posted_at_ms: 1,
        }),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    while std::time::Instant::now() < deadline {
        match read_message(&mut stream) {
            Ok(Some(LinkMessage::Event(event))) => println!("[probe] phone got: {event:?}"),
            Ok(Some(_)) => {}
            Ok(None) => {
                println!("[probe] pc closed");
                break;
            }
            Err(err) => {
                println!("[probe] link ended: {err}");
                break;
            }
        }
    }
    let _ = Read::read(&mut &b""[..], &mut []);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("connect") => connect(args.get(2).expect("addr"), args.get(3).map(String::as_str)),
        Some("listen") => listen(args.get(2).and_then(|v| v.parse().ok()).unwrap_or(19176)),
        _ => {
            eprintln!("usage: link_probe connect <host:port> [text] | listen <port>");
            std::process::exit(2);
        }
    }
}
