// SPDX-License-Identifier: AGPL-3.0-or-later
//! 媒体 ↔ WebRTC 联动（WP7g）：`VideoEncoder` → H.264 Annex-B → `SampleTrack`
//! → 两个 `RtcPeer` 本机回环（RTP）→ `recv_track` → `VideoDecoder`。
//!
//! 链路：
//! 1. 两个 `RtcPeer` 用 `RtcConfig::loopback().with_media(true)`（注册 webrtc-rs 默认
//!    H.264 编解码器与 interceptor），A 加一条 H.264 轨，完成 offer/answer 与建连；
//! 2. 发端 `VideoEncoder` 编 8 帧 320×240 I420 `test_pattern`（`skip_frames=false`
//!    保证每帧都有码流），首帧必须是带 SPS/PPS 的 IDR，逐帧通过
//!    `SampleTrack::write_sample` 写入（协商绑定前会失败，带截止时间重试）；
//! 3. webrtc-rs 负责 H.264 RTP 打包（SPS/PPS 走 STAP-A、大 NAL 走 FU-A）；
//! 4. 收端 `recv_track()` 拿远端轨，按 RTP marker 位把包聚成访问单元，用
//!    `rtc::rtp::codec::h264::H264Packet` 反打包回 Annex-B；
//! 5. `VideoDecoder` 逐帧解码，校验帧数、尺寸、亮度范围与对原图的亮度 MAE，
//!    并确认首帧关键帧、后续出现增量帧且帧序号单调。
//!
//! 只验证本机进程内回环；未覆盖 STUN/TURN 真实链路、丢包/NACK/PLI、抖动缓冲、
//! 浏览器互通与真实采集。

use std::sync::Arc;
use std::time::{Duration, Instant};

use rtc::rtp::codec::h264::H264Packet;
use rtc::rtp::packetizer::Depacketizer;
use sglink_media::{EncodedFrameKind, VideoDecoder, VideoEncoder, VideoEncoderConfig, YuvFrame};
use sglink_rtc::{
    H264_PAYLOAD_TYPE, PeerEvent, RtcConfig, RtcPeer, RtpCodecKind, SampleTrack, TrackRemote,
    TrackRemoteEvent,
};
use tokio::time::timeout;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const BITRATE_BPS: u32 = 1_000_000;
const FRAME_COUNT: usize = 8;
/// 整个用例的等待上限（本机回环通常 < 1s；留足慢机/CI 余量）。
const DEADLINE: Duration = Duration::from_secs(20);
const FRAME_INTERVAL: Duration = Duration::from_millis(1000 / FPS as u64);

/// 取 Annex-B 码流里所有 NAL 单元的类型（SPS=7 / PPS=8 / IDR=5）。
fn annexb_nal_types(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut index = 0usize;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
            let header = index + 3;
            if header < data.len() {
                types.push(data[header] & 0x1F);
            }
            index = header;
        } else {
            index += 1;
        }
    }
    types
}

/// 解码亮度平面与参考帧的逐像素平均绝对误差。
fn luma_mae(expected: &YuvFrame, actual: &YuvFrame) -> f64 {
    assert_eq!(expected.y.len(), actual.y.len());
    let total: u64 = expected
        .y
        .iter()
        .zip(&actual.y)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    total as f64 / expected.y.len() as f64
}

/// 读 `RtcPeer` 事件直到满足 `pred`（其余事件只记录，失败时打印）。
async fn recv_until(
    peer: &RtcPeer,
    what: &str,
    seen: &mut Vec<PeerEvent>,
    pred: impl Fn(&PeerEvent) -> bool,
) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "等待 {what} 超时；已见事件: {seen:?}");
        let event = timeout(remaining, peer.recv())
            .await
            .unwrap_or_else(|_| panic!("等待 {what} 超时；已见事件: {seen:?}"))
            .unwrap_or_else(|| panic!("事件流提前结束（{what}）；已见事件: {seen:?}"));
        let matched = pred(&event);
        seen.push(event);
        if matched {
            return;
        }
    }
}

/// 发端：编码 `FRAME_COUNT` 帧并按 30 FPS 节奏写入 `SampleTrack`。
///
/// `write_sample` 在 track 尚未 bind 时返回 `Webrtc` 错误（协商后短暂窗口），
/// 因此带截止时间重试；一旦成功就按顺序发送后续帧。
async fn encode_and_send(video: SampleTrack) -> Vec<(EncodedFrameKind, usize, u64)> {
    let mut encoder = VideoEncoder::new(
        VideoEncoderConfig::new(WIDTH, HEIGHT, FPS, BITRATE_BPS).with_skip_frames(false),
    )
    .expect("创建 VideoEncoder");
    let deadline = Instant::now() + DEADLINE;
    let mut sent = Vec::with_capacity(FRAME_COUNT);

    for phase in 0..FRAME_COUNT {
        let frame = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
        let encoded = encoder
            .encode(&frame)
            .unwrap_or_else(|error| panic!("第 {phase} 帧编码失败: {error}"));
        assert!(
            !encoded.is_skipped(),
            "skip_frames=false 时不应跳帧（第 {phase} 帧）"
        );
        assert_eq!(
            (encoded.width, encoded.height),
            (WIDTH, HEIGHT),
            "编码输出尺寸应与配置一致"
        );
        if phase == 0 {
            assert!(encoded.is_keyframe(), "首帧必须是 IDR 关键帧");
            assert_eq!(encoded.frame_index, 0, "帧序号从 0 开始");
            assert!(!encoded.is_empty(), "首帧应带 Annex-B 码流（SPS/PPS/IDR）");
        }

        loop {
            match video.write_sample(&encoded.data, FRAME_INTERVAL).await {
                Ok(()) => break,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "write_sample 持续失败（第 {phase} 帧）: {error}"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        sent.push((encoded.kind, encoded.len(), encoded.frame_index));
        // 模拟 ~30 FPS 的发送节奏，给收端留出逐帧收包/解码时间。
        tokio::time::sleep(FRAME_INTERVAL).await;
    }
    sent
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h264_encoder_to_sample_track_to_decoder_loopback() {
    let config = RtcConfig::loopback().with_media(true);
    let a = RtcPeer::new(config.clone()).await.expect("A: create peer");
    let b = RtcPeer::new(config).await.expect("B: create peer");

    let video = a.add_h264_track("video").await.expect("A: add H.264 track");
    assert_eq!(
        video.payload_type(),
        H264_PAYLOAD_TYPE,
        "H.264 轨应使用 webrtc-rs 默认 payload type"
    );
    assert!(matches!(video.kind(), RtpCodecKind::Video));

    let offer = a.create_offer().await.expect("A: create offer");
    assert!(
        offer.contains("m=video"),
        "offer 应包含 video m-line:\n{offer}"
    );
    assert!(offer.contains("H264"), "offer 应协商 H264:\n{offer}");
    let answer = b.accept_offer(&offer).await.expect("B: accept offer");
    a.accept_answer(&answer).await.expect("A: accept answer");

    // 等双方 ICE/DTLS 建连；之后 track 才会 bind、SRTP 才会就绪。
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

    // 发端编码 + 写样本（在独立任务里跑，与收端同时推进）。
    let sender = tokio::spawn(encode_and_send(video));

    // 收端：webrtc-rs 的 on_track 在首个 RTP 包到达时触发，recv_track() 可能先超时。
    let track_deadline = Instant::now() + DEADLINE;
    let video_remote: Arc<dyn TrackRemote> = loop {
        let remaining = track_deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "等待远端 video track 超时；B 已见事件: {b_events:?}"
        );
        match timeout(remaining.min(Duration::from_millis(100)), b.recv_track()).await {
            Ok(Some(track)) => match track.kind().await {
                RtpCodecKind::Video => break track,
                _ => panic!("收到非 video 轨，但本用例只加了 H.264 视频轨"),
            },
            Ok(None) => panic!("B 事件流提前结束，未拿到远端 video track"),
            Err(_) => continue,
        }
    };

    // 收端：按 RTP marker 位聚合访问单元，并用 webrtc-rs 的 H264Packet 反打包回 Annex-B。
    // SPS/PPS 通常在一个 STAP-A 包里，大 NAL（IDR）会被拆成多个 FU-A 包；反打包后
    // 每个 marker=1 的包结束一个完整访问单元。
    let mut depacketizer = H264Packet::default();
    let mut access_unit: Vec<u8> = Vec::new();
    let mut access_units: Vec<Vec<u8>> = Vec::with_capacity(FRAME_COUNT);
    let mut rtp_packets = 0usize;
    let mut stap_a_packets = 0usize;
    let mut fua_packets = 0usize;
    let mut single_nal_packets = 0usize;
    let recv_deadline = Instant::now() + DEADLINE;
    while access_units.len() < FRAME_COUNT {
        let remaining = recv_deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "等待 RTP 访问单元超时：已收 {} 帧 / {rtp_packets} 个 RTP 包",
            access_units.len()
        );
        match timeout(remaining, video_remote.poll()).await {
            Ok(Some(TrackRemoteEvent::OnRtpPacket(packet))) => {
                rtp_packets += 1;
                match packet.payload.first().map(|byte| byte & 0x1F) {
                    Some(24) => stap_a_packets += 1,
                    Some(28) => fua_packets += 1,
                    Some(1..=23) => single_nal_packets += 1,
                    other => panic!("第 {rtp_packets} 个 RTP 包出现意外的 NAL 类型: {other:?}"),
                }
                let annex_b = depacketizer
                    .depacketize(&packet.payload)
                    .unwrap_or_else(|error| {
                        panic!("第 {rtp_packets} 个 RTP 包反打包失败: {error}")
                    });
                access_unit.extend_from_slice(&annex_b);
                if packet.header.marker {
                    access_units.push(std::mem::take(&mut access_unit));
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => panic!("远端 track 在收到 {rtp_packets} 个 RTP 包后结束"),
            Err(_) => panic!(
                "等待 RTP 访问单元超时：已收 {} 帧 / {rtp_packets} 个 RTP 包",
                access_units.len()
            ),
        }
    }

    let sent = sender.await.expect("发端任务 panic");
    assert_eq!(sent.len(), FRAME_COUNT, "发端应写出 {FRAME_COUNT} 帧");
    assert_eq!(sent[0].0, EncodedFrameKind::Keyframe, "发端首帧应为关键帧");
    let sent_deltas = sent
        .iter()
        .filter(|(kind, _, _)| *kind == EncodedFrameKind::Delta)
        .count();
    assert!(sent_deltas >= 1, "多帧里应出现增量帧: {sent:?}");
    assert_eq!(
        access_units.len(),
        sent.len(),
        "收端访问单元数应等于发端帧数"
    );
    assert!(
        rtp_packets >= FRAME_COUNT,
        "每帧至少一个 RTP 包，实际收到 {rtp_packets} 个"
    );
    // 本用例的 320×240 关键帧 > 1200B MTU，应同时覆盖 STAP-A（SPS+PPS 聚合）、
    // FU-A（IDR 分片）与单 NAL（P 帧），确保反打包不是只走了最简单的路径。
    assert!(
        stap_a_packets >= 1 && fua_packets >= 1 && single_nal_packets >= 1,
        "RTP 包类型覆盖不足：STAP-A={stap_a_packets} FU-A={fua_packets} 单 NAL={single_nal_packets}"
    );

    // 首个访问单元应保留 SPS/PPS/IDR（RTP 反打包后 Annex-B 结构完整）。
    let first_types = annexb_nal_types(&access_units[0]);
    assert!(
        first_types.contains(&7) && first_types.contains(&8) && first_types.contains(&5),
        "首帧访问单元应含 SPS(7)/PPS(8)/IDR(5)，实际 NAL 类型: {first_types:?}"
    );

    // 收端解码：逐帧校验尺寸、亮度范围与相对原图的 MAE。
    let mut decoder = VideoDecoder::new().expect("创建 VideoDecoder");
    let mut decoded_deltas = 0usize;
    for (phase, (unit, (kind, sent_bytes, frame_index))) in
        access_units.iter().zip(&sent).enumerate()
    {
        let frame = decoder
            .decode(unit)
            .unwrap_or_else(|error| panic!("第 {phase} 帧解码失败: {error}"))
            .unwrap_or_else(|| panic!("第 {phase} 帧未解出（RTP 重组不完整？）"));
        assert_eq!(
            (frame.width, frame.height),
            (WIDTH as usize, HEIGHT as usize),
            "第 {phase} 帧解码尺寸"
        );
        assert_eq!(frame.y.len(), WIDTH as usize * HEIGHT as usize);
        assert_eq!(frame.u.len(), (WIDTH as usize / 2) * (HEIGHT as usize / 2));
        assert_eq!(frame.v.len(), (WIDTH as usize / 2) * (HEIGHT as usize / 2));

        let min = frame.y.iter().copied().min().expect("非空亮度平面");
        let max = frame.y.iter().copied().max().expect("非空亮度平面");
        assert!(
            max - min > 32,
            "第 {phase} 帧亮度范围过窄（{min}..={max}），疑似空帧/纯色"
        );

        let reference = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
        let mae = luma_mae(&reference, &frame);
        assert!(mae < 20.0, "第 {phase} 帧亮度 MAE 过大: {mae:.2}");

        assert_eq!(*frame_index, phase as u64, "帧序号应连续递增");
        assert!(*sent_bytes > 0, "发送帧不应为空");
        if *kind == EncodedFrameKind::Delta {
            decoded_deltas += 1;
        }
    }
    assert_eq!(decoded_deltas, sent_deltas, "解码出的增量帧数应与发送一致");

    a.close().await.expect("A: close");
    b.close().await.expect("B: close");
}
