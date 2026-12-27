// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-stream` **会话循环**端到端测试（WP7n）：真实 `sglink-server`（随机端口 +
//! `:memory:` SQLite）+ 两个 `FlowClient` 用 `RtcConfig::loopback()` 并发
//! `connect_peer` 建 L2 WebRTC DataChannel，然后把 `HostSession` / `ControllerSession`
//! 跑在同一对连接上。
//!
//! | 测试 | 覆盖 |
//! |---|---|
//! | `sessions_stream_eight_frames_and_inject_interleaved_input` | bob `HostSession`（`TestPatternSource` 8 帧 320×240 @30fps + `MockInjector`）与 alice `ControllerSession`：解码 8 帧（尺寸/序号/PTS/关键帧/亮度范围/MAE）；在收帧过程中交错发 `Tap` / `Swipe` / `Key` / `Tap` → bob 的 `MockInjector` 按顺序收到映射后的 18 条 `DesktopInput`（含 Tap 的 `MouseMove(160,120)` + 左键 down/up），帧与输入都不丢 |
//! | `host_run_can_be_cancelled_and_stops_on_closed_connection` | 持续帧源（`u32::MAX` 帧）下用 `tokio::time::timeout` 取消 `HostSession::run`（调用方取消 → 不返回 summary，`stats()` 仍可读）；随后 `close()` 再 `run()` 立即以 `ConnectionClosed` 结束（连接关闭条件） |
//! | `host_session_stops_at_max_frames_before_source_exhaustion` | 8 帧帧源 + `max_frames=3` + `input_grace=0`：只发 3 帧即结束，`stop_reason=MaxFrames`、帧源未耗尽（`remaining()==5`）、`connection_closed=false`；controller 恰好解出 3 帧（尺寸/PTS/MAE 校验） |
//!
//! 与 `tests/e2e.rs` 相同的 L2 loopback 夹具（helper 复制一份，测试文件各自独立）。
//! 每个用例 20s 总截止、单次接收 15s 超时；Host 帧源结束后的 `input_grace` 为 2s
//! （给“控制端收完最后一帧才发输入”留足慢机余量）。本机通常 0.5–2.5s。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig};
use sglink_input::{DesktopInput, MockInjector, MouseButton, map_interconnect_event};
use sglink_interconnect::channel::InputEvent;
use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use sglink_stream::{
    CODEC_H264, ControllerSession, DecodedFrame, HostSession, HostSessionConfig, HostStopReason,
    StreamError, StreamSender, TestPatternSource,
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const BITRATE_BPS: u32 = 1_000_000;
const FRAME_COUNT: u32 = 8;
/// 整个用例的等待上限（回环通常 < 3s；留足慢机/CI 余量）。
const DEADLINE: Duration = Duration::from_secs(20);
/// 单次接收的等待上限（总 DEADLINE 仍会包住整个用例）。
const RECV_TIMEOUT: Duration = Duration::from_secs(15);
/// 帧源耗尽后继续处理迟到输入的宽限（默认 500ms 对慢机偏紧，e2e 放宽到 2s）。
const INPUT_GRACE: Duration = Duration::from_secs(2);
/// 取消用例：持续帧源跑约 180ms（应已发出数帧，仍在等下一帧时被取消）。
const CANCEL_AFTER: Duration = Duration::from_millis(180);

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
    assert_eq!(a.transport_label(), "P2P 直连");
    assert_eq!(b.transport_label(), "P2P 直连");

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

/// 320×240 @ 30fps / 1 Mbps；`skip_frames=false` 保证每帧都有码流（与
/// `tests/e2e.rs` 一致：8 帧一一对应）。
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

/// 断言一帧解码结果与发送端 `TestPatternSource`（phase = 帧序号，30fps 自动 PTS）
/// 一致：尺寸/I420 校验/序号/PTS/codec/亮度范围/MAE。
fn assert_decoded_frame(phase: u32, frame: &DecodedFrame) {
    assert_eq!(
        frame.dimensions(),
        (WIDTH, HEIGHT),
        "phase {phase}: decoded dimensions"
    );
    assert_eq!(
        frame.yuv.dimensions(),
        (WIDTH as usize, HEIGHT as usize),
        "phase {phase}: yuv dimensions"
    );
    frame
        .yuv
        .validate()
        .unwrap_or_else(|error| panic!("phase {phase}: invalid decoded yuv: {error}"));
    assert_eq!(
        frame.yuv.y.len(),
        WIDTH as usize * HEIGHT as usize,
        "phase {phase}: luma plane length"
    );
    assert_eq!(
        frame.yuv.u.len(),
        (WIDTH as usize / 2) * (HEIGHT as usize / 2),
        "phase {phase}: u plane length"
    );
    assert_eq!(
        frame.yuv.v.len(),
        (WIDTH as usize / 2) * (HEIGHT as usize / 2),
        "phase {phase}: v plane length"
    );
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
        "phase {phase}: luma range too narrow ({min}..={max}), empty/constant frame?"
    );
    let reference = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase);
    let mae = luma_mae(&reference, &frame.yuv);
    assert!(mae < 20.0, "phase {phase}: luma MAE too large: {mae:.2}");
}

/// 主用例：HostSession 发 8 帧；ControllerSession 逐帧收；收帧过程中交错发输入；
/// Host 的 MockInjector 收到按顺序映射后的 DesktopInput。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_stream_eight_frames_and_inject_interleaved_input() {
    let (server, alice, bob, a, b) = connect_pair().await;

    // bob = 被控端：8 帧测试图案（320×240 @30fps）+ MockInjector（记录实际注入）。
    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        TestPatternSource::new(WIDTH, HEIGHT, FRAME_COUNT).expect("valid test pattern source"),
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession")
    .with_config(HostSessionConfig::default().with_input_grace(INPUT_GRACE));
    assert_eq!(host.screen_size(), (WIDTH, HEIGHT));

    let host_run = async move {
        let summary = host.run().await?;
        Ok::<_, StreamError>((host, summary))
    };

    let controller_run = async move {
        let mut controller = ControllerSession::new(a)?;
        let mut frames = Vec::with_capacity(FRAME_COUNT as usize);
        let mut sent_inputs = Vec::with_capacity(4);

        // 收帧的同时交错发输入：2/4/6/8 帧后各发一条（Tap / Swipe / Key / Tap）。
        // 输入与帧在同一连接的不同方向，Host 在帧间隔 + 收尾宽限里读取并注入。
        for phase in 0..FRAME_COUNT {
            let frame = controller
                .recv_frame_timeout(RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("controller recv frame {phase}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before frame {phase}"));
            frames.push(frame);

            let event = match phase {
                1 => Some(InputEvent::Tap { x: 0.5, y: 0.5 }),
                3 => Some(InputEvent::Swipe {
                    from_x: 0.25,
                    from_y: 0.5,
                    to_x: 0.75,
                    to_y: 0.5,
                    duration_ms: 120,
                }),
                5 => Some(InputEvent::Key {
                    code: 66, // Android KEYCODE_ENTER -> NamedKey::Enter
                    down: true,
                }),
                7 => Some(InputEvent::Tap { x: 0.1, y: 0.9 }),
                _ => None,
            };
            if let Some(event) = event {
                controller.send_input(&event).await.unwrap_or_else(|error| {
                    panic!("controller send input at phase {phase} ({event:?}): {error}")
                });
                sent_inputs.push(event);
            }
        }

        Ok::<_, StreamError>((controller, frames, sent_inputs))
    };

    let (host_result, controller_result) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(host_run, controller_run) })
            .await
            .expect("session e2e timed out (>20s)");

    let (host, summary) = host_result.expect("host session failed");
    let (controller, frames, sent_inputs) = controller_result.expect("controller session failed");

    // ── 帧：8 帧全部解出，尺寸/序号/PTS/关键帧/亮度/MAE 对齐发端 ──
    assert_eq!(frames.len(), FRAME_COUNT as usize, "decoded frame count");
    assert!(frames[0].keyframe, "first decoded frame must be a keyframe");
    let decoded_keyframes = frames.iter().filter(|frame| frame.keyframe).count();
    assert!(
        decoded_keyframes < frames.len(),
        "expected at least one delta frame in {FRAME_COUNT} frames"
    );
    for (phase, frame) in frames.iter().enumerate() {
        assert_decoded_frame(phase as u32, frame);
    }

    // ── Host 结束状态：帧源耗尽；发送/输入统计自洽 ──
    assert_eq!(
        summary.stop_reason,
        HostStopReason::SourceExhausted,
        "finite TestPatternSource should end as SourceExhausted"
    );
    assert_eq!(summary.frames_taken, u64::from(FRAME_COUNT));
    assert_eq!(summary.frames_sent, u64::from(FRAME_COUNT));
    assert_eq!(summary.frames_skipped, 0, "skip_frames=false must not skip");
    assert_eq!(summary.input_events, sent_inputs.len() as u64);
    assert!(
        !summary.connection_closed,
        "connection must stay open through input_grace"
    );
    assert_eq!(summary.media.frames_sent, u64::from(FRAME_COUNT));
    assert_eq!(
        summary.media.keyframes_sent, decoded_keyframes as u64,
        "host keyframes_sent must match controller keyframes"
    );
    assert_eq!(summary.media.frames_skipped, 0);
    assert!(summary.media.payload_bytes_sent > 0);
    assert!(
        summary.media.wire_bytes_sent > summary.media.payload_bytes_sent,
        "wire bytes include ULEB128/CBOR overhead: {:?}",
        summary.media
    );
    assert_eq!(summary.receiver.input_events, sent_inputs.len() as u64);
    assert_eq!(summary.receiver.frames_received, 0);
    assert_eq!(summary.receiver.frames_decoded, 0);

    // ── 输入：Tap(0.5,0.5) 映射为 (160,120) + 左键 down/up；全部输入按序注入 ──
    let expected: Vec<DesktopInput> = sent_inputs
        .iter()
        .flat_map(|event| map_interconnect_event(event, WIDTH, HEIGHT))
        .collect();
    assert_eq!(
        expected.len(),
        3 + 11 + 1 + 3,
        "Tap=3, Swipe=11, Key=1, Tap=3 DesktopInput events"
    );
    let injected = host.injector().events();
    assert_eq!(
        injected, expected,
        "MockInjector must receive every mapped DesktopInput in order (no input lost while streaming)"
    );
    assert_eq!(host.injector().len(), expected.len());
    assert_eq!(
        &injected[..3],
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
        ],
        "Tap at normalized (0.5, 0.5) on 320x240 -> MouseMove(160,120) + Left down + Left up"
    );
    assert_eq!(summary.desktop_events, expected.len() as u64);
    assert_eq!(host.stats().input_events, sent_inputs.len() as u64);
    assert_eq!(host.stats().desktop_events, expected.len() as u64);

    // ── Controller 统计/缓存：帧全解出，无缓存残留 ──
    let recv_stats = controller.stats();
    assert_eq!(recv_stats.frames_received, u64::from(FRAME_COUNT));
    assert_eq!(recv_stats.frames_decoded, u64::from(FRAME_COUNT));
    assert_eq!(recv_stats.keyframes_received, decoded_keyframes as u64);
    assert_eq!(recv_stats.undecoded_media, 0);
    assert_eq!(recv_stats.input_events, 0);
    assert_eq!(recv_stats.other_messages, 0);
    assert!(recv_stats.wire_bytes_received > 0);
    assert_eq!(controller.pending(), 0, "no buffered message left behind");

    shutdown(server, alice, bob, controller, host).await;
}

/// 取消与关闭：持续帧源 + 调用方 `tokio::time::timeout` 取消 `HostSession::run`；
/// 取消后仍可读 stats，随后 `close()` 再 `run()` 立即以 `ConnectionClosed` 结束。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_can_be_cancelled_and_stops_on_closed_connection() {
    let (server, alice, bob, a, b) = connect_pair().await;

    // 持续帧源（u32::MAX 帧 ≈ 无限）：Host 不会自行因帧源耗尽退出，只能靠取消/关闭。
    let source = TestPatternSource::new(WIDTH, HEIGHT, u32::MAX).expect("valid test source");
    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        source,
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession");

    let host_run = async move {
        // 调用方取消：timeout 到点后 `run()` future 被 drop；不返回 summary。
        let result = tokio::time::timeout(CANCEL_AFTER, host.run()).await;
        (host, result)
    };
    let controller_run = async move {
        let mut controller = ControllerSession::new(a)?;
        let mut frames = Vec::with_capacity(3);
        for phase in 0..3u32 {
            let frame = controller
                .recv_frame_timeout(RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("controller recv frame {phase}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before frame {phase}"));
            frames.push(frame);
        }
        Ok::<_, StreamError>((controller, frames))
    };

    let ((mut host, cancelled), controller_result) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(host_run, controller_run) })
            .await
            .expect("cancellation e2e timed out (>20s)");
    let (controller, frames) = controller_result.expect("controller session failed");

    assert!(
        cancelled.is_err(),
        "host.run should have been cancelled by the caller timeout"
    );
    // 取消后会话仍持有连接/统计；已发出的帧可读。
    let stats = host.stats();
    assert!(
        stats.frames_sent >= 1,
        "host should have sent some frames before cancellation: {stats:?}"
    );
    assert!(stats.frames_taken >= stats.frames_sent);
    assert_eq!(stats.frames_sent, host.media_stats().frames_sent);
    assert!(
        !host.connection().is_closed(),
        "caller cancellation drops the run future but keeps the connection usable"
    );

    // Controller 在取消前收到的 3 帧都是完整可解码的 test pattern。
    assert_eq!(frames.len(), 3);
    for (phase, frame) in frames.iter().enumerate() {
        assert_decoded_frame(phase as u32, frame);
    }
    assert!(frames[0].keyframe, "first frame must still be a keyframe");

    // 连接关闭条件：`close()` 后再次 `run()` 应立即以 ConnectionClosed 结束
    // （不取帧、不等待 input_grace）。
    host.close().await.expect("host session close");
    assert!(host.connection().is_closed());
    let summary = tokio::time::timeout(DEADLINE, host.run())
        .await
        .expect("run after close timed out")
        .expect("run after close failed");
    assert_eq!(summary.stop_reason, HostStopReason::ConnectionClosed);
    assert!(summary.connection_closed);
    assert_eq!(summary.frames_taken, stats.frames_taken);
    assert_eq!(summary.frames_sent, stats.frames_sent);
    assert_eq!(summary.input_events, 0);
    assert_eq!(summary.desktop_events, 0);
    assert!(host.injector().is_empty());

    shutdown(server, alice, bob, controller, host).await;
}

/// `max_frames` 结束条件：帧源还有帧（8 帧）但 `max_frames=3` → 只发 3 帧，
/// `stop_reason=MaxFrames`（不是 `SourceExhausted`），帧源 `remaining()==5`；
/// `input_grace=0` 时不额外等待，连接保持打开。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_session_stops_at_max_frames_before_source_exhaustion() {
    let (server, alice, bob, a, b) = connect_pair().await;

    const MAX_FRAMES: u64 = 3;
    let mut host = HostSession::new(
        b,
        StreamSender::new(test_encoder()),
        TestPatternSource::new(WIDTH, HEIGHT, FRAME_COUNT).expect("valid test source"),
        MockInjector::new(),
        (WIDTH, HEIGHT),
    )
    .expect("create HostSession")
    .with_config(
        HostSessionConfig::default()
            .with_max_frames(MAX_FRAMES)
            .with_input_grace(Duration::ZERO),
    );

    let host_run = async move {
        let summary = host.run().await?;
        Ok::<_, StreamError>((host, summary))
    };
    let controller_run = async move {
        let mut controller = ControllerSession::new(a)?;
        let mut frames = Vec::with_capacity(MAX_FRAMES as usize);
        for phase in 0..MAX_FRAMES as u32 {
            let frame = controller
                .recv_frame_timeout(RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("controller recv frame {phase}: {error}"))
                .unwrap_or_else(|| panic!("connection closed before frame {phase}"));
            frames.push(frame);
        }
        Ok::<_, StreamError>((controller, frames))
    };

    let (host_result, controller_result) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(host_run, controller_run) })
            .await
            .expect("max_frames e2e timed out (>20s)");

    let (host, summary) = host_result.expect("host session failed");
    let (controller, frames) = controller_result.expect("controller session failed");

    assert_eq!(
        summary.stop_reason,
        HostStopReason::MaxFrames,
        "max_frames must win while the source still has frames"
    );
    assert_eq!(summary.frames_taken, MAX_FRAMES);
    assert_eq!(summary.frames_sent, MAX_FRAMES);
    assert_eq!(summary.frames_skipped, 0);
    assert_eq!(summary.input_events, 0);
    assert_eq!(summary.desktop_events, 0);
    assert!(
        !summary.connection_closed,
        "max_frames ends the run but does not close the connection"
    );
    assert!(
        !host.connection().is_closed(),
        "connection stays open after run returns"
    );
    // 帧源本身还有 5 帧未取（结束原因是 max_frames，不是耗尽）。
    assert_eq!(host.source().produced(), MAX_FRAMES as u32);
    assert_eq!(host.source().remaining(), FRAME_COUNT - MAX_FRAMES as u32);
    assert_eq!(host.injector().len(), 0, "no input was sent");

    assert_eq!(frames.len(), MAX_FRAMES as usize);
    assert!(frames[0].keyframe, "first frame must be a keyframe");
    for (phase, frame) in frames.iter().enumerate() {
        assert_decoded_frame(phase as u32, frame);
    }
    assert_eq!(controller.stats().frames_decoded, MAX_FRAMES);
    assert_eq!(controller.stats().frames_received, MAX_FRAMES);
    assert_eq!(controller.pending(), 0);

    shutdown(server, alice, bob, controller, host).await;
}
