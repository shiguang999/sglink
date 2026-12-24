// SPDX-License-Identifier: AGPL-3.0-or-later
//! 媒体轨最小 smoke（可选能力）：`TrackLocalStaticSample` 发送 Opus / H.264 样本。
//!
//! 两个 peer 都开启媒体模式（`RtcConfig::with_media(true)`，注册 webrtc-rs 默认编解码器
//! 与 interceptor）。A 添加一条 Opus 音轨 + 一条 H.264 视频轨 → offer/answer → B 通过
//! `recv_track()` 拿到两条 `TrackRemote` → A 写入一个 Opus 包和一个 H.264 Annex-B IDR
//! 帧 → B 从 `TrackRemoteEvent::OnRtpPacket` 收到对应 RTP 负载并断言。
//!
//! 这里只验证「样本 → RTP 打包 → 本机回环 → 对端 TrackRemote」链路；未验证真实
//! 编解码、浏览器互通、NACK/PLI 恢复与拥塞控制。

use std::sync::Arc;
use std::time::{Duration, Instant};

use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer, RtpCodecKind, TrackRemote, TrackRemoteEvent};
use tokio::time::timeout;

mod common;
use common::{DEADLINE, recv_until};

/// 从远端轨读取第一个 RTP 包并返回其负载（跳过 OnOpen 等非 RTP 事件）。
async fn recv_payload(track: &Arc<dyn TrackRemote>) -> Vec<u8> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for RTP packet");
        match timeout(remaining, track.poll()).await {
            Ok(Some(TrackRemoteEvent::OnRtpPacket(packet))) => return packet.payload.to_vec(),
            Ok(Some(_)) => continue,
            Ok(None) => panic!("remote track ended before delivering an RTP packet"),
            Err(_) => panic!("timed out waiting for RTP packet"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_sample_audio_and_video_tracks_loopback() {
    let config = RtcConfig::loopback().with_media(true);
    let a = RtcPeer::new(config.clone()).await.expect("A: create peer");
    let b = RtcPeer::new(config).await.expect("B: create peer");

    let audio = a.add_opus_track("audio").await.expect("A: add Opus track");
    let video = a.add_h264_track("video").await.expect("A: add H.264 track");

    let offer = a.create_offer().await.expect("A: create offer");
    assert!(
        offer.contains("m=audio"),
        "offer should have audio m-line:\n{offer}"
    );
    assert!(
        offer.contains("m=video"),
        "offer should have video m-line:\n{offer}"
    );
    assert!(
        offer.contains("m=application"),
        "offer should still have the DataChannel m-line:\n{offer}"
    );
    assert!(
        offer.contains("opus"),
        "offer should negotiate Opus:\n{offer}"
    );
    assert!(
        offer.contains("H264"),
        "offer should negotiate H264:\n{offer}"
    );

    let answer = b.accept_offer(&offer).await.expect("B: accept offer");
    a.accept_answer(&answer).await.expect("A: accept answer");

    let mut a_events = Vec::new();
    let mut b_events = Vec::new();
    recv_until(&a, "A Connected", &mut a_events, |event| {
        matches!(event, PeerEvent::Connected)
    })
    .await;
    recv_until(&b, "B Connected", &mut b_events, |event| {
        matches!(event, PeerEvent::Connected)
    })
    .await;

    // webrtc-rs 的 `on_track` 在**首个 RTP 包到达**时触发（track open），因此先写入样本，
    // 再等待 B 的 `recv_track()`；绑定完成前 `write_sample` 会失败，所以循环重试。
    let audio_payload = [0xF8_u8, 0xFF, 0xFE];
    let video_annexb = [0x00_u8, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21];
    let deadline = Instant::now() + DEADLINE;
    let mut audio_remote: Option<Arc<dyn TrackRemote>> = None;
    let mut video_remote: Option<Arc<dyn TrackRemote>> = None;
    while audio_remote.is_none() || video_remote.is_none() {
        // 绑定前写入失败是预期行为；一旦协商完成就会成功并开始发 RTP。
        let _ = audio
            .write_sample(&audio_payload, Duration::from_millis(20))
            .await;
        let _ = video
            .write_sample(&video_annexb, Duration::from_millis(33))
            .await;

        if let Ok(Some(track)) = timeout(Duration::from_millis(50), b.recv_track()).await {
            match track.kind().await {
                RtpCodecKind::Audio => audio_remote = Some(track),
                RtpCodecKind::Video => video_remote = Some(track),
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for remote audio+video tracks (audio={}, video={})",
            audio_remote.is_some(),
            video_remote.is_some()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let audio_remote = audio_remote.expect("audio track");
    let video_remote = video_remote.expect("video track");

    let got_audio = recv_payload(&audio_remote).await;
    let got_video = recv_payload(&video_remote).await;

    // Opus 一个包 = 一个 RTP 负载，原样到达。
    assert_eq!(got_audio, audio_payload, "Opus payload mismatch");
    // H264 payloader 去掉 Annex-B 起始码，RTP 负载是 NAL 单元本身。
    assert_eq!(
        got_video,
        video_annexb[4..],
        "H264 NAL payload mismatch (Annex-B start code should be stripped)"
    );

    a.close().await.expect("A: close");
    b.close().await.expect("B: close");
}
