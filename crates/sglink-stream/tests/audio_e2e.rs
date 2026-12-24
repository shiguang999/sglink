// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-stream` Opus 音频端到端测试（WP8b）：真实 `sglink-server`（随机端口 +
//! `:memory:` SQLite）+ 两个 `FlowClient` 用 `RtcConfig::loopback()` 并发 `connect_peer`
//! 建 L2 WebRTC DataChannel，然后把 **Opus 音频帧**（`MediaPacket.codec = 2`）端到端
//! 传过去并解码。
//!
//! 链路：`sglink_audio::OpusEncoder::encode` → `StreamSender::send_audio`（自动 PTS）/
//! `send_opus_frame`（显式 PTS）→ `MediaPacket{codec:2, width=channels,
//! height=frame_duration_ms, payload=Opus}` → DataChannel → `StreamReceiver::recv_audio`
//! → `OpusDecoder::decode` → 与原始 440+660 Hz 正弦做相关性 / SNR 校验。
//!
//! 覆盖：包逐字节一致、config / PTS / 序号、`AudioStats`（自动 PTS 20 ms 步进、负载与
//! 整帧字节数）、`ReceiverStats.audio_frames_received`（不计入视频 `frames_received`）、
//! 自动 / 显式 PTS 混合。
//!
//! 与 `tests/e2e.rs` 相同：L2 用 `RtcConfig::loopback()`（本机无 STUN/coturn）；20s 总
//! 截止时间 + 15s 单次接收超时。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_audio::{AudioConfig, OpusConfig, OpusDecoder, OpusEncoder};
use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig};
use sglink_media::VideoEncoderConfig;
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use sglink_stream::{StreamReceiver, StreamSender, send_opus_frame};

/// 发送的音频帧数：前 12 帧走 `StreamSender::send_audio`（自动 PTS），最后 1 帧走
/// `send_opus_frame`（显式 PTS）。
const AUTO_FRAMES: usize = 12;
const TOTAL_FRAMES: usize = AUTO_FRAMES + 1;
const EXPLICIT_PTS_MS: u64 = 1_000;
const DEADLINE: Duration = Duration::from_secs(20);
const RECV_TIMEOUT: Duration = Duration::from_secs(15);

async fn start_server() -> (RunningServer, SocketAddr) {
    let config = ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    };
    let options = ServerOptions {
        db_path: PathBuf::from(":memory:"),
        ..Default::default()
    };
    let server = RunningServer::start_with(config, options)
        .await
        .expect("start sglink-server");
    let addr = server.signal_addr().expect("signal listener bound");
    (server, addr)
}

fn l2_config() -> FlowConfig {
    FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)))
}

async fn register(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

async fn connect_pair() -> (
    RunningServer,
    FlowClient,
    FlowClient,
    Connection,
    Connection,
) {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l2_config()).await;
    let mut bob = register(addr, "bob", l2_config()).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let a = a.expect("alice connect_peer");
    let b = b.expect("bob connect_peer");

    assert!(
        matches!(a, Connection::Rtc(_)),
        "alice should use L2 RTC: {a:?}"
    );
    assert!(
        matches!(b, Connection::Rtc(_)),
        "bob should use L2 RTC: {b:?}"
    );
    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);

    (server, alice, bob, a, b)
}

async fn shutdown(
    server: RunningServer,
    mut alice: FlowClient,
    mut bob: FlowClient,
    mut a: Connection,
    mut b: Connection,
) {
    a.close().await.expect("A close");
    b.close().await.expect("B close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 连续相位的 440 + 660 Hz 单声道正弦（48 kHz）。
fn tone_mono(samples: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(samples);
    for i in 0..samples {
        let t = i as f32 / 48_000.0;
        let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 0.4
            + (t * 660.0 * std::f32::consts::TAU).sin() * 0.2)
            * 32_767.0;
        out.push(s as i16);
    }
    out
}

fn pearson(a: &[i16], b: &[i16]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for i in 0..n {
        let (x, y) = (a[i] as f64, b[i] as f64);
        sa += x;
        sb += y;
        saa += x * x;
        sbb += y * y;
        sab += x * y;
    }
    let n = n as f64;
    let var_a = saa - sa * sa / n;
    let var_b = sbb - sb * sb / n;
    if var_a <= 0.0 || var_b <= 0.0 {
        return 0.0;
    }
    (sab - sa * sb / n) / (var_a.sqrt() * var_b.sqrt())
}

/// 在 `0..=384` 内搜索最佳对齐延迟（Opus lookahead ≈ 312 样本）。
fn best_lag(original: &[i16], decoded: &[i16]) -> (usize, f64) {
    let mut best = (0usize, f64::NEG_INFINITY);
    for lag in 0..=384usize {
        if lag >= decoded.len() || lag >= original.len() {
            break;
        }
        let corr = pearson(&original[..original.len() - lag], &decoded[lag..]);
        if corr > best.1 {
            best = (lag, corr);
        }
    }
    best
}

fn snr_db(original: &[i16], decoded: &[i16], lag: usize) -> f64 {
    let n = original.len().min(decoded.len()) - lag;
    let signal: f64 = original[..n].iter().map(|&x| (x as f64).powi(2)).sum();
    let noise: f64 = (0..n)
        .map(|i| (original[i] as f64 - decoded[i + lag] as f64).powi(2))
        .sum();
    if noise == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal / noise).log10()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opus_audio_frames_roundtrip_over_l2_rtc() {
    let (server, alice, bob, mut a, mut b) = connect_pair().await;

    // 发送端：一个从不编码视频的 StreamSender（只为音频自动 PTS / 统计）+ 独立 Opus 编码器。
    let mut sender = StreamSender::from_config(
        VideoEncoderConfig::new(320, 240, 15, 500_000).with_skip_frames(false),
    )
    .expect("create StreamSender");
    let config = AudioConfig::mono(); // 48 kHz / 1ch / 20 ms
    let mut encoder = OpusEncoder::new(config, OpusConfig::default()).expect("create OpusEncoder");
    let total_samples = TOTAL_FRAMES * config.samples_per_frame();
    let reference_pcm = tone_mono(total_samples);

    // 逐帧编码（连续相位），得到 13 个 Opus 包。
    let packets: Vec<Vec<u8>> = reference_pcm
        .chunks_exact(config.samples_per_frame_interleaved())
        .map(|pcm| encoder.encode(pcm).expect("encode Opus frame"))
        .collect();
    assert_eq!(packets.len(), TOTAL_FRAMES);
    assert!(
        packets.iter().all(|p| !p.is_empty() && p.len() < 400),
        "unexpected Opus packet sizes: {:?}",
        packets.iter().map(Vec::len).collect::<Vec<_>>()
    );

    let mut receiver = StreamReceiver::new().expect("create StreamReceiver");

    let send = async {
        let mut sent_payload_bytes = 0u64;
        for (index, packet) in packets.iter().take(AUTO_FRAMES).enumerate() {
            let stats = sender
                .send_audio(&mut a, packet, config)
                .await
                .unwrap_or_else(|error| panic!("alice send audio frame {index}: {error}"));
            sent_payload_bytes += packet.len() as u64;
            assert_eq!(stats.frames_sent, (index + 1) as u64);
            assert_eq!(
                stats.last_pts_ms,
                index as u64 * 20,
                "auto audio PTS = 0, 20, 40, ..."
            );
            assert_eq!(stats.last_payload_bytes, packet.len());
        }
        // 自由函数：显式 PTS 的最后一帧（不计入 StreamSender::audio_stats）。
        let wire = send_opus_frame(&mut a, &packets[AUTO_FRAMES], config, EXPLICIT_PTS_MS)
            .await
            .expect("alice send explicit-PTS audio frame");
        assert!(wire > packets[AUTO_FRAMES].len());
        (
            sent_payload_bytes,
            sender.audio_stats(),
            sender.next_audio_pts_ms(),
        )
    };

    let recv = async {
        let mut frames = Vec::with_capacity(TOTAL_FRAMES);
        for index in 0..TOTAL_FRAMES {
            let frame = receiver
                .recv_audio_timeout(&mut b, RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("bob recv audio frame {index}: {error}"))
                .unwrap_or_else(|| panic!("stream closed before audio frame {index}"));
            frames.push(frame);
        }
        frames
    };

    let ((sent_payload_bytes, audio_stats, next_audio_pts_ms), received) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(send, recv) })
            .await
            .expect("audio stream timed out");

    // 发端统计：12 帧（自动 PTS），音频 PTS 步长 20 ms，统计与实际负载一致。
    assert_eq!(audio_stats.frames_sent, AUTO_FRAMES as u64);
    assert_eq!(audio_stats.payload_bytes_sent, sent_payload_bytes);
    assert!(
        audio_stats.wire_bytes_sent > audio_stats.payload_bytes_sent,
        "wire includes ULEB128 + CBOR overhead: {audio_stats:?}"
    );
    assert_eq!(audio_stats.last_pts_ms, (AUTO_FRAMES as u64 - 1) * 20);
    assert_eq!(
        audio_stats.last_payload_bytes,
        packets[AUTO_FRAMES - 1].len()
    );
    assert_eq!(
        next_audio_pts_ms,
        AUTO_FRAMES as u64 * 20,
        "next auto audio PTS after 12 frames"
    );

    // 收端：13 帧全部到达，包逐字节一致（Opus 负载原样透传）、config / PTS / 序号正确。
    assert_eq!(received.len(), TOTAL_FRAMES, "received audio frame count");
    for (index, frame) in received.iter().enumerate() {
        assert_eq!(
            frame.packet, packets[index],
            "audio frame {index} payload must be byte-identical"
        );
        assert_eq!(frame.config, config, "audio frame {index} config");
        assert_eq!(
            frame.sequence, index as u64,
            "audio sequence is 0-based arrival order"
        );
        let expected_pts = if index < AUTO_FRAMES {
            index as u64 * 20
        } else {
            EXPLICIT_PTS_MS
        };
        assert_eq!(frame.pts_ms, expected_pts, "audio frame {index} PTS");
    }

    let recv_stats = receiver.stats();
    assert_eq!(recv_stats.audio_frames_received, TOTAL_FRAMES as u64);
    assert_eq!(
        recv_stats.frames_received, 0,
        "audio must not count as video frames"
    );
    assert_eq!(recv_stats.frames_decoded, 0);
    assert_eq!(recv_stats.undecoded_media, 0);
    assert_eq!(recv_stats.input_events, 0);
    assert_eq!(recv_stats.other_messages, 0);
    assert!(recv_stats.wire_bytes_received > 0);

    // 解码端：按到达顺序用 OpusDecoder 解码 13 帧 → 与原始 440+660 Hz 信号对比。
    let mut decoder = OpusDecoder::new(config).expect("create OpusDecoder");
    let mut decoded_pcm = Vec::with_capacity(reference_pcm.len());
    for (index, frame) in received.iter().enumerate() {
        let decoded = decoder
            .decode(Some(&frame.packet), config.samples_per_frame())
            .unwrap_or_else(|error| panic!("decode audio frame {index}: {error}"));
        assert_eq!(decoded.len(), config.samples_per_frame_interleaved());
        decoded_pcm.extend_from_slice(&decoded);
    }
    let (lag, corr) = best_lag(&reference_pcm, &decoded_pcm);
    let snr = snr_db(&reference_pcm, &decoded_pcm, lag);
    eprintln!(
        "[stream-audio] {} frames, lag={lag}, corr={corr:.4}, SNR={snr:.2} dB, wire={} B, payload={} B",
        received.len(),
        recv_stats.wire_bytes_received,
        audio_stats.payload_bytes_sent + packets[AUTO_FRAMES].len() as u64
    );
    assert!(lag <= 384);
    assert!(corr > 0.9, "decoded audio correlation too low: {corr:.4}");
    assert!(snr > 8.0, "decoded audio SNR too low: {snr:.2} dB");

    shutdown(server, alice, bob, a, b).await;
}
