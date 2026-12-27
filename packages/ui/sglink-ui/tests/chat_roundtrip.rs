// SPDX-License-Identifier: AGPL-3.0-or-later
//! 聊天链路测试：LinkService 发送 → 对端收到 Chat；对端发送 → LinkService 收到并进快照。

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{ChatMessage, Inbound, Link, receive_inbound, send_chat};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_ui::link_service::LinkService;

#[test]
fn chat_both_directions() {
    let service = LinkService::new();
    // 固定端口 19212 在全量 `cargo test --workspace` 并行时偶发被占用（start 失败后
    // 客户端握到别的监听者 → peer closed during handshake）。改为临时端口探测。
    // 端口 0 = 让内核分配，再从 snapshot 读实际端口：避免「先抢一个临时端口再重绑」
    // 在并发测试间被复用的竞态（曾导致 CI/本机偶发 peer closed during handshake）。
    service.start(0, "ffeeddccbbaa99887766554433221100".to_string());
    std::thread::sleep(Duration::from_millis(200));
    assert!(service.snapshot().listening);
    let port = service.snapshot().port;
    assert!(port > 0, "监听端口应已分配");

    // 手机端连接
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_nodelay(true).ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .ok();
    let mut hello =
        InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "phone");
    hello.phone.clipboard = true;
    Link::handshake(&mut stream, &hello).expect("handshake");
    std::thread::sleep(Duration::from_millis(150));

    // PC → 手机
    assert!(service.send_chat("hello from pc"), "PC 发送聊天应成功");
    let mut received: Option<ChatMessage> = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Chat(message))) => {
                received = Some(message);
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    let received = received.expect("手机端应收到聊天消息");
    assert_eq!(received.body, "hello from pc");

    // 手机 → PC
    send_chat(
        &mut stream,
        &ChatMessage::new("phone", "hi from phone", 1_700_000_000_000),
    )
    .expect("send chat");
    stream.flush().ok();

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut arrived = None;
    while Instant::now() < deadline {
        let snapshot = service.snapshot();
        if let Some(line) = snapshot
            .chats
            .iter()
            .find(|line| line.body == "hi from phone")
        {
            arrived = Some(line.clone());
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    service.stop();
    let arrived = arrived.expect("PC 端应收到手机聊天");
    assert!(!arrived.outgoing);
    assert_eq!(arrived.sender, "phone");
}
