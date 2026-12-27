// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-stream` 端到端测试（WP7j）：真实 `sglink-server`（随机端口 + `:memory:`
//! SQLite）+ 两个 `FlowClient` 用 `RtcConfig::loopback()` 并发 `connect_peer` 建
//! L2 WebRTC DataChannel，然后把 H.264 媒体帧与 `InputEvent` 端到端传过去。
//!
//! | 测试 | 覆盖 |
//! |---|---|
//! | `streams_video_frames_and_input_over_l2_rtc` | 8 帧 320×240 `test_pattern`：编码 → `MediaPacket` → `LinkMessage::Media` → DataChannel → `VideoDecoder`；帧数/尺寸/关键帧/PTS/亮度范围/MAE；`Chat` 透传为 `Incoming::Other`；`Tap`/`Swipe`/`Key`/`Text` 输入往返 |
//! | `recv_video_buffers_interleaved_input_and_other_messages` | 视频/输入/其它消息交错：`recv_video` 暂存不匹配消息不丢；`next_message` 按到达顺序交付；序号/PTS 连续 |
//!
//! 本机没有 STUN（9585/UDP）与 coturn（9586/UDP），因此 L2 用 `RtcConfig::loopback()`
//! 覆盖（与 `sglink-flow/tests/e2e.rs` 相同：同一套 SDP 交换与 DataChannel 路径）。
//! 每个用例有 20s 总截止时间与 15s 单次接收超时（本机通常 < 2s），避免 CI 挂死。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowConfig};
use sglink_interconnect::channel::{ChatMessage, InputEvent, LinkMessage};
use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use sglink_stream::{Incoming, StreamReceiver, StreamSender, send_input, send_link_message};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const BITRATE_BPS: u32 = 1_000_000;
const FRAME_COUNT: usize = 8;
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// 整个用例的等待上限（本机回环通常 < 2s；留足慢机/CI 余量）。
const DEADLINE: Duration = Duration::from_secs(20);
/// 单次接收的等待上限（总 DEADLINE 仍会包住整个用例）。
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

/// L2 用本机回环 `RtcConfig`（不访问 STUN），并把 L2 超时放宽到 10s。
fn l2_config() -> FlowConfig {
    FlowConfig::default()
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)))
}

/// 禁用 L2，强制走 L3 TCP 中继（验证 `Connection::send_bytes` 的 `0x02` 标记语义）。
fn l3_config() -> FlowConfig {
    FlowConfig::default().with_connect_config(
        ConnectConfig::new()
            .disable(Level::P2p)
            .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
    )
}

async fn register(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

/// 起服务端 + 注册 alice/bob + 并发 `connect_peer`，断言两端都落在 L2 RTC。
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
    assert!(a.is_rtc() && !a.is_relay());

    (server, alice, bob, a, b)
}

/// 关闭两条数据连接、两个信令客户端与服务端。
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

/// 320×240 @ 30fps / 1 Mbps；`skip_frames=false` 保证每帧都有码流（与
/// `sglink-media/tests/rtc_loopback.rs` 一致）。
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

/// 断言一帧解码结果与发送端记录一致：尺寸/平面长度/关键帧/PTS/序号/亮度范围/MAE。
fn assert_decoded_frame(
    phase: usize,
    frame: &sglink_stream::DecodedFrame,
    sent: (bool, usize, u64),
) {
    let (sent_keyframe, sent_payload_len, sent_pts_ms) = sent;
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
    assert_eq!(frame.yuv.y.len(), WIDTH as usize * HEIGHT as usize);
    assert_eq!(
        frame.yuv.u.len(),
        (WIDTH as usize / 2) * (HEIGHT as usize / 2)
    );
    assert_eq!(
        frame.yuv.v.len(),
        (WIDTH as usize / 2) * (HEIGHT as usize / 2)
    );
    assert_eq!(
        frame.keyframe, sent_keyframe,
        "phase {phase}: keyframe flag"
    );
    assert_eq!(frame.pts_ms, sent_pts_ms, "phase {phase}: pts");
    assert_eq!(
        frame.payload_len, sent_payload_len,
        "phase {phase}: payload len"
    );
    assert_eq!(frame.codec, sglink_stream::CODEC_H264);
    assert_eq!(frame.sequence, phase as u64, "phase {phase}: sequence");

    let min = *frame.yuv.y.iter().min().expect("non-empty luma plane");
    let max = *frame.yuv.y.iter().max().expect("non-empty luma plane");
    assert!(
        max - min > 32,
        "phase {phase}: luma range too narrow ({min}..={max}), empty/constant frame?"
    );
    let reference = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
    let mae = luma_mae(&reference, &frame.yuv);
    assert!(mae < 20.0, "phase {phase}: luma MAE too large: {mae:.2}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_video_frames_and_input_over_l2_rtc() {
    let (server, alice, bob, mut a, mut b) = connect_pair().await;

    let mut sender = StreamSender::new(test_encoder());
    assert_eq!(sender.pts_step_ms(), 33, "30 fps -> 33ms PTS step");
    assert_eq!(sender.next_pts_ms(), 0);
    let mut receiver = StreamReceiver::new().expect("create StreamReceiver");

    // 发端循环送 8 帧（~30 FPS 节奏）；收端同时逐帧收并解码。
    let send = async {
        let mut sent = Vec::with_capacity(FRAME_COUNT);
        for phase in 0..FRAME_COUNT {
            let frame = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
            let stats = sender
                .send_video(&mut a, &frame)
                .await
                .unwrap_or_else(|error| panic!("alice send frame {phase}: {error}"));
            assert_eq!(stats.frames_sent, (phase + 1) as u64, "frames_sent");
            assert_eq!(stats.frames_skipped, 0, "skip_frames=false must not skip");
            assert_eq!(stats.last_frame_index, phase as u64);
            assert_eq!(stats.last_pts_ms, phase as u64 * 33, "auto PTS");
            sent.push((
                stats.last_was_keyframe,
                stats.last_payload_bytes,
                stats.last_pts_ms,
            ));
            tokio::time::sleep(FRAME_INTERVAL).await;
        }
        (sent, sender.stats())
    };
    let recv = async {
        let mut frames = Vec::with_capacity(FRAME_COUNT);
        for phase in 0..FRAME_COUNT {
            let frame = receiver
                .recv_video_timeout(&mut b, RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("bob recv frame {phase}: {error}"))
                .unwrap_or_else(|| panic!("stream closed before frame {phase}"));
            frames.push(frame);
        }
        frames
    };

    let ((sent, send_stats), received) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(send, recv) })
            .await
            .expect("video stream timed out");

    // 发端统计：8 帧、无跳帧、首帧关键帧、至少一个增量帧、字节数自洽。
    assert_eq!(sent.len(), FRAME_COUNT);
    assert_eq!(send_stats.frames_sent, FRAME_COUNT as u64);
    assert_eq!(send_stats.frames_skipped, 0);
    assert!(sent[0].0, "first sent frame must be a keyframe");
    assert!(
        sent.iter().any(|(keyframe, _, _)| !*keyframe),
        "expected at least one delta frame: {sent:?}"
    );
    let sent_keyframes = sent.iter().filter(|(keyframe, _, _)| *keyframe).count() as u64;
    assert_eq!(send_stats.keyframes_sent, sent_keyframes);
    assert_eq!(
        send_stats.payload_bytes_sent,
        sent.iter().map(|(_, len, _)| *len as u64).sum::<u64>()
    );
    assert!(
        send_stats.wire_bytes_sent > send_stats.payload_bytes_sent,
        "wire bytes should include ULEB128/CBOR overhead: {send_stats:?}"
    );

    // 收端：8 帧全部解出，尺寸/关键帧/PTS/序号/亮度范围/MAE 对齐发端。
    assert_eq!(received.len(), FRAME_COUNT, "receiver frame count");
    assert!(
        received[0].keyframe,
        "first received frame must be keyframe"
    );
    for (phase, frame) in received.iter().enumerate() {
        assert_decoded_frame(phase, frame, sent[phase]);
    }
    let decoded_deltas = received.iter().filter(|frame| !frame.keyframe).count();
    assert_eq!(
        decoded_deltas as u64,
        FRAME_COUNT as u64 - sent_keyframes,
        "decoded delta frame count should match sender"
    );
    let recv_stats = receiver.stats();
    assert_eq!(recv_stats.frames_received, FRAME_COUNT as u64);
    assert_eq!(recv_stats.frames_decoded, FRAME_COUNT as u64);
    assert_eq!(recv_stats.keyframes_received, send_stats.keyframes_sent);
    assert_eq!(recv_stats.undecoded_media, 0);
    assert_eq!(recv_stats.input_events, 0);
    assert_eq!(recv_stats.other_messages, 0);
    assert!(recv_stats.wire_bytes_received > 0);

    // 其它 LinkMessage 原样透传：alice 发 Chat → bob 收到 Incoming::Other(Chat)。
    let chat = ChatMessage::new("alice", "hello stream", 1_700_000_000_000);
    let wire_bytes = send_link_message(&mut a, &LinkMessage::Chat(chat.clone()))
        .await
        .expect("alice send chat");
    assert!(wire_bytes > 0);
    match receiver
        .next_message_timeout(&mut b, RECV_TIMEOUT)
        .await
        .expect("bob recv chat")
        .expect("chat message")
    {
        Incoming::Other(LinkMessage::Chat(received_chat)) => assert_eq!(received_chat, chat),
        other => panic!("expected Other(Chat), got {other:?}"),
    }
    assert_eq!(receiver.stats().other_messages, 1);

    // 输入往返：bob → alice，覆盖全部 4 种 InputEvent。
    let mut alice_receiver = StreamReceiver::new().expect("alice StreamReceiver");
    let events = [
        InputEvent::Tap { x: 0.25, y: 0.75 },
        InputEvent::Swipe {
            from_x: 0.1,
            from_y: 0.2,
            to_x: 0.9,
            to_y: 0.8,
            duration_ms: 120,
        },
        InputEvent::Key {
            code: 66,
            down: true,
        },
        InputEvent::Text {
            text: "hello 世界".into(),
        },
    ];
    for event in &events {
        let wire_bytes = send_input(&mut b, event)
            .await
            .unwrap_or_else(|error| panic!("bob send input {event:?}: {error}"));
        assert!(wire_bytes > 0);
    }
    for (index, expected) in events.iter().enumerate() {
        match alice_receiver
            .next_message_timeout(&mut a, RECV_TIMEOUT)
            .await
            .unwrap_or_else(|error| panic!("alice recv input {index}: {error}"))
            .unwrap_or_else(|| panic!("stream closed before input {index}"))
        {
            Incoming::Input(event) => assert_eq!(&event, expected, "input {index}"),
            other => panic!("expected Input({expected:?}), got {other:?}"),
        }
    }
    let alice_stats = alice_receiver.stats();
    assert_eq!(alice_stats.input_events, events.len() as u64);
    assert_eq!(alice_stats.frames_received, 0);
    assert_eq!(alice_stats.frames_decoded, 0);
    assert_eq!(alice_stats.other_messages, 0);

    shutdown(server, alice, bob, a, b).await;
}

/// 视频/输入/其它消息交错到达：`recv_video` 把不匹配消息暂存、不丢失；
/// `next_message` 按到达顺序交付缓存；`recv_video` 之后还能取回更早的输入。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recv_video_buffers_interleaved_input_and_other_messages() {
    let (server, alice, bob, mut a, mut b) = connect_pair().await;

    let mut sender = StreamSender::new(test_encoder());
    let mut bob_receiver = StreamReceiver::new().expect("bob StreamReceiver");
    let gap = Duration::from_millis(10);

    // 到达顺序：Video(0), Tap, Video(1), Chat, Video(2), Key。
    let send = async {
        let tap = InputEvent::Tap { x: 0.5, y: 0.5 };
        let key = InputEvent::Key {
            code: 66,
            down: true,
        };
        let chat = ChatMessage::new("alice", "interleaved", 42);

        sender
            .send_video(
                &mut a,
                &YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, 0),
            )
            .await
            .expect("send frame 0");
        tokio::time::sleep(gap).await;
        send_input(&mut a, &tap).await.expect("send tap");
        tokio::time::sleep(gap).await;
        sender
            .send_video(
                &mut a,
                &YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, 1),
            )
            .await
            .expect("send frame 1");
        tokio::time::sleep(gap).await;
        send_link_message(&mut a, &LinkMessage::Chat(chat.clone()))
            .await
            .expect("send chat");
        tokio::time::sleep(gap).await;
        sender
            .send_video(
                &mut a,
                &YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, 2),
            )
            .await
            .expect("send frame 2");
        tokio::time::sleep(gap).await;
        send_input(&mut a, &key).await.expect("send key");
        (tap, key, chat)
    };
    let recv = async {
        // recv_video #1：直接拿到 Video(0)。
        let f0 = bob_receiver
            .recv_video_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv frame 0")
            .expect("frame 0");
        // recv_video #2：先读到 Tap（暂存），再拿到 Video(1)。
        let f1 = bob_receiver
            .recv_video_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv frame 1")
            .expect("frame 1");
        // 暂存的 Tap 应优先于后续消息交付。
        let buffered_tap = bob_receiver
            .next_message_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv buffered tap")
            .expect("tap");
        // 缓存已空：从连接读到 Chat（在 Video(2) 之前）。
        let chat = bob_receiver
            .next_message_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv chat")
            .expect("chat");
        // 再等视频：拿到 Video(2)。
        let f2 = bob_receiver
            .recv_video_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv frame 2")
            .expect("frame 2");
        // 最后是 Key。
        let key = bob_receiver
            .next_message_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("recv key")
            .expect("key");
        (f0, f1, buffered_tap, chat, f2, key)
    };

    let ((tap, key, chat), (f0, f1, buffered_tap, chat_incoming, f2, key_incoming)) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(send, recv) })
            .await
            .expect("interleaved stream timed out");

    assert_eq!(f0.pts_ms, 0);
    assert_eq!(f1.pts_ms, 33);
    assert_eq!(f2.pts_ms, 66);
    assert_eq!(f0.sequence, 0);
    assert_eq!(f1.sequence, 1);
    assert_eq!(f2.sequence, 2);
    assert!(f0.keyframe, "frame 0 should be a keyframe");
    for frame in [&f0, &f1, &f2] {
        assert_eq!(frame.dimensions(), (WIDTH, HEIGHT));
        frame.yuv.validate().expect("valid decoded yuv");
    }

    assert_eq!(buffered_tap, Incoming::Input(tap), "buffered Tap");
    assert_eq!(
        chat_incoming,
        Incoming::Other(LinkMessage::Chat(chat)),
        "Chat passthrough"
    );
    assert_eq!(key_incoming, Incoming::Input(key), "Key after frame 2");

    let stats = bob_receiver.stats();
    assert_eq!(stats.frames_received, 3);
    assert_eq!(stats.frames_decoded, 3);
    assert_eq!(stats.input_events, 2);
    assert_eq!(stats.other_messages, 1);
    assert_eq!(stats.undecoded_media, 0);
    assert_eq!(bob_receiver.pending(), 0, "all buffered messages delivered");

    shutdown(server, alice, bob, a, b).await;
}

/// L3 中继同样可用：`Connection::send_bytes` 在中继上带 `0x02` 标记、`recv` 自动去掉；
/// 本 crate 只使用统一句柄，不混用 `as_relay_mut()` 的裸 `LinkMessage` framing。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_and_input_also_work_over_l3_tcp_relay() {
    let (server, addr) = start_server().await;
    let mut alice = register(addr, "alice", l3_config()).await;
    let mut bob = register(addr, "bob", l3_config()).await;
    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a = a.expect("alice connect_peer");
    let mut b = b.expect("bob connect_peer");
    assert!(
        matches!(a, Connection::Relay(_)),
        "alice should use L3 relay: {a:?}"
    );
    assert!(
        matches!(b, Connection::Relay(_)),
        "bob should use L3 relay: {b:?}"
    );
    assert_eq!(a.level(), Level::TcpRelay);
    assert_eq!(b.level(), Level::TcpRelay);

    let mut sender = StreamSender::new(test_encoder());
    let mut receiver = StreamReceiver::new().expect("create StreamReceiver");
    let frame_count = 3usize;

    let send = async {
        for phase in 0..frame_count {
            let frame = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
            sender
                .send_video(&mut a, &frame)
                .await
                .unwrap_or_else(|error| panic!("relay send frame {phase}: {error}"));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let tap = InputEvent::Tap { x: 0.4, y: 0.6 };
        send_input(&mut a, &tap).await.expect("relay send tap");
        tap
    };
    let recv = async {
        let mut frames = Vec::with_capacity(frame_count);
        for phase in 0..frame_count {
            let frame = receiver
                .recv_video_timeout(&mut b, RECV_TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("relay recv frame {phase}: {error}"))
                .unwrap_or_else(|| panic!("relay closed before frame {phase}"));
            frames.push(frame);
        }
        let tap = receiver
            .next_message_timeout(&mut b, RECV_TIMEOUT)
            .await
            .expect("relay recv tap")
            .expect("relay tap");
        (frames, tap)
    };

    let (tap, (frames, tap_incoming)) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(send, recv) })
            .await
            .expect("relay stream timed out");

    assert_eq!(frames.len(), frame_count);
    assert!(frames[0].keyframe, "first relay frame should be a keyframe");
    for (phase, frame) in frames.iter().enumerate() {
        assert_eq!(frame.dimensions(), (WIDTH, HEIGHT));
        assert_eq!(frame.yuv.dimensions(), (WIDTH as usize, HEIGHT as usize));
        assert_eq!(frame.pts_ms, phase as u64 * 33);
        assert_eq!(frame.sequence, phase as u64);
        let reference = YuvFrame::test_pattern(WIDTH as usize, HEIGHT as usize, phase as u32);
        let mae = luma_mae(&reference, &frame.yuv);
        assert!(
            mae < 20.0,
            "relay phase {phase}: luma MAE too large: {mae:.2}"
        );
    }
    assert_eq!(tap_incoming, Incoming::Input(tap));
    let stats = receiver.stats();
    assert_eq!(stats.frames_received, frame_count as u64);
    assert_eq!(stats.frames_decoded, frame_count as u64);
    assert_eq!(stats.input_events, 1);

    shutdown(server, alice, bob, a, b).await;
}
