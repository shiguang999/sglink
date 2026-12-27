// SPDX-License-Identifier: AGPL-3.0-or-later
//! 两 peer 本机回环（webrtc-rs 0.21.5，无 STUN/TURN）：
//! A offer → B answer → ICE/DTLS/SCTP 建连 → DataChannel 双向文本 + 二进制消息。
//!
//! 两个 `RtcPeer` 都在同一个 tokio runtime 内，各自用真实 UDP socket
//! （`127.0.0.1:0`）和 webrtc-rs 后台 driver；测试只交换 SDP 字符串。

use sglink_rtc::{PeerError, PeerEvent, RtcConfig, RtcPeer};

mod common;
use common::{data_count, recv_until};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_peers_loopback_data_channel() {
    let a = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("A: create peer");
    let b = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("B: create peer");

    // 1) A: offer（等 ICE gathering 完成，SDP 含 host 候选与 application m-line）。
    let offer = a.create_offer().await.expect("A: create offer");
    assert!(
        offer.contains("m=application"),
        "offer should have an application (DataChannel) m-line:\n{offer}"
    );
    assert!(
        offer.contains("a=candidate:"),
        "offer should carry a host candidate:\n{offer}"
    );

    // 2) B: answer（同样含候选）。
    let answer = b.accept_offer(&offer).await.expect("B: accept offer");
    assert!(
        answer.contains("a=candidate:"),
        "answer should carry a host candidate:\n{answer}"
    );

    // 3) A: 应用 answer，双方 driver 开始 ICE/DTLS/SCTP 建连。
    a.accept_answer(&answer).await.expect("A: accept answer");

    let mut a_events = Vec::new();
    let mut b_events = Vec::new();

    let a_open = recv_until(&a, "A ChannelOpen", &mut a_events, |event| {
        matches!(event, PeerEvent::ChannelOpen { .. })
    })
    .await;
    assert!(
        matches!(&a_open, PeerEvent::ChannelOpen { label } if label == "sglink"),
        "unexpected A ChannelOpen event: {a_open:?}"
    );

    let b_open = recv_until(&b, "B ChannelOpen", &mut b_events, |event| {
        matches!(event, PeerEvent::ChannelOpen { .. })
    })
    .await;
    assert!(
        matches!(&b_open, PeerEvent::ChannelOpen { label } if label == "sglink"),
        "unexpected B ChannelOpen event: {b_open:?}"
    );

    assert!(a.is_connected(), "A should report connected");
    assert!(b.is_connected(), "B should report connected");
    assert!(a.is_channel_open(), "A channel should be open");
    assert!(b.is_channel_open(), "B channel should be open");

    // 4) 文本：A "hello" → B；B "world" → A。
    a.send_text("hello").await.expect("A: send hello");
    recv_until(
        &b,
        "B Data hello",
        &mut b_events,
        |event| matches!(event, PeerEvent::Data { binary: false, data } if data == b"hello"),
    )
    .await;

    b.send_text("world").await.expect("B: send world");
    recv_until(
        &a,
        "A Data world",
        &mut a_events,
        |event| matches!(event, PeerEvent::Data { binary: false, data } if data == b"world"),
    )
    .await;

    // 5) 二进制：A [0,1,2,255] → B；B [9,8,7] → A。
    a.send_bytes(&[0, 1, 2, 255]).await.expect("A: send binary");
    recv_until(
        &b,
        "B Data binary",
        &mut b_events,
        |event| matches!(event, PeerEvent::Data { binary: true, data } if data == &[0, 1, 2, 255]),
    )
    .await;

    b.send_binary(&[9, 8, 7])
        .await
        .expect("B: send binary reply");
    recv_until(
        &a,
        "A Data binary",
        &mut a_events,
        |event| matches!(event, PeerEvent::Data { binary: true, data } if data == &[9, 8, 7]),
    )
    .await;

    // 6) 两边都观察到 Connected（在 ChannelOpen 之前）。
    assert!(
        a_events
            .iter()
            .any(|event| matches!(event, PeerEvent::Connected)),
        "A: Connected event missing: {a_events:?}"
    );
    assert!(
        b_events
            .iter()
            .any(|event| matches!(event, PeerEvent::Connected)),
        "B: Connected event missing: {b_events:?}"
    );

    // 双向各收到一条文本 + 一条二进制。
    assert_eq!(data_count(&a_events), 2, "A events: {a_events:?}");
    assert_eq!(data_count(&b_events), 2, "B events: {b_events:?}");

    // 7) 主动关闭：幂等、状态翻转、事件流以 Closed 收尾并结束。
    a.close().await.expect("A: close");
    b.close().await.expect("B: close");
    assert!(a.is_closed());
    assert!(b.is_closed());
    assert!(!a.is_connected());
    assert!(!a.is_channel_open());
    assert!(matches!(
        a.send_text("after close").await,
        Err(PeerError::ChannelNotOpen)
    ));

    let mut a_tail = Vec::new();
    while let Some(event) = a.recv().await {
        a_tail.push(event);
    }
    assert!(
        a_tail
            .iter()
            .any(|event| matches!(event, PeerEvent::Closed)),
        "A: Closed event missing: {a_tail:?}"
    );
}
