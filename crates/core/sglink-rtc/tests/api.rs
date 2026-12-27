// SPDX-License-Identifier: AGPL-3.0-or-later
//! `RtcPeer` 的轻量 API 约定测试（不建立跨 peer 连接，不依赖网络时序）。

use sglink_rtc::{
    IceServer, PeerError, PeerEvent, RTCIceTransportPolicy, Reliability, RtcConfig, RtcPeer,
};

#[test]
fn rtc_peer_is_send_and_sync() {
    // 上层（sglink-link 等）需要把 RtcPeer 放进 Arc 并跨 tokio task 共享。
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RtcPeer>();
    assert_send_sync::<RtcConfig>();
    assert_send_sync::<PeerError>();
}

#[test]
fn config_builders_are_applied() {
    let loopback = RtcConfig::loopback();
    assert!(loopback.ice_servers.is_empty());
    assert_eq!(loopback.udp_addrs, vec!["127.0.0.1:0".to_owned()]);
    assert_eq!(loopback.ice_transport_policy, RTCIceTransportPolicy::All);
    assert!(loopback.data_channel_only);
    assert_eq!(loopback.channel_label, "sglink");
    assert!(loopback.ordered);
    assert_eq!(loopback.reliability, Reliability::Reliable);

    // Default = lan：0.0.0.0:0、无 STUN/TURN、All。
    let lan = RtcConfig::default();
    assert_eq!(lan.udp_addrs, vec!["0.0.0.0:0".to_owned()]);
    assert!(lan.ice_servers.is_empty());

    // L2：只有 STUN 9585，不带 TURN 凭据，策略 All。
    let l2 = RtcConfig::l2("stun.example.com");
    assert_eq!(l2.ice_servers.len(), 1);
    assert_eq!(l2.ice_servers[0].urls, vec!["stun:stun.example.com:9585"]);
    assert!(l2.ice_servers[0].username.is_empty());
    assert!(l2.ice_servers[0].credential.is_empty());
    assert_eq!(l2.ice_transport_policy, RTCIceTransportPolicy::All);

    // L4：TURN 控制 9585/UDP（中继 9586/UDP）+ 凭据 + 强制 Relay。
    let l4 = RtcConfig::l4("turn.example.com", "alice", "secret");
    assert_eq!(l4.ice_servers.len(), 1);
    assert_eq!(
        l4.ice_servers[0].urls,
        vec!["turn:turn.example.com:9585?transport=udp"]
    );
    assert_eq!(l4.ice_servers[0].username, "alice");
    assert_eq!(l4.ice_servers[0].credential, "secret");
    assert_eq!(l4.ice_transport_policy, RTCIceTransportPolicy::Relay);

    // 自定义 URL / 追加服务器 / 媒体开关 / 可靠性。
    let cfg = RtcConfig::lan()
        .with_ice_server(IceServer::stun("stun.example.com"))
        .with_ice_server(IceServer::turn_url(
            "turn:turn.example.com:3478?transport=udp",
            "bob",
            "pw",
        ))
        .with_channel_label("input")
        .with_reliability(false, Reliability::MaxRetransmits(0))
        .with_media(true)
        .with_gather_timeout(std::time::Duration::from_secs(3))
        .with_send_buffer_limit(64 * 1024);
    assert_eq!(cfg.ice_servers.len(), 2);
    assert_eq!(cfg.channel_label, "input");
    assert!(!cfg.ordered);
    assert_eq!(cfg.reliability, Reliability::MaxRetransmits(0));
    assert!(!cfg.data_channel_only);
    assert!(cfg.media_enabled());
    assert_eq!(cfg.gather_timeout, std::time::Duration::from_secs(3));
    assert_eq!(cfg.send_buffer_limit, Some(64 * 1024));
}

#[tokio::test]
async fn send_before_channel_open_is_rejected() {
    let peer = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("create peer");
    assert!(!peer.is_connected());
    assert!(!peer.is_channel_open());
    assert!(!peer.is_closed());
    assert!(matches!(
        peer.send_text("too early").await,
        Err(PeerError::ChannelNotOpen)
    ));
    assert!(matches!(
        peer.send_bytes(&[1, 2, 3]).await,
        Err(PeerError::ChannelNotOpen)
    ));

    // create_offer 会创建 DataChannel 并等 gathering 完成，但通道尚未打开。
    let offer = peer.create_offer().await.expect("create offer");
    assert!(offer.contains("m=application"), "offer:\n{offer}");
    assert!(offer.contains("a=candidate:"), "offer:\n{offer}");
    assert!(!peer.is_channel_open());
    assert!(matches!(
        peer.send_text("still too early").await,
        Err(PeerError::ChannelNotOpen)
    ));

    peer.close().await.expect("close");
    assert!(peer.is_closed());
    assert!(!peer.is_connected());
    assert!(matches!(
        peer.send_text("after close").await,
        Err(PeerError::ChannelNotOpen)
    ));

    // close() 后事件流先投递剩余事件（含 Closed），然后返回 None。
    let mut tail = Vec::new();
    while let Some(event) = peer.recv().await {
        tail.push(event);
    }
    assert!(
        tail.iter().any(|e| matches!(e, PeerEvent::Closed)),
        "Closed event missing: {tail:?}"
    );
}

#[tokio::test]
async fn accept_answer_without_offer_is_rejected() {
    let peer = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("create peer");
    assert!(matches!(
        peer.accept_answer("v=0\r\n").await,
        Err(PeerError::NoPendingOffer)
    ));
    peer.close().await.expect("close");
}

#[tokio::test]
async fn malformed_offer_is_reported_as_sdp_error() {
    let peer = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("create peer");
    assert!(matches!(
        peer.accept_offer("this is not an SDP").await,
        Err(PeerError::Sdp(_))
    ));
    peer.close().await.expect("close");
}

#[tokio::test]
async fn media_tracks_require_media_enabled() {
    let peer = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("create peer");
    assert!(matches!(
        peer.add_opus_track("audio").await,
        Err(PeerError::MediaDisabled)
    ));
    assert!(matches!(
        peer.add_h264_track("video").await,
        Err(PeerError::MediaDisabled)
    ));
    peer.close().await.expect("close");
}
