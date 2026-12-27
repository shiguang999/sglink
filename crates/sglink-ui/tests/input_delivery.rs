// SPDX-License-Identifier: AGPL-3.0-or-later
//! 反向控制输入事件投递测试：LinkService 发送 → 对端收到 InputEvent。

use std::net::TcpStream;
use std::time::{Duration, Instant};

use sglink_interconnect::channel::{Inbound, InputEvent, Link, receive_inbound, send_input};
use sglink_interconnect::{InterconnectHello, LinkRole};
use sglink_ui::link_service::LinkService;

#[test]
fn input_events_are_delivered() {
    let service = LinkService::new();
    // 用临时端口：固定端口在 CI/并行测试机器上可能被占用或处于 TIME_WAIT，导致
    // `LinkService::start` 未真正监听、客户端握到别的监听者（peer closed during handshake）。
    // 端口 0 = 让内核分配，再从 snapshot 读实际端口：避免「先抢一个临时端口再重绑」
    // 在并发测试间被复用的竞态（曾导致 CI/本机偶发 peer closed during handshake）。
    service.start(0, "ffeeddccbbaa99887766554433221100".to_string());
    std::thread::sleep(Duration::from_millis(200));
    assert!(service.snapshot().listening);
    let port = service.snapshot().port;
    assert!(port > 0, "监听端口应已分配");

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

    // PC → 手机：LinkService 发送点击
    assert!(service.send_input_tap(0.25, 0.75), "发送点击应成功");
    let mut seen = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match receive_inbound(&mut stream, None) {
            Ok(Some(Inbound::Input(event))) => {
                seen = Some(event);
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    let seen = seen.expect("手机端应收到输入事件");
    match seen {
        InputEvent::Tap { x, y } => {
            assert!((x - 0.25).abs() < 0.001);
            assert!((y - 0.75).abs() < 0.001);
        }
        other => panic!("期望 Tap，实际 {other:?}"),
    }

    // 手机 → PC：对端发滑动，LinkService 应记录到日志
    send_input(
        &mut stream,
        &InputEvent::Swipe {
            from_x: 0.1,
            from_y: 0.2,
            to_x: 0.9,
            to_y: 0.8,
            duration_ms: 300,
        },
    )
    .expect("send swipe");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut logged = false;
    while Instant::now() < deadline {
        let snapshot = service.snapshot();
        if snapshot
            .logs
            .iter()
            .any(|line| line.starts_with("控制事件"))
        {
            logged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    service.stop();
    assert!(logged, "服务端应记录控制事件日志");
}
