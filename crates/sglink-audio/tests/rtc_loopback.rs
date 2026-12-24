// SPDX-License-Identifier: AGPL-3.0-or-later
//! 与 `sglink-rtc` 的 Opus `SampleTrack` 回环集成测试（stretch）。
//!
//! A 用 `sglink-audio` 把 20 ms PCM 编成 Opus 包 → `SampleTrack::write_sample`
//! （Opus / PT 111）→ webrtc-rs RTP 打包 → 本机回环 → B 的 `TrackRemote` 收到 RTP
//! 负载（即原始 Opus 包）→ `sglink-audio` 解码 → 相关性 / SNR 校验。
//!
//! 只验证「真实 Opus 编码 → RTP → 解码」的本机回环；未验证浏览器互通、丢包 / NACK、
//! 抖动缓冲与音画同步（见 README「限制与遗留」）。

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{
    MAX_LAG, best_lag, channel, decode_frames, encode_frames, interleave, rms, snr_db, tone_mono,
};
use sglink_audio::{AudioConfig, OpusApplication, OpusConfig, OpusDecoder, OpusEncoder};
use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer, RtpCodecKind, TrackRemote, TrackRemoteEvent};
use tokio::time::timeout;

/// 等待 `PeerEvent::Connected`（忽略其他事件）。
async fn wait_connected(peer: &RtcPeer, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "{label}: timed out waiting for Connected"
        );
        match timeout(remaining, peer.recv()).await {
            Ok(Some(PeerEvent::Connected)) => return,
            Ok(Some(_)) => continue,
            Ok(None) => panic!("{label}: event stream ended before Connected"),
            Err(_) => panic!("{label}: timed out waiting for Connected"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opus_frames_roundtrip_over_rtc_audio_track() {
    let cfg = AudioConfig::stereo();
    let frames = 20usize;
    let total = frames * cfg.samples_per_frame();
    let mono = tone_mono(&[(440.0, 0.4), (880.0, 0.2)], total, 0);
    let pcm = interleave(&[mono.clone(), mono.clone()]);

    let mut encoder = OpusEncoder::new(
        cfg,
        OpusConfig {
            bitrate: 64_000,
            application: OpusApplication::Audio,
            ..OpusConfig::default()
        },
    )
    .expect("encoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);
    assert_eq!(packets.len(), frames);

    // 两个 peer 都开启媒体模式（data_channel_only = false，注册默认 Opus 编解码器）。
    let rtc_cfg = RtcConfig::loopback().with_media(true);
    let a = RtcPeer::new(rtc_cfg.clone()).await.expect("A: create peer");
    let b = RtcPeer::new(rtc_cfg).await.expect("B: create peer");
    let audio = a.add_opus_track("audio").await.expect("A: add Opus track");

    let offer = a.create_offer().await.expect("A: create offer");
    assert!(
        offer.contains("m=audio") && offer.contains("opus"),
        "offer should negotiate an Opus audio m-line:\n{offer}"
    );
    let answer = b.accept_offer(&offer).await.expect("B: accept offer");
    a.accept_answer(&answer).await.expect("A: accept answer");

    wait_connected(&a, "A").await;
    wait_connected(&b, "B").await;

    // webrtc-rs 的 `on_track` 在首个 RTP 包到达时才触发：先写第 0 帧并轮询 `recv_track`；
    // track 绑定前 `write_sample` 会失败，所以循环重试（可能重复发几次第 0 帧）。
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut remote: Option<Arc<dyn TrackRemote>> = None;
    while remote.is_none() {
        let _ = audio
            .write_sample(&packets[0], Duration::from_millis(20))
            .await;
        if let Ok(Some(track)) = timeout(Duration::from_millis(50), b.recv_track()).await {
            remote = Some(track);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the remote audio track"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let track = remote.expect("remote audio track");
    assert_eq!(
        track.kind().await,
        RtpCodecKind::Audio,
        "remote track must be an audio track"
    );

    // 拿到远端 track 后按序写剩余帧（每帧 20 ms）。
    for packet in &packets[1..] {
        audio
            .write_sample(packet, Duration::from_millis(20))
            .await
            .expect("A: write sample");
    }

    // 从 TrackRemote 收集 RTP 负载，直到收到最后一个包（第 frames-1 帧）。
    let mut received: Vec<Vec<u8>> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for RTP packets; got {} so far",
            received.len()
        );
        match timeout(remaining, track.poll()).await {
            Ok(Some(TrackRemoteEvent::OnRtpPacket(packet))) => {
                let payload = packet.payload.to_vec();
                let last = payload == packets[frames - 1];
                received.push(payload);
                if last {
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => panic!("remote track ended before all packets arrived"),
            Err(_) => panic!("timed out waiting for RTP packets"),
        }
    }

    // 开头是等待 track 绑定时重复写入的第 0 帧；其后应严格依次为第 1..frames-1 帧。
    let prefix = received
        .iter()
        .take_while(|p| p.as_slice() == packets[0].as_slice())
        .count();
    assert!(prefix >= 1, "first received payload should be frame 0");
    let rest = &received[prefix..];
    assert_eq!(
        rest.len(),
        frames - 1,
        "expected frames 1..{frames} after {prefix} copies of frame 0, got {} packets",
        rest.len()
    );
    for (i, payload) in rest.iter().enumerate() {
        assert_eq!(
            payload,
            &packets[i + 1],
            "RTP payload mismatch for frame {}",
            i + 1
        );
    }

    // 按实际发送顺序重建期望 PCM（prefix 个第 0 帧 + 第 1..frames-1 帧）。
    let frame_len = cfg.samples_per_frame_interleaved();
    let mut sent_packets = vec![packets[0].clone(); prefix];
    sent_packets.extend_from_slice(&packets[1..]);
    assert_eq!(sent_packets.len(), received.len());
    let mut expected_pcm = Vec::with_capacity(pcm.len() + (prefix - 1) * frame_len);
    for _ in 0..prefix {
        expected_pcm.extend_from_slice(&pcm[..frame_len]);
    }
    expected_pcm.extend_from_slice(&pcm[frame_len..]);

    // 解码收到的 RTP 负载（真实 Opus 包）并校验音频。
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let decoded = decode_frames(&mut decoder, cfg, &received);
    assert_eq!(decoded.len(), expected_pcm.len());

    let original = channel(&expected_pcm, 2, 0);
    let recovered = channel(&decoded, 2, 0);
    let (lag, corr) = best_lag(&original, &recovered, MAX_LAG);
    let snr = snr_db(&original, &recovered, lag);
    eprintln!(
        "RTC Opus loopback: received {} packets (frame-0 prefix {prefix}), lag={lag}, \
         corr={corr:.4}, snr={snr:.2} dB",
        received.len()
    );
    assert!(
        corr > 0.95,
        "RTC roundtrip audio correlation too low: {corr:.4} (lag {lag})"
    );
    assert!(snr > 12.0, "RTC roundtrip audio SNR too low: {snr:.2} dB");
    let ratio = rms(&recovered) / rms(&original);
    assert!(
        (0.8..=1.2).contains(&ratio),
        "RTC roundtrip energy ratio out of range: {ratio:.2}"
    );

    a.close().await.expect("A: close");
    b.close().await.expect("B: close");
}
