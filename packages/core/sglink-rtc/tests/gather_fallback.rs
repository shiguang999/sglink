// SPDX-License-Identifier: AGPL-3.0-or-later
//! 回归：STUN 不可达 / gathering 超时 → `create_offer` 不再报 `GatherTimeout`，
//! 而是带着已收集到的候选（host）继续，双方仍能连通并收发 DataChannel 文本。

use std::time::{Duration, Instant};

use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};

#[tokio::test]
async fn gather_timeout_falls_back_to_collected_candidates() {
    // 192.0.2.1 = TEST-NET-1（不可达）：STUN 收不到响应 → gathering 等到 gather_timeout。
    let config = RtcConfig::l2("192.0.2.1").with_gather_timeout(Duration::from_millis(800));
    let a = RtcPeer::new(config.clone()).await.expect("peer a");
    let b = RtcPeer::new(config).await.expect("peer b");

    let offer = tokio::time::timeout(Duration::from_secs(10), a.create_offer())
        .await
        .expect("create_offer 不应卡住")
        .expect("gather 超时应降级而不是报错");
    assert!(offer.contains("typ host"), "offer 应含 host 候选");
    let answer = tokio::time::timeout(Duration::from_secs(10), b.accept_offer(&offer))
        .await
        .expect("accept_offer 不应卡住")
        .expect("answer 也应在 gather 超时后降级");
    a.accept_answer(&answer).await.expect("accept_answer");

    let mut connected = false;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        match tokio::time::timeout(Duration::from_millis(300), a.recv()).await {
            Ok(Some(PeerEvent::Connected)) => {
                connected = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    assert!(connected, "降级候选（host）应仍能连通");

    // DataChannel 打开后发一条文本，对端能收到。
    let mut open = false;
    for _ in 0..50 {
        if a.is_channel_open() {
            open = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(open, "DataChannel 应打开");
    a.send_text("fallback").await.expect("send_text");
    let mut got = false;
    let recv_started = Instant::now();
    while recv_started.elapsed() < Duration::from_secs(5) {
        match tokio::time::timeout(Duration::from_millis(300), b.recv()).await {
            Ok(Some(PeerEvent::Data { binary, data })) if !binary && data == b"fallback" => {
                got = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    assert!(got, "对端应收到 DataChannel 文本");
    let _ = a.close().await;
    let _ = b.close().await;
}
