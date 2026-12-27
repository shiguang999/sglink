// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-stream` **音频会话**端到端测试（WP8c）：真实 `sglink-server`（随机端口 +
//! `:memory:` SQLite）+ 两个 `FlowClient` 用 `RtcConfig::loopback()` 并发 `connect_peer`
//! 建 L2 WebRTC DataChannel，然后把**带音频的 `HostSession` / `ControllerSession`**
//! 跑在同一对连接上。
//!
//! | 测试 | 覆盖 |
//! |---|---|
//! | `host_session_streams_video_and_opus_audio_with_interleaved_input` | HostSession：`TestPatternSource` 8 帧 320×240 @30fps + `SineToneSource` 20 帧 48 kHz 立体声 20 ms 正弦（440 Hz）+ `MockInjector`；ControllerSession 先 `recv_audio_timeout` 收满 20 帧（期间 8 帧视频进入接收端缓存不丢），再 `recv_frame_timeout` 取回 8 帧并逐帧校验（尺寸/序号/PTS/关键帧/MAE）；解码 Opus 与参考正弦做 corr/SNR；发 Tap → Host 注入；计数自洽（HostSummary / HostStats / AudioStats / ReceiverStats / Injector） |
//! | `audio_only_host_uses_next_audio_and_pcm_decode_path` | 0 帧视频 + 10 帧单声道音频的 HostSession；ControllerSession 交替用 `next_audio`（原始 `OpusFrame`）与 `recv_audio_pcm_timeout`（`AudioPipe` 直接解码 `PcmFrame`）；无视频/无输入时计数与解码仍正确 |
//! | `host_audio_config_without_source_is_rejected` | `HostSessionConfig::audio = Some(...)` 但未 `with_audio_source`：`run()` 立即返回 `StreamError::Source`（不取帧、不破坏连接） |
//!
//! 与 `tests/session_e2e.rs` / `tests/audio_e2e.rs` 相同的 L2 loopback 夹具（helper 复制
//! 一份，测试文件各自独立）。每个用例 20s 总截止、单次接收 15s 超时；Host 帧源结束后的
//! `input_grace` 为 2s（给“控制端收完媒体后才发 Tap”留足慢机余量）。本机通常 1–3s。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_audio::{AudioConfig, AudioPipe, OpusConfig};
use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig};
use sglink_input::{DesktopInput, MockInjector, MouseButton, map_interconnect_event};
use sglink_interconnect::channel::InputEvent;
use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use sglink_stream::{
    CODEC_H264, ControllerSession, DecodedFrame, HostAudioConfig, HostSession, HostSessionConfig,
    HostStats, HostStopReason, SineToneSource, StreamError, StreamSender, TestPatternSource,
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const BITRATE_BPS: u32 = 1_000_000;
const VIDEO_FRAMES: u32 = 8;
/// 20 帧 × 20 ms = 400 ms 音频；比 8 帧视频（~231 ms）长，验证音频不会被视频结束截断。
const AUDIO_FRAMES: u32 = 20;
const TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.4;
/// 整个用例的等待上限（回环通常 < 3s；留足慢机/CI 余量）。
const DEADLINE: Duration = Duration::from_secs(20);
/// 单次接收的等待上限（总 DEADLINE 仍会包住整个用例）。
const RECV_TIMEOUT: Duration = Duration::from_secs(15);
/// 帧源耗尽后继续处理迟到输入的宽限（默认 500ms 对慢机偏紧，e2e 放宽到 2s）。
const INPUT_GRACE: Duration = Duration::from_secs(2);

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

/// L2 用本机回环 `RtcConfig`（不访问 STUN），并把 L2 超时放宽到 10s。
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

/// 起服务端 + 注册 alice（控制端）/ bob（被控端）+ 并发 `connect_peer`，
/// 断言两端都落在 L2 RTC。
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

/// 关闭两个会话的连接、两个信令客户端与服务端。
async fn shutdown(
    server: RunningServer,
    mut alice: FlowClient,
    mut bob: FlowClient,
    mut controller: ControllerSession,
    mut host: HostSession<TestPatternSource, MockInjector>,
) {
    host.close().await.expect("host session close");
    controller.close().await.expect("controller session close");
    alice.close().await.expect("alice signal close");
    bob.close().await.expect("bob signal close");
    server.shutdown().await;
}

/// 320×240 @ 30fps / 1 Mbps；`skip_frames=false` 保证 8 帧一一对应。
fn test_encoder() -> VideoEncoder {
    VideoEncoder::new(
        VideoEncoderConfig::new(WIDTH, HEIGHT, FPS, BITRATE_BPS).with_skip_frames(false),
    )
    .expect("create VideoEncoder")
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

/// 断言一帧解码视频与 `TestPatternSource`（phase = 帧序号，30fps 自动 PTS）一致。
fn assert_decoded_video(phase: u32, frame: &DecodedFrame) {
    assert_eq!(
        frame.dimensions(),
        (WIDTH, HEIGHT),
        "phase {phase}: decoded dimensions"
    );
    frame
        .yuv
        .validate()
        .unwrap_or_else(|error| panic!("phase {phase}: invalid decoded yuv: {error}"));
    assert_eq!(frame.codec, CODEC_H264, "phase {phase}: codec");
    assert_eq!(
        frame.sequence,
        u64::from(phase),
        "phase {phase}: decoder sequence"
    );
    assert_eq!(
        frame.pts_ms,
        u64::from(phase) * 33,
        "phase {phase}: auto PTS (30fps -> 33ms step)"
    );
    assert!(
        frame.payload_len > 0,
        "phase {phase}: payload must be non-empty"
    );
    let min = *frame.yuv.y.iter().min().expect("non-empty luma plane");
    let max = *frame.yuv.y.iter().max().expect("non-empty luma plane");
    assert!(
        max - min > 32,
        "phase {phase}: luma range too narrow ({min}..={max})"
    );
    let reference = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase);
    let mae = luma_mae(&reference, &frame.yuv);
    assert!(mae < 20.0, "phase {phase}: luma MAE too large: {mae:.2}");
}

/// 与 `SineToneSource` 相同的连续相位正弦（每声道），独立生成参考 PCM。
fn reference_tone(config: AudioConfig, frames: usize, hz: f32, amplitude: f32) -> Vec<i16> {
    let total = frames * config.samples_per_frame();
    (0..total)
        .map(|index| {
            let t = index as f32 / config.sample_rate as f32;
            ((t * hz * std::f32::consts::TAU).sin() * amplitude * f32::from(i16::MAX)).round()
                as i16
        })
        .collect()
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

/// 解码后 PCM 与参考正弦做 corr / SNR 校验（`reference`/`decoded` 为同一声道）。
fn assert_tone_quality(label: &str, reference: &[i16], decoded: &[i16]) {
    let (lag, corr) = best_lag(reference, decoded);
    let snr = snr_db(reference, decoded, lag);
    eprintln!(
        "[audio-session] {label}: {} samples, lag={lag}, corr={corr:.4}, SNR={snr:.2} dB",
        decoded.len()
    );
    assert_eq!(reference.len(), decoded.len(), "{label}: sample count");
    assert!(lag <= 384, "{label}: unexpected Opus lookahead lag={lag}");
    assert!(
        corr > 0.9,
        "{label}: decoded audio correlation too low: {corr:.4}"
    );
    assert!(snr > 8.0, "{label}: decoded audio SNR too low: {snr:.2} dB");
}

/// 主用例：8 帧视频 + 20 帧 Opus 音频（440 Hz 立体声正弦）+ 收完后发 Tap。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_session_streams_video_and_opus_audio_with_interleaved_input() {
    let (server, alice, bob, a, b) = connect_pair().await;
    let audio_config = AudioConfig::stereo();

    // bob = 被控端：8 帧测试图案 + 20 帧正弦音频 + MockInjector。
    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        TestPatternSource::new(WIDTH, HEIGHT, VIDEO_FRAMES).expect("valid video source"),
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession")
    .with_audio_source(
        SineToneSource::tone(audio_config, AUDIO_FRAMES, TONE_HZ, TONE_AMPLITUDE)
            .expect("valid sine tone source"),
    )
    .with_config(
        HostSessionConfig::default()
            .with_input_grace(INPUT_GRACE)
            .with_audio(HostAudioConfig::default()),
    );
    assert_eq!(
        host.audio_config(),
        Some(audio_config),
        "audio config should be visible before run"
    );

    let host_run = async move {
        let summary = host.run().await?;
        Ok::<_, StreamError>((host, summary))
    };

    let controller_run = async move {
        let mut controller = ControllerSession::new(a)?;

        // 先只收音频 20 帧：期间到达的 8 帧视频被 StreamReceiver 缓存（不丢）。
        let mut audio_frames = Vec::with_capacity(AUDIO_FRAMES as usize);
        for index in 0..AUDIO_FRAMES {
            let frame = controller
                .recv_audio_timeout(RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("controller recv audio {index}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before audio frame {index}"));
            audio_frames.push(frame);
        }

        // 再从缓存按到达顺序取回 8 帧视频。
        let mut video_frames = Vec::with_capacity(VIDEO_FRAMES as usize);
        for phase in 0..VIDEO_FRAMES {
            let frame = controller
                .recv_frame_timeout(RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("controller recv video {phase}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before video frame {phase}"));
            video_frames.push(frame);
        }

        // 媒体收完后发 Tap：Host 结束媒体循环后处于 input_grace，会读取并注入。
        let tap = InputEvent::Tap { x: 0.5, y: 0.5 };
        let tap_wire_bytes = controller
            .send_input(&tap)
            .await
            .unwrap_or_else(|error| panic!("controller send Tap: {error}"));

        Ok::<_, StreamError>((controller, audio_frames, video_frames, tap, tap_wire_bytes))
    };

    let (host_result, controller_result) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(host_run, controller_run) })
            .await
            .expect("audio session e2e timed out (>20s)");

    let (host, summary) = host_result.expect("host session failed");
    let (controller, audio_frames, video_frames, tap, tap_wire_bytes) =
        controller_result.expect("controller session failed");

    // ── 视频：8 帧按序解出，与 session_e2e 相同的逐帧校验 ──
    assert_eq!(
        video_frames.len(),
        VIDEO_FRAMES as usize,
        "decoded video count"
    );
    assert!(
        video_frames[0].keyframe,
        "first decoded frame must be a keyframe"
    );
    let decoded_keyframes = video_frames.iter().filter(|frame| frame.keyframe).count();
    assert!(
        decoded_keyframes < video_frames.len(),
        "expected at least one delta frame in {VIDEO_FRAMES} frames"
    );
    for (phase, frame) in video_frames.iter().enumerate() {
        assert_decoded_video(phase as u32, frame);
    }

    // ── 音频：20 帧元数据（config / sequence / PTS）正确，包非空 ──
    assert_eq!(
        audio_frames.len(),
        AUDIO_FRAMES as usize,
        "received audio count"
    );
    let expected_audio_bytes: u64 = audio_frames
        .iter()
        .map(|frame| frame.packet.len() as u64)
        .sum();
    for (index, frame) in audio_frames.iter().enumerate() {
        assert_eq!(frame.config, audio_config, "audio frame {index} config");
        assert_eq!(
            frame.sequence, index as u64,
            "audio frame {index} arrival sequence"
        );
        assert_eq!(
            frame.pts_ms,
            index as u64 * u64::from(audio_config.frame_duration_ms),
            "audio frame {index} auto PTS (20ms step)"
        );
        assert!(
            !frame.packet.is_empty() && frame.packet.len() < 400,
            "audio frame {index}: unexpected Opus packet size {}",
            frame.packet.len()
        );
    }

    // ── 解码：AudioPipe 顺序解码 20 帧 → 左声道与参考 440 Hz 正弦做 corr / SNR ──
    let mut pipe = AudioPipe::new(audio_config, OpusConfig::default()).expect("create AudioPipe");
    let mut decoded_left =
        Vec::with_capacity(AUDIO_FRAMES as usize * audio_config.samples_per_frame());
    for (index, frame) in audio_frames.iter().enumerate() {
        let pcm = pipe
            .decode(Some(&frame.packet))
            .unwrap_or_else(|error| panic!("decode audio frame {index}: {error}"));
        assert_eq!(pcm.config(), audio_config);
        assert_eq!(pcm.len(), audio_config.samples_per_frame_interleaved());
        // 立体声 L/R 相同：取左声道（偶数下标）。
        decoded_left.extend(pcm.samples().iter().step_by(2).copied());
    }
    let reference_left =
        reference_tone(audio_config, AUDIO_FRAMES as usize, TONE_HZ, TONE_AMPLITUDE);
    assert_tone_quality("stereo 440Hz", &reference_left, &decoded_left);

    // ── Host 结束状态 / 计数自洽 ──
    assert_eq!(
        summary.stop_reason,
        HostStopReason::SourceExhausted,
        "finite video + audio sources should both exhaust"
    );
    assert_eq!(summary.frames_taken, u64::from(VIDEO_FRAMES));
    assert_eq!(summary.frames_sent, u64::from(VIDEO_FRAMES));
    assert_eq!(summary.frames_skipped, 0, "skip_frames=false must not skip");
    assert_eq!(
        summary.audio_frames_taken,
        u64::from(AUDIO_FRAMES),
        "every audio PCM frame should be taken"
    );
    assert_eq!(
        summary.audio_frames_sent,
        u64::from(AUDIO_FRAMES),
        "audio must not be starved by video (20 frames > 8 video frames)"
    );
    assert_eq!(summary.audio.frames_sent, u64::from(AUDIO_FRAMES));
    assert_eq!(
        summary.audio.payload_bytes_sent, expected_audio_bytes,
        "audio payload bytes must equal sum of received Opus packets"
    );
    assert!(
        summary.audio.wire_bytes_sent > summary.audio.payload_bytes_sent,
        "audio wire bytes include ULEB128/CBOR overhead: {:?}",
        summary.audio
    );
    assert_eq!(
        summary.audio.last_pts_ms,
        u64::from(AUDIO_FRAMES - 1) * u64::from(audio_config.frame_duration_ms)
    );
    assert_eq!(summary.media.frames_sent, u64::from(VIDEO_FRAMES));
    assert_eq!(summary.media.frames_skipped, 0);
    assert_eq!(
        summary.media.keyframes_sent, decoded_keyframes as u64,
        "host keyframes_sent must match controller keyframes"
    );
    assert!(summary.media.payload_bytes_sent > 0);
    assert!(summary.media.wire_bytes_sent > summary.media.payload_bytes_sent);
    assert_eq!(
        host.audio_stats(),
        summary.audio,
        "host.audio_stats() must match summary.audio"
    );
    assert_eq!(host.stats().audio_frames_taken, u64::from(AUDIO_FRAMES));
    assert_eq!(host.stats().audio_frames_sent, u64::from(AUDIO_FRAMES));
    assert_eq!(host.audio_config(), Some(audio_config));
    assert!(
        !summary.connection_closed,
        "connection must stay open through input_grace"
    );

    // ── 输入：收完媒体后发的 Tap 被 Host 在 input_grace 中读取并注入 ──
    assert_eq!(summary.input_events, 1);
    assert_eq!(summary.desktop_events, 3);
    assert_eq!(summary.receiver.input_events, 1);
    assert_eq!(summary.receiver.frames_received, 0);
    assert_eq!(summary.receiver.frames_decoded, 0);
    assert_eq!(summary.receiver.audio_frames_received, 0);
    assert_eq!(summary.receiver.other_messages, 0);
    assert_eq!(
        summary.receiver.wire_bytes_received, tap_wire_bytes as u64,
        "host received exactly the Tap wire frame"
    );
    let expected_injected: Vec<DesktopInput> = map_interconnect_event(&tap, WIDTH, HEIGHT);
    assert_eq!(
        expected_injected.len(),
        3,
        "Tap = move + left down + left up"
    );
    assert_eq!(
        host.injector().events(),
        expected_injected,
        "MockInjector must receive the mapped Tap in order"
    );
    assert_eq!(
        &expected_injected[..],
        &[
            DesktopInput::MouseMove { x: 160.0, y: 120.0 },
            DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: true,
            },
            DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: false,
            },
        ]
    );
    assert_eq!(host.injector().len(), 3);

    // ── Controller 统计 / 缓存：8 视频 + 20 音频全部交付，无缓存残留 ──
    let recv_stats = controller.stats();
    assert_eq!(recv_stats.frames_received, u64::from(VIDEO_FRAMES));
    assert_eq!(recv_stats.frames_decoded, u64::from(VIDEO_FRAMES));
    assert_eq!(recv_stats.keyframes_received, decoded_keyframes as u64);
    assert_eq!(recv_stats.undecoded_media, 0);
    assert_eq!(recv_stats.audio_frames_received, u64::from(AUDIO_FRAMES));
    assert_eq!(controller.audio_frames_received(), u64::from(AUDIO_FRAMES));
    assert_eq!(recv_stats.input_events, 0);
    assert_eq!(recv_stats.other_messages, 0);
    assert_eq!(
        recv_stats.wire_bytes_received,
        summary.media.wire_bytes_sent + summary.audio.wire_bytes_sent,
        "every wire byte host sent (video + audio) was received by the controller"
    );
    assert_eq!(controller.pending(), 0, "no buffered message left behind");

    shutdown(server, alice, bob, controller, host).await;
}

/// 音频专用会话：0 帧视频 + 10 帧单声道音频；Controller 交替用 `next_audio`（原始包）
/// 与 `recv_audio_pcm_timeout`（AudioPipe 解码 PCM）；配置走 `with_audio_config`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_only_host_uses_next_audio_and_pcm_decode_path() {
    let (server, alice, bob, a, b) = connect_pair().await;
    const AUDIO_ONLY_FRAMES: u32 = 10;
    let audio_config = AudioConfig::mono();

    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        TestPatternSource::new(WIDTH, HEIGHT, 0).expect("zero video frames is valid"),
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession")
    .with_audio_source(
        SineToneSource::with_config(audio_config, AUDIO_ONLY_FRAMES).expect("valid tone"),
    )
    .with_config(
        HostSessionConfig::default()
            .with_input_grace(Duration::ZERO)
            .with_audio_config(audio_config),
    );

    let host_run = async move {
        let summary = host.run().await?;
        Ok::<_, StreamError>((host, summary))
    };

    let controller_run = async move {
        let mut controller = ControllerSession::new(a)?;
        let mut pipe = AudioPipe::new(audio_config, OpusConfig::default()).expect("create pipe");
        let mut decoded = Vec::with_capacity(AUDIO_ONLY_FRAMES as usize);

        // 前 5 帧：next_audio 取原始 OpusFrame，自己用 AudioPipe 解码。
        for index in 0..5u64 {
            let frame = tokio::time::timeout(RECV_TIMEOUT, controller.next_audio())
                .await
                .unwrap_or_else(|_| panic!("next_audio timed out at frame {index}"))
                .unwrap_or_else(|error| panic!("next_audio frame {index}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before audio frame {index}"));
            assert_eq!(frame.config, audio_config, "audio frame {index} config");
            assert_eq!(frame.sequence, index, "audio frame {index} sequence");
            assert_eq!(frame.pts_ms, index * 20, "audio frame {index} PTS");
            let pcm = pipe
                .decode(Some(&frame.packet))
                .unwrap_or_else(|error| panic!("decode audio frame {index}: {error}"));
            assert_eq!(pcm.config(), audio_config);
            assert_eq!(pcm.len(), audio_config.samples_per_frame_interleaved());
            decoded.push(pcm);
        }

        // 后 5 帧：recv_audio_pcm_timeout 直接返回解码后的 PcmFrame。
        for index in 5..u64::from(AUDIO_ONLY_FRAMES) {
            let pcm = controller
                .recv_audio_pcm_timeout(RECV_TIMEOUT, &mut pipe)
                .await
                .unwrap_or_else(|error| panic!("recv_audio_pcm_timeout frame {index}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before audio frame {index}"));
            assert_eq!(pcm.config(), audio_config);
            assert_eq!(pcm.len(), audio_config.samples_per_frame_interleaved());
            assert_eq!(pcm.duration(), Duration::from_millis(20));
            decoded.push(pcm);
        }

        Ok::<_, StreamError>((controller, decoded))
    };

    let (host_result, controller_result) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(host_run, controller_run) })
            .await
            .expect("audio-only session e2e timed out (>20s)");
    let (host, summary) = host_result.expect("host session failed");
    let (controller, decoded) = controller_result.expect("controller session failed");

    // 解码后 PCM 与参考单声道 440 Hz 正弦做 corr / SNR 校验。
    let decoded_pcm: Vec<i16> = decoded
        .iter()
        .flat_map(|pcm| pcm.samples().iter().copied())
        .collect();
    let reference = reference_tone(
        audio_config,
        AUDIO_ONLY_FRAMES as usize,
        TONE_HZ,
        TONE_AMPLITUDE,
    );
    assert_tone_quality("mono 440Hz", &reference, &decoded_pcm);

    // Host：0 视频帧，10 音频帧全部发送，帧源耗尽结束；无输入。
    assert_eq!(summary.stop_reason, HostStopReason::SourceExhausted);
    assert_eq!(summary.frames_taken, 0);
    assert_eq!(summary.frames_sent, 0);
    assert_eq!(summary.frames_skipped, 0);
    assert_eq!(summary.audio_frames_taken, u64::from(AUDIO_ONLY_FRAMES));
    assert_eq!(summary.audio_frames_sent, u64::from(AUDIO_ONLY_FRAMES));
    assert_eq!(summary.audio.frames_sent, u64::from(AUDIO_ONLY_FRAMES));
    assert!(summary.audio.payload_bytes_sent > 0);
    assert!(summary.audio.wire_bytes_sent > summary.audio.payload_bytes_sent);
    assert_eq!(
        summary.audio.last_pts_ms,
        u64::from(AUDIO_ONLY_FRAMES - 1) * 20
    );
    assert_eq!(summary.media, Default::default());
    assert!(!summary.connection_closed);
    assert_eq!(summary.input_events, 0);
    assert_eq!(summary.desktop_events, 0);
    assert_eq!(host.audio_config(), Some(audio_config));
    assert_eq!(host.audio_stats(), summary.audio);
    assert!(host.injector().is_empty());

    // Controller：无视频帧、10 音频帧，全部交付、无缓存残留。
    let recv_stats = controller.stats();
    assert_eq!(recv_stats.frames_received, 0);
    assert_eq!(recv_stats.frames_decoded, 0);
    assert_eq!(
        recv_stats.audio_frames_received,
        u64::from(AUDIO_ONLY_FRAMES)
    );
    assert_eq!(
        controller.audio_frames_received(),
        u64::from(AUDIO_ONLY_FRAMES)
    );
    assert_eq!(recv_stats.input_events, 0);
    assert_eq!(recv_stats.other_messages, 0);
    assert_eq!(recv_stats.undecoded_media, 0);
    assert_eq!(
        recv_stats.wire_bytes_received, summary.audio.wire_bytes_sent,
        "controller received exactly the audio wire bytes"
    );
    assert_eq!(controller.pending(), 0);

    shutdown(server, alice, bob, controller, host).await;
}

/// `HostSessionConfig.audio = Some(...)` 但未设置音频源：`run()` 立即报
/// `StreamError::Source`（不取帧、不发任何媒体、不关闭连接）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_audio_config_without_source_is_rejected() {
    let (server, alice, bob, a, b) = connect_pair().await;
    let controller = ControllerSession::new(a).expect("create ControllerSession");

    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        TestPatternSource::new(WIDTH, HEIGHT, VIDEO_FRAMES).expect("valid video source"),
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession")
    .with_config(HostSessionConfig::default().with_audio_config(AudioConfig::stereo()));

    let error = host
        .run()
        .await
        .expect_err("audio enabled without an audio source must fail");
    match error {
        StreamError::Source(message) => {
            assert!(
                message.contains("with_audio_source"),
                "error should point at with_audio_source: {message}"
            );
        }
        other => panic!("expected StreamError::Source, got {other:?}"),
    }

    assert_eq!(
        host.stats(),
        HostStats::default(),
        "no video/audio frame may be taken when audio setup fails"
    );
    assert_eq!(host.source().produced(), 0);
    assert!(host.media_stats() == Default::default());
    assert!(host.audio_stats() == Default::default());
    assert!(
        !host.connection().is_closed(),
        "config error must not close the connection"
    );
    assert_eq!(host.audio_config(), Some(AudioConfig::stereo()));

    shutdown(server, alice, bob, controller, host).await;
}
