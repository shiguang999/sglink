// SPDX-License-Identifier: AGPL-3.0-or-later
//! 会话循环：把 `采集/测试帧 → 编码 → 发送`、`接收 → 解码` 与
//! `InputEvent → 映射 → 注入` 串起来，供 UI / 示例直接驱动。
//!
//! 两个互补的会话：
//!
//! | 会话 | 角色 | 拥有 | 主要方法 |
//! |---|---|---|---|
//! | [`HostSession`]（被控端） | 发视频 + 音频、收输入 | `Connection` + [`StreamSender`] + [`StreamReceiver`]（读输入）+ 帧源 + 可选音频源 + 注入器 | [`HostSession::run`]（按 fps 发视频、按帧长发 Opus 音频、处理输入） |
//! | [`ControllerSession`]（控制端） | 收视频 + 音频、发输入 | `Connection` + [`StreamReceiver`] | [`ControllerSession::recv_frame_timeout`] / [`recv_audio_timeout`](ControllerSession::recv_audio_timeout) / [`ControllerSession::send_input`] |
//!
//! **所有权与借用**：两个会话都**拥有**自己的 [`Connection`]；所有网络操作在
//! `&mut self` 方法里串行执行，因此不会出现 `Connection` 与 `StreamReceiver` /
//! `StreamSender` 的借用冲突（调用方不再能同时借连接做别的收发——需要其它
//! `LinkMessage` 时用会话暴露的 `send_link_message` / `next_message`，或
//! `into_connection()` 取回连接）。连接是单消费者的：同一时刻只应有一个
//! `recv*` 在途；本 crate 的会话方法不会并发调用 `recv`。
//!
//! # Host 循环（[`HostSession::run`]）
//!
//! ```text
//! 循环：
//!   1. 取视频帧（FrameSource::next_frame）→ 按编码器 fps 的节奏等待
//!   2. 发送第一帧立即执行；此后每帧间隔 interval = max(1, 1000/fps) ms
//!   3. 若配置了音频源（HostSession::with_audio_source）：按 20ms（帧长）节奏
//!      取 PcmFrame → AudioPipe::encode_frame → StreamSender::send_audio
//!      （与视频共用同一循环：谁先到点谁先发，互不饿死）
//!   4. 在「等待下一个视频/音频截止时间」的空隙里用 recv_input_timeout(剩余时间) 读 InputEvent：
//!      InputEvent ──map_interconnect_event(event, w, h)──▶ Vec<DesktopInput>
//!                 ──InputInjector::inject_all──▶ 桌面
//!   5. 视频源耗尽 / 达到 max_frames 只停视频；音频源耗尽只停音频；
//!      两者都结束（或连接关闭）→ 再等最多 input_grace 处理迟到输入，然后返回 HostSummary
//! ```
//!
//! - **节奏与 PTS**：两者都取 `sender.encoder().config().fps`（30fps → 33ms
//!   间隔，与 [`StreamSender::send_video`] 的自动 PTS 一致）；不另设 fps，避免
//!   节奏与 PTS 漂移。
//! - **输入不丢**：读输入用 [`StreamReceiver::recv_input_timeout`]，期间读到的
//!   视频/其它消息进入其内部 FIFO 缓存（不会丢；`next_message*` 可取回）。
//!   每帧间隔内会持续读输入直到间隔截止，收到一条立即映射/注入后继续等；
//!   帧源耗尽后的 `input_grace` 宽限再兜底处理最后到达的输入。
//! - **结束条件**（[`HostStopReason`]）：
//!   - [`HostStopReason::SourceExhausted`]：视频 `FrameSource::next_frame` 返回 `Ok(None)`
//!     （若同时配置了音频源，则音频源也已耗尽）；
//!   - [`HostStopReason::MaxFrames`]：已从帧源取 [`HostSessionConfig::max_frames`] 帧
//!     （无论编码器是否跳过；跳过的帧只计 `frames_skipped`）；若配置了音频源，
//!     音频仍会继续发送到音频源耗尽（保证 8 帧视频 + 10–20 帧音频都能发完）；
//!   - [`HostStopReason::ConnectionClosed`]：读输入时收到关闭（`Ok(None)`）、
//!     `Connection::is_closed()` 为真，或发送失败时连接已关闭（此时不再上抛
//!     `FlowError`）；
//!   - **调用方取消**：把 `run()` 的 future 放进 `tokio::select!` / `tokio::time::timeout`
//!     并 drop 它即可；取消后 `session.stats()` 仍可读（`run` 没有返回 summary）。
//!     `Connection::recv*` 是取消安全的；被取消的这次 `send_video` 至多丢当前帧
//!     （或不确定是否已发出），不会破坏后续显式 `close()`。
//! - **错误**：帧源/编码/帧过大/注入失败/flow 发送失败（连接未关闭）等以
//!   [`StreamError`] 上抛并结束 `run`；调用方应 `close()` 或重建会话。
//!   注入失败不会静默忽略：`InputInjector::inject_all` 遇错即停，错误经
//!   [`StreamError::Input`] 返回。
//! - **无背压**：每帧 `send_video` 依次 `.await`（DataChannel 发送）；帧慢于
//!   fps 时不补帧、不追帧（下一帧从本次发送完成后再计时）。没有发送队列 /
//!   丢帧策略；编码器自身的 skip_frames 行为见 `sglink-media`。
//! - **音频**：仅当用 [`HostSession::with_audio_source`] 设置了 [`AudioSource`] 时
//!   才发送音频（`HostSessionConfig::audio` 可覆盖帧格式 / Opus 参数；未设置时取
//!   第一帧 PCM 的 `AudioConfig` + 默认 `OpusConfig`）。音频帧按 `PcmFrame` 的帧长
//!   （默认 20 ms）节奏发送，PTS 由 `StreamSender::send_audio` 自动推进
//!   （0, 20, 40, …；与视频 PTS 独立）；没有发送缓冲 / 重采样 / 抖动缓冲 / AEC /
//!   音画同步。音频编码失败 → [`StreamError::Audio`]。
//!
//! # Controller 循环（[`ControllerSession`]）
//!
//! ```text
//! recv_frame_timeout(conn, timeout) ──StreamReceiver::recv_video_timeout──▶ DecodedFrame
//! recv_audio_timeout(conn, timeout) ──StreamReceiver::recv_audio_timeout──▶ OpusFrame
//! recv_audio_pcm_timeout(..., &mut AudioPipe) ──OpusDecoder──▶ PcmFrame（可选解码）
//! send_input(&InputEvent)           ──LinkMessage::Input::to_frame──▶ send_bytes
//! ```
//!
//! - `recv_frame*` 只等视频、`recv_audio*` 只等音频：期间读到的不匹配消息被 [`StreamReceiver`]
//!   缓存（`pending()` 可观察），之后用 `next_message*` / `recv_input*` 按到达顺序
//!   取回，**不会丢**；缓存里已有视频帧时 `recv_frame*` 立即返回。
//! - `send_input` / `send_link_message` 与 `recv_frame*` 交替调用（`&mut self`
//!   串行），不会与接收争用连接；UI 可以在收到一帧后发 Tap/Swipe。
//! - 超时由调用方给（`recv_frame_timeout` → [`StreamError::Timeout`]）；对端关闭时
//!   `recv_frame*` 返回 `Ok(None)`。
//!
//! 完整 e2e 用法见 `tests/session_e2e.rs` 与 README §5.3。

use std::fmt;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sglink_audio::{AudioConfig, AudioPipe, OpusConfig, PcmFrame};
use sglink_flow::Connection;
use sglink_input::{InputInjector, map_interconnect_event};
use sglink_interconnect::channel::{InputEvent, LinkMessage};

use crate::audio_source::AudioSource;
use crate::error::StreamError;
use crate::protocol::{DecodedFrame, Incoming, OpusFrame};
use crate::receiver::{ReceiverStats, StreamReceiver};
use crate::sender::{
    AudioStats, MediaStats, StreamSender, send_input as send_input_frame, send_link_message,
};
use crate::source::FrameSource;

/// 后台采集帧源还没有新帧时的重试间隔（[`HostSession::run`] 用）。
///
/// xcap 单帧抓取在 macOS 约 74–97 ms，编码器 fps 通常是 30，所以绝大多数视频
/// 时隙里帧源都还没产出新帧。这里用毫秒级退避**不阻塞**会话循环（等待期间音频、
/// 输入照常处理），而不是在 tokio 任务里同步等抓帧完成。
const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(2);

/// 被控端（Host）会话的配置。
///
/// 用 [`HostSession::with_config`] 设置；默认值适合“持续采集 + 连接关闭才结束”
/// 的 UI 用法（`max_frames = None`，`input_grace = 500ms`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSessionConfig {
    /// 最多从帧源取多少帧；`None` = 直到帧源耗尽（或连接关闭）。
    ///
    /// 计数包含被编码器跳过的帧（`frames_taken`，不是 `frames_sent`）。达到该值后
    /// 不再取帧，但会继续处理 `input_grace` 内的输入。
    pub max_frames: Option<u64>,
    /// 帧源耗尽（或达到 `max_frames`）后，额外等待并注入输入的最长时间。
    ///
    /// 用于收尾时处理对端在最后一帧之后才发出的输入（例如控制端收完最后一帧才
    /// 发 Tap）。`Duration::ZERO` = 立即结束。默认 500ms；e2e 用更长值（2s）避免
    /// 慢机竞态。持续采集的 UI Host 不会触发这一阶段（帧源不会耗尽）。
    pub input_grace: Duration,
    /// 音频编码选项（`None` = 未通过配置启用；若同时用
    /// [`HostSession::with_audio_source`] 设置了音频源，则使用默认
    /// [`HostAudioConfig`]：48 kHz / 2ch / 20 ms + 默认 `OpusConfig`）。
    ///
    /// 设为 `Some` 且设置了音频源时：音频帧格式必须与 `config` 一致，Opus 参数取
    /// `opus`。设为 `Some` 但**没有**设置音频源时，`HostSession::run` 返回
    /// [`StreamError::Source`]（避免“以为开了音频其实没发”）。
    pub audio: Option<HostAudioConfig>,
}

impl Default for HostSessionConfig {
    fn default() -> Self {
        Self {
            max_frames: None,
            input_grace: Duration::from_millis(500),
            audio: None,
        }
    }
}

impl HostSessionConfig {
    /// 设置 [`Self::max_frames`]（最多取 N 帧）。
    #[must_use]
    pub const fn with_max_frames(mut self, max_frames: u64) -> Self {
        self.max_frames = Some(max_frames);
        self
    }

    /// 设置 [`Self::input_grace`]（帧源结束后的输入宽限时长）。
    #[must_use]
    pub const fn with_input_grace(mut self, input_grace: Duration) -> Self {
        self.input_grace = input_grace;
        self
    }

    /// 设置 [`Self::audio`]（音频编码选项 + 启用音频）。
    ///
    /// 需配合 [`HostSession::with_audio_source`] 使用；`Some` 但无音频源时
    /// `run()` 返回 [`StreamError::Source`]。
    #[must_use]
    pub const fn with_audio(mut self, audio: HostAudioConfig) -> Self {
        self.audio = Some(audio);
        self
    }

    /// 设置音频帧格式（48 kHz、1/2 声道、5–60 ms；Opus 参数用默认值）。
    ///
    /// 等价于 `with_audio(HostAudioConfig::new(config))`。
    #[must_use]
    pub fn with_audio_config(self, config: AudioConfig) -> Self {
        self.with_audio(HostAudioConfig::new(config))
    }
}

/// 被控端会话的音频选项（[`HostSessionConfig::audio`]）。
///
/// - [`AudioConfig`]：PCM 帧格式（48 kHz、1/2 声道、5–60 ms；默认立体声 20 ms）；
/// - [`OpusConfig`]：Opus 码率 / FEC / DTX / complexity 等（默认 64 kbps、Voip）。
///
/// `AudioPipe` 会用这两个值各创建一个 `OpusEncoder` / `OpusDecoder`；编码结果经
/// `StreamSender::send_audio` 以 `MediaPacket{codec:2}` 发送。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostAudioConfig {
    /// PCM 帧格式（也是 Opus 编码器格式）。
    pub config: AudioConfig,
    /// Opus 编码参数。
    pub opus: OpusConfig,
}

impl Default for HostAudioConfig {
    fn default() -> Self {
        Self {
            config: AudioConfig::stereo(),
            opus: OpusConfig::default(),
        }
    }
}

impl HostAudioConfig {
    /// 用默认 Opus 参数（64 kbps / Voip）为给定帧格式创建音频选项。
    ///
    /// 帧格式在创建 `AudioPipe`（`HostSession::run` 首帧）时校验；非法 →
    /// [`StreamError::Audio`]。
    #[must_use]
    pub fn new(config: AudioConfig) -> Self {
        Self {
            config,
            opus: OpusConfig::default(),
        }
    }

    /// 覆盖 Opus 编码参数。
    #[must_use]
    pub const fn with_opus(mut self, opus: OpusConfig) -> Self {
        self.opus = opus;
        self
    }
}

/// [`HostSession`] 的实时计数（`run` 前后都可读；不包含 `run` 的结束原因）。
///
/// `run` 返回的 [`HostSummary`] 含同样的计数，外加结束原因与收发统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostStats {
    /// 已从帧源取出的帧数（含被编码器跳过的帧；发送失败的那一帧也计入）。
    pub frames_taken: u64,
    /// 已成功发送的编码帧数（来自 `StreamSender` 的 `frames_sent`）。
    pub frames_sent: u64,
    /// 编码器为达码率跳过、未发送的帧数（`StreamSender` 的 `frames_skipped`）。
    pub frames_skipped: u64,
    /// 收到并处理的 `InputEvent` 数（含映射为空的动作，如未知键码）。
    pub input_events: u64,
    /// 实际交给注入器的 `DesktopInput` 条数（Tap=3、Swipe=11、Key/Text=1、未知键=0）。
    pub desktop_events: u64,
    /// 已从音频源取出的 PCM 帧数（未设置音频源时恒为 0）。
    pub audio_frames_taken: u64,
    /// 已成功发送的 Opus 音频帧数（`StreamSender::audio_stats().frames_sent`）。
    pub audio_frames_sent: u64,
}

/// [`HostSession::run`] 的结束原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostStopReason {
    /// 视频帧源耗尽（`FrameSource::next_frame` 返回 `Ok(None)`；若配置了音频源，
    /// 则音频源也已耗尽）。
    SourceExhausted,
    /// 已从视频帧源取满 [`HostSessionConfig::max_frames`] 帧（若配置了音频源，
    /// 音频仍继续发送到音频源耗尽）。
    MaxFrames,
    /// 连接已关闭（读输入得到 `Ok(None)`、`is_closed()` 或发送时连接已关闭）。
    ConnectionClosed,
}

/// [`HostSession::run`] 的结果快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSummary {
    /// 本次 `run` 的结束原因。
    pub stop_reason: HostStopReason,
    /// 已从帧源取出的帧数（含被跳过的帧；发送失败的那一帧也计入）。
    pub frames_taken: u64,
    /// 已成功发送的编码帧数。
    pub frames_sent: u64,
    /// 被编码器跳过、未发送的帧数。
    pub frames_skipped: u64,
    /// 收到并处理的 `InputEvent` 数。
    pub input_events: u64,
    /// 交给注入器的 `DesktopInput` 条数。
    pub desktop_events: u64,
    /// 已从音频源取出的 PCM 帧数。
    pub audio_frames_taken: u64,
    /// 已成功发送的 Opus 音频帧数。
    pub audio_frames_sent: u64,
    /// 发端累计统计（`StreamSender::stats()`）。
    pub media: MediaStats,
    /// 发端累计音频统计（`StreamSender::audio_stats()`；含负载/整帧字节数）。
    pub audio: AudioStats,
    /// 入站累计统计（`StreamReceiver::stats()`；主机侧通常只有 input_events）。
    pub receiver: ReceiverStats,
    /// 结束时连接是否处于关闭状态（含输入宽限期间被对端关闭）。
    pub connection_closed: bool,
}

/// 被控端会话：**取帧 → 编码 → 发送**，同时**读 `InputEvent` → 映射 → 注入**。
///
/// 泛型 `S` 是 [`FrameSource`]（[`TestPatternSource`](crate::TestPatternSource) /
/// [`XcapFrameSource`](crate::XcapFrameSource) / 自定义源），`I` 是
/// [`sglink_input::InputInjector`]（`EnigoInjector` / `MockInjector` / 自定义）。
/// `HostSession::new` 会创建自己的 [`StreamReceiver`] 来读输入（OpenH264 解码器
/// 初始化失败时返回 [`StreamError::Media`]）；`sender` 的编码器配置决定 fps。
///
/// 用法：
///
/// ```no_run
/// use std::time::Duration;
///
/// use sglink_input::MockInjector;
/// use sglink_media::{VideoEncoder, VideoEncoderConfig};
/// use sglink_stream::{
///     HostSession, HostSessionConfig, StreamSender, TestPatternSource, StreamError,
/// };
///
/// # async fn demo(conn: sglink_flow::Connection) -> Result<(), StreamError> {
/// let sender = StreamSender::new(VideoEncoder::new(
///     VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false),
/// )?);
/// let mut host = HostSession::new(
///     conn,
///     sender,
///     TestPatternSource::new(320, 240, 8)?,
///     MockInjector::new(),
///     (320, 240), // 输入映射用的屏幕像素尺寸
/// )?
/// .with_config(HostSessionConfig::default().with_input_grace(Duration::from_secs(2)));
///
/// // 调用方取消：tokio::time::timeout / tokio::select! 包住 run()。
/// let summary = tokio::time::timeout(Duration::from_secs(30), host.run())
///     .await
///     .expect("session timed out")?;
/// assert_eq!(summary.frames_sent, 8);
/// # Ok(())
/// # }
/// ```
pub struct HostSession<S, I> {
    conn: Connection,
    sender: StreamSender,
    receiver: StreamReceiver,
    source: S,
    injector: I,
    screen_size: (u32, u32),
    config: HostSessionConfig,
    stats: HostStats,
    /// 尚未移入 [`HostSession::audio`] 的音频源（`run` 首次启动时初始化 AudioPipe）。
    audio_source: Option<Box<dyn AudioSource>>,
    /// 音频运行时（首次 `run` 时由 `audio_source` + 配置创建；取消后可继续）。
    audio: Option<HostAudioRuntime>,
    /// 剪贴板桥（可选；见 [`ClipboardBridge`]）：收到 `InputEvent::Clipboard` 时写本机剪贴板；
    /// 同时每 500ms 读一次本机剪贴板，变化时把 `LinkMessage::Event(ClipboardText)` 发给控制端（反向同步）。
    clipboard: Option<Box<dyn ClipboardBridge>>,
    /// 下一次轮询本机剪贴板的时间（`None` = 还没轮询过）。
    clipboard_poll_at: Option<Instant>,
    /// 最近一次「已同步」的剪贴板文本（收到控制端文本 / 已发给控制端），用于防回声。
    last_clipboard: Option<String>,
}

/// 剪贴板桥（被控端）：`set_text` 写入本机剪贴板（收到控制端 `InputEvent::Clipboard` 时调用）。
///
/// 由 UI 层实现（例如 `arboard`）；`sglink-stream` 本身不依赖系统剪贴板库。
/// 目前只做「控制端 → 被控端」单向同步（见 `计划-v10` P1-5）。
pub trait ClipboardBridge: Send {
    /// 把 `text` 写入本机剪贴板（失败可忽略，不能 panic）。
    fn set_text(&mut self, text: &str);

    /// 读本机剪贴板文本（`None` = 读不到/不可用）。默认 `None` = 不做「被控端 → 控制端」反向同步。
    fn get_text(&mut self) -> Option<String> {
        None
    }
}

impl<S, I> fmt::Debug for HostSession<S, I> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostSession")
            .field("conn", &self.conn)
            .field("sender", &self.sender)
            .field("receiver", &self.receiver)
            .field("screen_size", &self.screen_size)
            .field("config", &self.config)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl<S: FrameSource, I: InputInjector> HostSession<S, I> {
    /// 创建被控端会话。
    ///
    /// - `conn`：与对端（控制端）建好的连接；会话拥有它（`&mut self` 串行收发）；
    /// - `sender`：编码器 + 发送端，fps/PTS 来自其 `VideoEncoder` 配置；
    /// - `source`：帧源（[`TestPatternSource`](crate::TestPatternSource) /
    ///   [`XcapFrameSource`](crate::XcapFrameSource) / 自定义）；
    /// - `injector`：输入注入器（真实 `EnigoInjector` 或测试 `MockInjector`）；
    /// - `screen_size`：`map_interconnect_event` 用的屏幕像素宽高
    ///   （`Tap`/`Swipe` 归一化坐标映射到 `0..=w-1` / `0..=h-1`；与采集尺寸一致，
    ///   不要传 0 以外的随意值；0 会让 Tap/Swipe 映射为空，Key/Text 仍可用）。
    ///
    /// # 错误
    ///
    /// 为读输入创建 [`StreamReceiver`]（OpenH264 解码器）失败时返回
    /// [`StreamError::Media`]；其余参数不在此处校验（帧尺寸与编码器不一致会在
    /// `run` 内由编码器报 [`StreamError::Media`]）。
    pub fn new(
        conn: Connection,
        sender: StreamSender,
        source: S,
        injector: I,
        screen_size: (u32, u32),
    ) -> Result<Self, StreamError> {
        Ok(Self {
            conn,
            sender,
            receiver: StreamReceiver::new()?,
            source,
            injector,
            screen_size,
            config: HostSessionConfig::default(),
            stats: HostStats::default(),
            audio_source: None,
            audio: None,
            clipboard: None,
            clipboard_poll_at: None,
            last_clipboard: None,
        })
    }

    /// 应用 [`HostSessionConfig`]（链式；需在 `run` 之前）。
    #[must_use]
    pub fn with_config(mut self, config: HostSessionConfig) -> Self {
        self.config = config;
        self
    }

    /// 设置会话的音频源（链式；需在 `run` 之前）。
    ///
    /// 设置后 `run` 会按音频帧的帧长（默认 20 ms）节奏发送 Opus 音频，与视频/输入
    /// 共用同一循环。音频编码配置取 [`HostSessionConfig::audio`]（未设置时取第一帧
    /// PCM 的 [`AudioConfig`] + 默认 [`OpusConfig`]）；可重复调用，后者覆盖前者。
    ///
    /// 音频源可以是 [`SineToneSource`](crate::SineToneSource) /
    /// [`TestToneSource`](crate::TestToneSource)（同义），或自定义
    /// [`AudioSource`]（例如包装 `sglink_audio::MicCapture` 的麦克风源）。
    #[must_use]
    pub fn with_audio_source<A>(mut self, source: A) -> Self
    where
        A: AudioSource + 'static,
    {
        self.audio_source = Some(Box::new(source));
        self
    }

    /// 设置剪贴板桥（链式；需在 `run` 之前）：收到控制端 `InputEvent::Clipboard` 时写本机剪贴板。
    #[must_use]
    pub fn with_clipboard(mut self, bridge: Box<dyn ClipboardBridge>) -> Self {
        self.clipboard = Some(bridge);
        self
    }

    /// 运行会话循环，直到**视频帧源与音频源都耗尽**、达到 `max_frames`（仅视频）或
    /// 连接关闭。
    ///
    /// 细节、节奏、输入处理与结束条件见本文件顶部模块文档与 README §5.3。
    /// 视频按编码器 fps 节奏发送；设置音频源后，音频按帧长（默认 20 ms）节奏发送，
    /// 二者谁先到点谁先发（同一循环内交替 `send_video` / `send_audio`），互不饿死。
    ///
    /// **取消**：`run` 借用 `&mut self`；调用方用 `tokio::time::timeout` 或
    /// `tokio::select!` 包住它并在取消时 drop future。取消后会话仍持有连接与统计
    /// （`stats()` 可读），可继续 `next_message*` 或显式 `close().await`。
    ///
    /// # 错误
    ///
    /// 帧源 / 音频源错误、音频编解码错误（[`StreamError::Audio`]）、视频编码/帧过大
    /// 错误、输入注入错误（[`StreamError::Input`]）、flow 读/发送错误（连接已关闭导致
    /// 的发送失败会转为正常结束而非错误）等。`HostSessionConfig.audio` 为 `Some` 但
    /// 未设置音频源 → [`StreamError::Source`]。
    pub async fn run(&mut self) -> Result<HostSummary, StreamError> {
        self.prepare_audio()?;
        // P2-2 多显示器：会话开始时把被控端显示器列表发给控制端（仅支持切换的帧源；失败不影响会话）。
        if self.source.supports_display_switch()
            && let Ok(monitors) = sglink_media::capture::list_monitors()
        {
            let displays: Vec<sglink_interconnect::channel::DisplayInfo> = monitors
                .iter()
                .enumerate()
                .map(
                    |(index, monitor)| sglink_interconnect::channel::DisplayInfo {
                        index: u32::try_from(index).unwrap_or(u32::MAX),
                        name: monitor.name.clone(),
                        width: monitor.width,
                        height: monitor.height,
                        is_primary: monitor.is_primary.unwrap_or(false),
                    },
                )
                .collect();
            if !displays.is_empty() {
                let message = LinkMessage::Displays(displays);
                let _ = send_link_message(&mut self.conn, &message).await;
            }
        }
        // 帧间隔按「当前编码器配置」每帧重算：`InputEvent::VideoSettings` 改 fps 后立即生效。
        let mut next_video_at = Instant::now();
        let mut next_audio_at = Instant::now();
        // `max_frames == 0`：不取视频；若配置了音频源，音频仍会发送到音频源耗尽。
        let mut video_done = self.config.max_frames == Some(0);
        let mut video_capped = video_done;
        let mut audio_done = self.audio.is_none();

        let stop_reason = loop {
            if self.conn.is_closed() {
                break HostStopReason::ConnectionClosed;
            }
            if let Some(max_frames) = self.config.max_frames
                && !video_done
                && self.stats.frames_taken >= max_frames
            {
                video_done = true;
                video_capped = true;
            }
            if video_done && audio_done {
                break if video_capped {
                    HostStopReason::MaxFrames
                } else {
                    HostStopReason::SourceExhausted
                };
            }

            let now = Instant::now();
            // 剪贴板反向同步（被控端 → 控制端）：每 500ms 读一次本机剪贴板，文本变化就发 ClipboardText。
            if self.clipboard.is_some() && self.clipboard_poll_at.is_none_or(|at| now >= at) {
                self.clipboard_poll_at = Some(now + Duration::from_millis(500));
                let mut changed: Option<String> = None;
                if let Some(bridge) = self.clipboard.as_mut()
                    && let Some(text) = bridge.get_text()
                    && !text.is_empty()
                    && self.last_clipboard.as_deref() != Some(text.as_str())
                {
                    changed = Some(text);
                }
                if let Some(text) = changed {
                    self.last_clipboard = Some(text.clone());
                    let message = LinkMessage::Event(
                        sglink_interconnect::InterconnectEvent::ClipboardText(text),
                    );
                    let _ = send_link_message(&mut self.conn, &message).await;
                }
            }
            let video_due = !video_done && now >= next_video_at;
            let audio_due = !audio_done && now >= next_audio_at;

            if !video_due && !audio_due {
                // 等最近的下一个截止时间；期间持续读输入（不丢、不阻塞节奏）。
                let deadline = match (video_done, audio_done) {
                    (true, false) => next_audio_at,
                    (false, true) => next_video_at,
                    _ => next_video_at.min(next_audio_at),
                };
                match self.wait_until_or_closed(deadline).await? {
                    WaitOutcome::Closed => {
                        break HostStopReason::ConnectionClosed;
                    }
                    WaitOutcome::Deadline => {}
                }
                // 超时与对端关闭可能竞态：再确认一次。
                if self.conn.is_closed() {
                    break HostStopReason::ConnectionClosed;
                }
                continue;
            }

            if video_due {
                if self.source.frame_ready() {
                    match self.source.next_frame()? {
                        Some(frame) => {
                            self.stats.frames_taken += 1;
                            match self.sender.send_video(&mut self.conn, &frame).await {
                                Ok(stats) => {
                                    self.stats.frames_sent = stats.frames_sent;
                                    self.stats.frames_skipped = stats.frames_skipped;
                                }
                                // 关闭导致的发送失败按「连接关闭」正常结束，不把 Flow 错误抛给 UI。
                                Err(_error) if self.conn.is_closed() => {
                                    break HostStopReason::ConnectionClosed;
                                }
                                Err(error) => return Err(error),
                            }
                            // 不追帧：下一帧从本次发送完成后开始计时；慢编码/慢网络只会降低实际 fps。
                            let fps = self.sender.encoder().config().fps.max(1);
                            let interval = Duration::from_millis(u64::from((1000 / fps).max(1)));
                            next_video_at = Instant::now() + interval;
                        }
                        // 视频源耗尽只结束视频；若配置了音频源，音频继续发到音频源耗尽。
                        None => video_done = true,
                    }
                } else {
                    // 异步/后台采集的帧源（`XcapFrameSource`）还没抓到新帧：**不阻塞**
                    // 会话循环，几毫秒后再试；这段等待里音频与输入照常处理。
                    // 同步帧源（`TestPatternSource` 等）的 `frame_ready()` 恒为 true，
                    // 走不到这里，行为与加这个方法之前完全一致。
                    next_video_at = Instant::now() + CAPTURE_POLL_INTERVAL;
                }
            }

            if audio_due {
                // 取 PCM → AudioPipe 编码为 Opus → send_audio；音频源耗尽只停音频。
                let Some(audio) = self.audio.as_mut() else {
                    audio_done = true;
                    continue;
                };
                let Some(frame) = audio.next_pcm()? else {
                    audio_done = true;
                    continue;
                };
                self.stats.audio_frames_taken += 1;
                let packet = audio.encode(&frame)?;
                let audio_config = audio.config().unwrap_or_else(|| frame.config());
                match self
                    .sender
                    .send_audio(&mut self.conn, &packet, audio_config)
                    .await
                {
                    Ok(stats) => {
                        self.stats.audio_frames_sent = stats.frames_sent;
                    }
                    Err(_error) if self.conn.is_closed() => {
                        break HostStopReason::ConnectionClosed;
                    }
                    Err(error) => return Err(error),
                }
                // 不追帧：下一音频帧从本次发送完成后按帧长（默认 20 ms）计时。
                next_audio_at = Instant::now() + frame.config().frame_duration();
            }
        };

        let mut connection_closed =
            stop_reason == HostStopReason::ConnectionClosed || self.conn.is_closed();

        // 帧源结束（或 max_frames）后，再给迟到输入一个有限的宽限窗口。
        if matches!(
            stop_reason,
            HostStopReason::SourceExhausted | HostStopReason::MaxFrames
        ) && !self.config.input_grace.is_zero()
        {
            let grace_deadline = Instant::now() + self.config.input_grace;
            if matches!(
                self.wait_until_or_closed(grace_deadline).await?,
                WaitOutcome::Closed
            ) {
                connection_closed = true;
            }
            connection_closed |= self.conn.is_closed();
        }

        let media = self.sender.stats();
        let audio = self.sender.audio_stats();
        let receiver = self.receiver.stats();
        Ok(HostSummary {
            stop_reason,
            frames_taken: self.stats.frames_taken,
            frames_sent: media.frames_sent,
            frames_skipped: media.frames_skipped,
            input_events: self.stats.input_events,
            desktop_events: self.stats.desktop_events,
            audio_frames_taken: self.stats.audio_frames_taken,
            audio_frames_sent: audio.frames_sent,
            media,
            audio,
            receiver,
            connection_closed,
        })
    }

    /// 首次 `run` 时把 `audio_source` + 配置（+ 首帧 PCM 格式）初始化成
    /// [`HostAudioRuntime`]；已有运行时时校验配置未变。
    fn prepare_audio(&mut self) -> Result<(), StreamError> {
        if self.audio.is_none() {
            if let Some(source) = self.audio_source.take() {
                let (requested_config, opus) = match self.config.audio {
                    Some(audio) => (Some(audio.config), audio.opus),
                    None => (None, OpusConfig::default()),
                };
                self.audio = Some(HostAudioRuntime {
                    source,
                    pipe: None,
                    config: None,
                    requested_config,
                    opus,
                });
            } else if self.config.audio.is_some() {
                return Err(StreamError::Source(
                    "HostSessionConfig.audio 已启用但未设置音频源；请用 HostSession::with_audio_source(...) 设置"
                        .to_owned(),
                ));
            }
            return Ok(());
        }
        // 同会话第二次 run（取消后继续 / 重复调用）：音频帧格式不可在两次 run 之间改变。
        if let (Some(audio), Some(requested)) = (self.audio.as_mut(), self.config.audio) {
            if audio.pipe.is_some() {
                if audio.config != Some(requested.config) {
                    return Err(StreamError::Source(format!(
                        "HostSession 已在音频帧格式 {:?} 上启动，不能改为 {:?}",
                        audio.config, requested.config
                    )));
                }
            } else {
                audio.requested_config = Some(requested.config);
                audio.opus = requested.opus;
            }
        }
        Ok(())
    }

    /// 等待到 `deadline`，期间不断读输入事件并映射/注入；到点或连接关闭时返回。
    async fn wait_until_or_closed(
        &mut self,
        deadline: Instant,
    ) -> Result<WaitOutcome, StreamError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(WaitOutcome::Deadline);
            }
            match self
                .receiver
                .recv_input_timeout(&mut self.conn, remaining)
                .await
            {
                Ok(Some(event)) => self.handle_input(&event)?,
                Ok(None) => return Ok(WaitOutcome::Closed),
                // `recv_input_timeout` 的整个等待已含 deadline；超时即到点。
                Err(StreamError::Timeout { .. }) => return Ok(WaitOutcome::Deadline),
                Err(error) => return Err(error),
            }
        }
    }

    /// `InputEvent` → `map_interconnect_event(screen_w, screen_h)` → `inject_all`。
    ///
    /// `InputEvent::Clipboard` 不注入桌面输入，而是交给 [`ClipboardBridge`] 写本机剪贴板。
    fn handle_input(&mut self, event: &InputEvent) -> Result<(), StreamError> {
        if let InputEvent::SelectDisplay { index } = event {
            // P2-2 多显示器：切换采集的显示器（帧源支持时）。
            self.stats.input_events += 1;
            let _ = self.source.select_display(*index as usize);
            return Ok(());
        }
        if let InputEvent::VideoSettings { fps, bitrate_bps } = event {
            // P2-1 画质调节：运行时改编码器帧率 / 码率（0 = 该项不变）。失败忽略（保留旧配置）。
            self.stats.input_events += 1;
            let encoder = self.sender.encoder_mut();
            if *fps > 0 {
                let _ = encoder.set_fps(*fps);
            }
            if *bitrate_bps > 0 {
                let _ = encoder.set_bitrate(*bitrate_bps);
            }
            return Ok(());
        }
        if let InputEvent::Clipboard { text } = event {
            self.stats.input_events += 1;
            if let Some(bridge) = self.clipboard.as_mut() {
                bridge.set_text(text);
                self.last_clipboard = Some(text.clone());
            }
            return Ok(());
        }
        self.stats.input_events += 1;
        let mapped = map_interconnect_event(event, self.screen_size.0, self.screen_size.1);
        // `inject_all` 遇错即停不回滚；错误原样上抛为 StreamError::Input。
        self.injector.inject_all(&mapped)?;
        self.stats.desktop_events += mapped.len() as u64;
        Ok(())
    }
}

/// 被控端音频运行时：`AudioSource` + 按需创建的 `AudioPipe`（首帧确定帧格式）。
struct HostAudioRuntime {
    source: Box<dyn AudioSource>,
    /// 第一帧 PCM 到达时创建（帧格式取第一帧；需与 `requested_config` 一致）。
    pipe: Option<AudioPipe>,
    /// 实际使用的帧格式（`pipe` 创建后为 `Some`）。
    config: Option<AudioConfig>,
    /// [`HostSessionConfig::audio`] 指定的帧格式（`Some` 时必须与音频源一致）。
    requested_config: Option<AudioConfig>,
    /// Opus 编码参数（[`HostSessionConfig::audio`] 或默认 `OpusConfig`）。
    opus: OpusConfig,
}

impl HostAudioRuntime {
    /// 当前生效（或配置请求）的音频帧格式。
    fn config(&self) -> Option<AudioConfig> {
        self.config.or(self.requested_config)
    }

    /// 取下一帧 PCM；第一帧到达时校验帧格式并创建 `AudioPipe`。
    fn next_pcm(&mut self) -> Result<Option<PcmFrame>, StreamError> {
        let Some(frame) = self.source.next_audio()? else {
            return Ok(None);
        };
        let actual = frame.config();
        if let Some(requested) = self.requested_config
            && requested != actual
        {
            return Err(StreamError::Source(format!(
                "音频源帧格式 {actual:?} 与 HostSessionConfig.audio 配置 {requested:?} 不一致"
            )));
        }
        if self.pipe.is_none() {
            let pipe = AudioPipe::new(actual, self.opus).map_err(StreamError::Audio)?;
            self.pipe = Some(pipe);
            self.config = Some(actual);
        }
        Ok(Some(frame))
    }

    /// 用 `AudioPipe`（Opus 编码器）编码一帧 PCM。
    fn encode(&mut self, frame: &PcmFrame) -> Result<Vec<u8>, StreamError> {
        let Some(pipe) = self.pipe.as_mut() else {
            return Err(StreamError::Source(
                "HostSession 音频编码器尚未初始化（需要至少一帧 PCM）".to_owned(),
            ));
        };
        pipe.encode_frame(frame).map_err(StreamError::Audio)
    }
}

impl<S, I> HostSession<S, I> {
    /// 当前配置。
    #[must_use]
    pub const fn config(&self) -> &HostSessionConfig {
        &self.config
    }

    /// 输入映射使用的屏幕像素尺寸（`width, height`）。
    #[must_use]
    pub const fn screen_size(&self) -> (u32, u32) {
        self.screen_size
    }

    /// 底层发送端（只读；`stats()` / `encoder()` / `encoder_mut()`）。
    #[must_use]
    pub const fn sender(&self) -> &StreamSender {
        &self.sender
    }

    /// 底层发送端（可变；例如运行前/运行后调用 `encoder_mut().apply_qos_target()`）。
    pub fn sender_mut(&mut self) -> &mut StreamSender {
        &mut self.sender
    }

    /// 帧源（只读）。
    #[must_use]
    pub const fn source(&self) -> &S {
        &self.source
    }

    /// 帧源（可变）。
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// 注入器（只读；e2e 用它检查 `MockInjector::events()`）。
    #[must_use]
    pub const fn injector(&self) -> &I {
        &self.injector
    }

    /// 注入器（可变）。
    pub fn injector_mut(&mut self) -> &mut I {
        &mut self.injector
    }

    /// 底层 connection（只读；`is_closed()` / `level()` / `transport_label()`）。
    #[must_use]
    pub const fn connection(&self) -> &Connection {
        &self.conn
    }

    /// 底层 connection（可变；高级用法，注意不要与会话的收发交错）。
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// 取回底层 connection（丢弃帧源/注入器/发送端/接收端）。
    #[must_use]
    pub fn into_connection(self) -> Connection {
        self.conn
    }

    /// 实时计数（`run` 期间每帧/每条输入更新；取消后可读）。
    #[must_use]
    pub const fn stats(&self) -> HostStats {
        self.stats
    }

    /// 当前生效的音频帧格式；`None` = 未启用音频（既未设置音频源，也未配置
    /// `HostSessionConfig.audio`）。首次 `run` 取到第一帧 PCM 后返回实际格式。
    #[must_use]
    pub fn audio_config(&self) -> Option<AudioConfig> {
        match &self.audio {
            Some(audio) => audio
                .config()
                .or(self.config.audio.map(|audio| audio.config)),
            None => self.config.audio.map(|audio| audio.config),
        }
    }

    /// 发端音频累计统计（即 `sender.audio_stats()`）。
    #[must_use]
    pub const fn audio_stats(&self) -> AudioStats {
        self.sender.audio_stats()
    }

    /// 发端累计统计（即 `sender.stats()`）。
    #[must_use]
    pub const fn media_stats(&self) -> MediaStats {
        self.sender.stats()
    }

    /// 入站累计统计（即 `receiver.stats()`；主机侧通常只有 `input_events`）。
    #[must_use]
    pub const fn receiver_stats(&self) -> ReceiverStats {
        self.receiver.stats()
    }

    /// 入站缓存中尚未交付的消息数（`run` 中读到的不匹配 input 的 Video/Other）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.receiver.pending()
    }

    /// 关闭底层连接（幂等；`run` 返回后或取消后调用）。
    ///
    /// # 错误
    ///
    /// flow 关闭失败时返回 [`StreamError::Flow`]。
    pub async fn close(&mut self) -> Result<(), StreamError> {
        self.conn.close().await?;
        Ok(())
    }

    /// 读取下一条入站消息（**不**映射/注入输入；仅用于 `Chat` 等 `Other`、或手动处理）。
    ///
    /// `run` 期间读到的非 Input 消息被 [`StreamReceiver`] 缓存，可在 `run` 结束后用
    /// 本方法取回；`run` 借用 `&mut self`，两者不能同时调用。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError> {
        self.receiver.next_message(&mut self.conn).await
    }

    /// 同 [`HostSession::next_message`]，带整个调用的超时上限。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`HostSession::next_message`]。
    pub async fn next_message_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<Incoming>, StreamError> {
        self.receiver
            .next_message_timeout(&mut self.conn, timeout)
            .await
    }

    /// 发送任意 [`LinkMessage`]（例如 `Chat`）；返回整帧字节数。
    ///
    /// # 错误
    ///
    /// 同 [`crate::send_link_message`]。
    pub async fn send_link_message(&mut self, message: &LinkMessage) -> Result<usize, StreamError> {
        send_link_message(&mut self.conn, message).await
    }
}

/// 等待下一帧截止时间或输入的结果。
enum WaitOutcome {
    /// 到点（没有待处理输入）。
    Deadline,
    /// 对端关闭了连接。
    Closed,
}

/// 控制端会话：**收视频帧并解码**、**发送输入事件**，串行使用同一条连接。
///
/// 自有 `Connection` + [`StreamReceiver`]；`recv_frame*` 与 `send_input` 都是
/// `&mut self`，因此调用方天然按“收到一帧 → 发一条输入”的顺序交替使用，不会
/// 产生连接借用冲突。`StreamReceiver` 内部自带 H.264 解码器与不匹配消息缓存：
/// 等视频期间读到的输入/其它消息**不丢**，之后由 `recv_input*` / `next_message*`
/// 按到达顺序取回。
///
/// 用法：
///
/// ```no_run
/// use std::time::Duration;
///
/// use sglink_interconnect::channel::InputEvent;
/// use sglink_stream::{ControllerSession, StreamError};
///
/// # async fn demo(conn: sglink_flow::Connection) -> Result<(), StreamError> {
/// let mut controller = ControllerSession::new(conn)?;
/// while let Some(frame) = controller
///     .recv_frame_timeout(Duration::from_secs(15))
///     .await?
/// {
///     let _ = frame.yuv; // 交给 UI 渲染 / 编码到别的格式
///     // 收到一帧后发 Tap（归一化坐标 0.5, 0.5）；对端 Host 映射并注入。
///     controller
///         .send_input(&InputEvent::Tap { x: 0.5, y: 0.5 })
///         .await?;
///     break;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ControllerSession {
    conn: Connection,
    receiver: StreamReceiver,
}

impl ControllerSession {
    /// 创建控制端会话（初始化 OpenH264 解码器）。
    ///
    /// `conn` 归会话所有；建连（`connect_peer` / `accept_incoming`）由调用方完成。
    ///
    /// # 错误
    ///
    /// 解码器初始化失败时返回 [`StreamError::Media`]。
    pub fn new(conn: Connection) -> Result<Self, StreamError> {
        Ok(Self {
            conn,
            receiver: StreamReceiver::new()?,
        })
    }

    /// 用已有的 [`StreamReceiver`] 创建（解码器/缓存由调用方持有）。
    #[must_use]
    pub fn with_receiver(conn: Connection, receiver: StreamReceiver) -> Self {
        Self { conn, receiver }
    }

    /// 底层 connection（只读）。
    #[must_use]
    pub const fn connection(&self) -> &Connection {
        &self.conn
    }

    /// 底层 connection（可变；高级用法，注意不要与会话收发交错）。
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// 取回底层 connection（丢弃接收端/解码器状态）。
    #[must_use]
    pub fn into_connection(self) -> Connection {
        self.conn
    }

    /// 关闭底层连接（幂等）。
    ///
    /// # 错误
    ///
    /// flow 关闭失败时返回 [`StreamError::Flow`]。
    pub async fn close(&mut self) -> Result<(), StreamError> {
        self.conn.close().await?;
        Ok(())
    }

    /// 收端累计统计（`StreamReceiver::stats()`）。
    #[must_use]
    pub const fn stats(&self) -> ReceiverStats {
        self.receiver.stats()
    }

    /// 内部缓存中尚未交付的消息数（`recv_frame*` 跳过的输入/其它消息）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.receiver.pending()
    }

    /// 等待并解码下一帧视频（无限等待；对端关闭返回 `Ok(None)`）。
    ///
    /// 期间读到的 `Input` / `Other` 进入内部缓存，不会丢。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::recv_video`]。
    pub async fn recv_frame(&mut self) -> Result<Option<DecodedFrame>, StreamError> {
        self.receiver.recv_video(&mut self.conn).await
    }

    /// 同 [`ControllerSession::recv_frame`]，但整个等待过程最多 `timeout`。
    ///
    /// 这是 UI 的主循环入口：每帧用 10–15s 超时，避免对端消失时永久挂起。
    /// 超时返回 [`StreamError::Timeout`]（`recv` 是取消安全的，不会丢已到达消息）。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::recv_video_timeout`]。
    pub async fn recv_frame_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<DecodedFrame>, StreamError> {
        self.receiver
            .recv_video_timeout(&mut self.conn, timeout)
            .await
    }

    /// 等待下一帧 Opus 音频（无限等待；对端关闭返回 `Ok(None)`）。
    ///
    /// 期间读到的视频帧 / 输入 / 其它消息进入内部缓存，不会丢；音频帧按到达顺序
    /// 交付，`sequence` 从 0 起递增。返回的是**未解码**的 [`OpusFrame`]（原始包 +
    /// 时间戳 + 帧格式）；需要 PCM 时用 [`ControllerSession::recv_audio_pcm`] /
    /// [`ControllerSession::recv_audio_pcm_timeout`] 或自行 `OpusDecoder::decode`。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::recv_audio`]。
    pub async fn recv_audio(&mut self) -> Result<Option<OpusFrame>, StreamError> {
        self.receiver.recv_audio(&mut self.conn).await
    }

    /// 同 [`ControllerSession::recv_audio`] 的别名（会话风格 `next_*`）。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::recv_audio`]。
    pub async fn next_audio(&mut self) -> Result<Option<OpusFrame>, StreamError> {
        self.recv_audio().await
    }

    /// 同 [`ControllerSession::recv_audio`]，但整个等待过程最多 `timeout`。
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::recv_audio_timeout`]。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::recv_audio_timeout`]。
    pub async fn recv_audio_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<OpusFrame>, StreamError> {
        self.receiver
            .recv_audio_timeout(&mut self.conn, timeout)
            .await
    }

    /// 等待下一帧音频并**解码为 PCM**（无限等待；对端关闭返回 `Ok(None)`）。
    ///
    /// `pipe` 由调用方持有（`sglink_audio::AudioPipe`，其 `config()` 必须与该帧的
    /// `OpusFrame::config` 一致，否则 [`StreamError::Protocol`]）；解码错误 →
    /// [`StreamError::Audio`]。需要 PLC / FEC 等高级解码时用 `recv_audio` 取原始包
    /// 后自行驱动 `sglink_audio::OpusDecoder`。
    ///
    /// # 错误
    ///
    /// 同 [`ControllerSession::recv_audio`]；解码失败 → [`StreamError::Audio`]；
    /// 帧格式与 `pipe` 不一致 → [`StreamError::Protocol`]。
    pub async fn recv_audio_pcm(
        &mut self,
        pipe: &mut AudioPipe,
    ) -> Result<Option<PcmFrame>, StreamError> {
        let Some(frame) = self.recv_audio().await? else {
            return Ok(None);
        };
        decode_audio_frame(pipe, &frame).map(Some)
    }

    /// 同 [`ControllerSession::recv_audio_pcm`]，但整个等待过程最多 `timeout`。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`ControllerSession::recv_audio_pcm`]。
    pub async fn recv_audio_pcm_timeout(
        &mut self,
        timeout: Duration,
        pipe: &mut AudioPipe,
    ) -> Result<Option<PcmFrame>, StreamError> {
        let Some(frame) = self.recv_audio_timeout(timeout).await? else {
            return Ok(None);
        };
        decode_audio_frame(pipe, &frame).map(Some)
    }

    /// 已收到的 Opus 音频帧数（`stats().audio_frames_received` 的便捷入口）。
    #[must_use]
    pub const fn audio_frames_received(&self) -> u64 {
        self.receiver.stats().audio_frames_received
    }

    /// 按到达顺序取下一帧已解码视频（含期间缓存的输入/其它消息时先交付它们）。
    ///
    /// 与 `recv_frame*` 二选一使用；适合要严格按到达顺序处理所有消息的调用方。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError> {
        self.receiver.next_message(&mut self.conn).await
    }

    /// 同 [`ControllerSession::next_message`]，带整个调用的超时上限。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::next_message_timeout`]。
    pub async fn next_message_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<Incoming>, StreamError> {
        self.receiver
            .next_message_timeout(&mut self.conn, timeout)
            .await
    }

    /// 等待下一条输入事件（期间读到的视频帧/其它消息进入缓存，不丢）。
    ///
    /// 控制端通常只发输入、不收输入；此方法用于双向/调试场景。
    ///
    /// # 错误
    ///
    /// 同 [`StreamReceiver::recv_input`]。
    pub async fn recv_input(&mut self) -> Result<Option<InputEvent>, StreamError> {
        self.receiver.recv_input(&mut self.conn).await
    }

    /// 同 [`ControllerSession::recv_input`]，带整个调用的超时上限。
    ///
    /// # 错误
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::recv_input_timeout`]。
    pub async fn recv_input_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<InputEvent>, StreamError> {
        self.receiver
            .recv_input_timeout(&mut self.conn, timeout)
            .await
    }

    /// 发送一条输入事件（`InputEvent` → `LinkMessage::Input` → `send_bytes`）。
    ///
    /// 返回整帧字节数。`Tap`/`Swipe` 坐标是归一化 `0.0–1.0`；对端 Host 的
    /// `HostSession` 用 `map_interconnect_event(event, screen_w, screen_h)` 映射后注入。
    ///
    /// # 错误
    ///
    /// 同 [`crate::send_input`]。
    pub async fn send_input(&mut self, event: &InputEvent) -> Result<usize, StreamError> {
        send_input_frame(&mut self.conn, event).await
    }

    /// 发送任意 [`LinkMessage`]（例如 `Chat`）；返回整帧字节数。
    ///
    /// # 错误
    ///
    /// 同 [`crate::send_link_message`]。
    pub async fn send_link_message(&mut self, message: &LinkMessage) -> Result<usize, StreamError> {
        send_link_message(&mut self.conn, message).await
    }
}

/// 用调用方的 `AudioPipe` 解码一帧 `OpusFrame`（校验帧格式一致）。
fn decode_audio_frame(pipe: &mut AudioPipe, frame: &OpusFrame) -> Result<PcmFrame, StreamError> {
    if frame.config != pipe.config() {
        return Err(StreamError::Protocol(format!(
            "音频帧格式 {:?} 与 AudioPipe 解码配置 {:?} 不一致",
            frame.config,
            pipe.config()
        )));
    }
    pipe.decode_packet(&frame.packet)
        .map_err(StreamError::Audio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_audio::{AudioConfig, OpusConfig};
    use sglink_input::MockInjector;

    #[test]
    fn default_config_and_builders() {
        let config = HostSessionConfig::default();
        assert_eq!(config.max_frames, None);
        assert_eq!(config.input_grace, Duration::from_millis(500));
        assert_eq!(config.audio, None);

        let config = config
            .with_max_frames(8)
            .with_input_grace(Duration::from_millis(1500));
        assert_eq!(config.max_frames, Some(8));
        assert_eq!(config.input_grace, Duration::from_millis(1500));
        assert_eq!(config.audio, None);
    }

    #[test]
    fn host_audio_config_and_builders() {
        let default = HostAudioConfig::default();
        assert_eq!(default.config, AudioConfig::stereo());
        assert_eq!(default.opus, OpusConfig::default());

        let mono = HostAudioConfig::new(AudioConfig::mono());
        assert_eq!(mono.config, AudioConfig::mono());
        let tuned = mono.with_opus(OpusConfig {
            bitrate: 32_000,
            ..OpusConfig::default()
        });
        assert_eq!(tuned.opus.bitrate, 32_000);
        assert_eq!(tuned.config, AudioConfig::mono());

        let config = HostSessionConfig::default().with_audio(tuned);
        assert_eq!(config.audio, Some(tuned));
        let config = HostSessionConfig::default().with_audio_config(AudioConfig::mono());
        assert_eq!(
            config.audio,
            Some(HostAudioConfig::new(AudioConfig::mono()))
        );
    }

    #[test]
    fn audio_decode_rejects_pipe_config_mismatch() {
        let mut pipe =
            AudioPipe::new(AudioConfig::stereo(), OpusConfig::default()).expect("create AudioPipe");
        let frame = OpusFrame {
            packet: vec![0x78, 0x01, 0x02],
            pts_ms: 0,
            config: AudioConfig::mono(),
            sequence: 0,
        };
        let error = decode_audio_frame(&mut pipe, &frame).expect_err("config mismatch must fail");
        assert!(matches!(error, StreamError::Protocol(_)), "{error:?}");
    }

    #[test]
    fn host_summary_serde_roundtrip() {
        let summary = HostSummary {
            stop_reason: HostStopReason::SourceExhausted,
            frames_taken: 8,
            frames_sent: 7,
            frames_skipped: 1,
            input_events: 2,
            desktop_events: 14,
            audio_frames_taken: 20,
            audio_frames_sent: 20,
            media: MediaStats {
                frames_sent: 7,
                frames_skipped: 1,
                keyframes_sent: 1,
                ..Default::default()
            },
            audio: AudioStats {
                frames_sent: 20,
                payload_bytes_sent: 3_000,
                wire_bytes_sent: 3_500,
                last_payload_bytes: 150,
                last_pts_ms: 380,
            },
            receiver: ReceiverStats {
                input_events: 2,
                ..Default::default()
            },
            connection_closed: false,
        };
        let json = serde_json::to_string(&summary).expect("serialize summary");
        let decoded: HostSummary = serde_json::from_str(&json).expect("deserialize summary");
        assert_eq!(decoded, summary);
    }

    #[test]
    fn stop_reason_serializes_as_snake_case() {
        let json = serde_json::to_string(&HostStopReason::ConnectionClosed).expect("serialize");
        assert_eq!(json, "\"connection_closed\"");
        let max: HostStopReason = serde_json::from_str("\"max_frames\"").expect("deserialize");
        assert_eq!(max, HostStopReason::MaxFrames);
    }

    #[test]
    fn host_stats_defaults_and_serde() {
        let stats = HostStats {
            frames_taken: 8,
            frames_sent: 7,
            frames_skipped: 1,
            input_events: 2,
            desktop_events: 14,
            audio_frames_taken: 20,
            audio_frames_sent: 20,
        };
        let json = serde_json::to_string(&stats).expect("serialize stats");
        let decoded: HostStats = serde_json::from_str(&json).expect("deserialize stats");
        assert_eq!(decoded, stats);

        let partial: HostStats = serde_json::from_str(r#"{"input_events":1}"#).expect("partial");
        assert_eq!(
            partial,
            HostStats {
                input_events: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn session_types_are_send_for_tokio_spawn() {
        fn assert_send<T: Send>() {}
        assert_send::<HostSession<crate::TestPatternSource, MockInjector>>();
        assert_send::<ControllerSession>();
        assert_send::<HostSummary>();
        assert_send::<HostStopReason>();
    }
}
