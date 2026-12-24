// SPDX-License-Identifier: AGPL-3.0-or-later
//! `RtcPeer` 的轻量 API 约定测试（不建立连接，不依赖网络时序）。

use std::time::Duration;

use sglink_rtc::{PeerConfig, PeerError, PeerEvent, Reliability, RtcPeer};

#[test]
fn send_before_channel_open_is_rejected() {
    let mut peer = RtcPeer::new(PeerConfig::loopback()).expect("create peer");
    assert!(peer.channel_id().is_none());
    assert!(!peer.is_connected());
    assert!(matches!(
        peer.send_text("too early"),
        Err(PeerError::ChannelNotOpen)
    ));
    assert!(matches!(
        peer.send_binary(&[1, 2, 3]),
        Err(PeerError::ChannelNotOpen)
    ));
    // poll 在没有任何对端时不应报错；ICE 会进入 Checking 并等待远端候选。
    let events = peer.poll(Duration::from_millis(10)).expect("poll");
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, PeerEvent::Connected | PeerEvent::Data { .. })),
        "unexpected events: {events:?}"
    );
}

#[test]
fn accept_answer_without_offer_is_rejected() {
    let mut peer = RtcPeer::new(PeerConfig::loopback()).expect("create peer");
    assert!(matches!(
        peer.accept_answer("v=0\r\n"),
        Err(PeerError::NoPendingOffer)
    ));
}

#[test]
fn malformed_offer_is_reported_as_sdp_error() {
    let mut peer = RtcPeer::new(PeerConfig::loopback()).expect("create peer");
    assert!(matches!(
        peer.accept_offer("this is not an SDP"),
        Err(PeerError::Sdp(_))
    ));
}

#[test]
fn config_builders_are_applied() {
    let cfg = PeerConfig::new("127.0.0.1:0".parse().expect("addr"))
        .with_channel_label("input")
        .with_reliability(false, Reliability::MaxRetransmits { retransmits: 0 })
        .with_advertised_addrs(["127.0.0.1:45678".parse().expect("addr")]);

    assert_eq!(cfg.channel_label, "input");
    assert!(!cfg.ordered);
    assert_eq!(
        cfg.reliability,
        Reliability::MaxRetransmits { retransmits: 0 }
    );
    assert_eq!(cfg.advertised_addrs.len(), 1);

    let peer = RtcPeer::new(cfg).expect("create peer with explicit candidate");
    // advertised_addrs 指定了 host 候选；socket 本身仍绑定在临时端口上。
    assert_ne!(peer.local_addr().port(), 45678);
    assert_ne!(peer.local_addr().port(), 0);
}
