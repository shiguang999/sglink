// SPDX-License-Identifier: AGPL-3.0-or-later
//! 会话循环：把 `采集/测试帧 → 编码 → 发送`、`接收 → 解码` 与
//! `InputEvent → 映射 → 注入` 串起来，供 UI / 示例直接驱动。
//!
//! 两个互补的会话：
//!
//! | 会话 | 角色 | 拥有 | 主要方法 |
//! |---|---|---|---|
//! | [`HostSession`]（被控端） | 发视频、收输入 | `Connection` + [`StreamSender`] + [`StreamReceiver`]（读输入）+ 帧源 + 注入器 | [`HostSession::run`]（按 fps 发帧 + 处理输入） |
//! | [`ControllerSession`]（控制端） | 收视频、发输入 | `Connection` + [`StreamReceiver`] | [`ControllerSession::recv_frame_timeout`] / [`ControllerSession::send_input`] |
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
//!   1. 取帧（FrameSource::next_frame）→ 按编码器 fps 的节奏等待
//!   2. 发送第一帧立即执行；此后每帧间隔 interval = max(1, 1000/fps) ms
//!   3. 在「等待下一帧」的间隔里用 recv_input_timeout(剩余时间) 读 InputEvent：
//!      InputEvent ──map_interconnect_event(event, w, h)──▶ Vec<DesktopInput>
//!                 ──InputInjector::inject_all──▶ 桌面
//!   4. 帧源耗尽 / 达到 max_frames / 连接关闭 → 停止发帧；
//!      再等最多 input_grace 处理迟到输入，然后返回 HostSummary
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
//!   - [`HostStopReason::SourceExhausted`]：`FrameSource::next_frame` 返回 `Ok(None)`；
//!   - [`HostStopReason::MaxFrames`]：已从帧源取 [`HostSessionConfig::max_frames`] 帧
//!     （无论编码器是否跳过；跳过的帧只计 `frames_skipped`）；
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
//!
//! # Controller 循环（[`ControllerSession`]）
//!
//! ```text
//! recv_frame_timeout(conn, timeout) ──StreamReceiver::recv_video_timeout──▶ DecodedFrame
//! send_input(&InputEvent)           ──LinkMessage::Input::to_frame──▶ send_bytes
//! ```
//!
//! - `recv_frame*` 只等视频：期间读到的输入/其它消息被 [`StreamReceiver`]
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
use sglink_flow::Connection;
use sglink_input::{InputInjector, map_interconnect_event};
use sglink_interconnect::channel::{InputEvent, LinkMessage};

use crate::error::StreamError;
use crate::protocol::{DecodedFrame, Incoming};
use crate::receiver::{ReceiverStats, StreamReceiver};
use crate::sender::{MediaStats, StreamSender, send_input as send_input_frame, send_link_message};
use crate::source::FrameSource;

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
}

impl Default for HostSessionConfig {
    fn default() -> Self {
        Self {
            max_frames: None,
            input_grace: Duration::from_millis(500),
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
}

/// [`HostSession::run`] 的结束原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostStopReason {
    /// 帧源耗尽（`FrameSource::next_frame` 返回 `Ok(None)`）。
    SourceExhausted,
    /// 已从帧源取满 [`HostSessionConfig::max_frames`] 帧。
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
    /// 发端累计统计（`StreamSender::stats()`）。
    pub media: MediaStats,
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
    /// # Errors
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
        })
    }

    /// 应用 [`HostSessionConfig`]（链式；需在 `run` 之前）。
    #[must_use]
    pub fn with_config(mut self, config: HostSessionConfig) -> Self {
        self.config = config;
        self
    }

    /// 运行会话循环，直到帧源耗尽、达到 `max_frames` 或连接关闭。
    ///
    /// 细节、节奏、输入处理与结束条件见本文件顶部模块文档与 README §5.3。
    ///
    /// **取消**：`run` 借用 `&mut self`；调用方用 `tokio::time::timeout` 或
    /// `tokio::select!` 包住它并在取消时 drop future。取消后会话仍持有连接与统计
    /// （`stats()` 可读），可继续 `next_message*` 或显式 `close().await`。
    ///
    /// # Errors
    ///
    /// 帧源错误、编码/帧过大错误、输入注入错误（[`StreamError::Input`]）、
    /// flow 读/发送错误（连接已关闭导致的发送失败会转为正常结束而非错误）等。
    pub async fn run(&mut self) -> Result<HostSummary, StreamError> {
        let fps = self.sender.encoder().config().fps.max(1);
        let interval = Duration::from_millis(u64::from((1000 / fps).max(1)));
        let mut next_frame_at = Instant::now();

        let stop_reason = loop {
            if let Some(max_frames) = self.config.max_frames
                && self.stats.frames_taken >= max_frames
            {
                break HostStopReason::MaxFrames;
            }
            if self.conn.is_closed() {
                break HostStopReason::ConnectionClosed;
            }

            // 第一帧立即发送；之后在「等下一帧」的间隔内持续读输入。
            if self.stats.frames_taken > 0 {
                match self.wait_until_or_closed(next_frame_at).await? {
                    WaitOutcome::Closed => {
                        break HostStopReason::ConnectionClosed;
                    }
                    WaitOutcome::Deadline => {}
                }
                // 超时与对端关闭可能竞态：再确认一次。
                if self.conn.is_closed() {
                    break HostStopReason::ConnectionClosed;
                }
            }

            let Some(frame) = self.source.next_frame()? else {
                break HostStopReason::SourceExhausted;
            };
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
            next_frame_at = Instant::now() + interval;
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
        let receiver = self.receiver.stats();
        Ok(HostSummary {
            stop_reason,
            frames_taken: self.stats.frames_taken,
            frames_sent: media.frames_sent,
            frames_skipped: media.frames_skipped,
            input_events: self.stats.input_events,
            desktop_events: self.stats.desktop_events,
            media,
            receiver,
            connection_closed,
        })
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
    fn handle_input(&mut self, event: &InputEvent) -> Result<(), StreamError> {
        self.stats.input_events += 1;
        let mapped = map_interconnect_event(event, self.screen_size.0, self.screen_size.1);
        // `inject_all` 遇错即停不回滚；错误原样上抛为 StreamError::Input。
        self.injector.inject_all(&mapped)?;
        self.stats.desktop_events += mapped.len() as u64;
        Ok(())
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
    /// # Errors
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
    /// # Errors
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError> {
        self.receiver.next_message(&mut self.conn).await
    }

    /// 同 [`HostSession::next_message`]，带整个调用的超时上限。
    ///
    /// # Errors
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
    /// # Errors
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
    /// # Errors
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
    /// # Errors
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
    /// # Errors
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
    /// # Errors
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

    /// 按到达顺序取下一帧已解码视频（含期间缓存的输入/其它消息时先交付它们）。
    ///
    /// 与 `recv_frame*` 二选一使用；适合要严格按到达顺序处理所有消息的调用方。
    ///
    /// # Errors
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError> {
        self.receiver.next_message(&mut self.conn).await
    }

    /// 同 [`ControllerSession::next_message`]，带整个调用的超时上限。
    ///
    /// # Errors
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
    /// # Errors
    ///
    /// 同 [`StreamReceiver::recv_input`]。
    pub async fn recv_input(&mut self) -> Result<Option<InputEvent>, StreamError> {
        self.receiver.recv_input(&mut self.conn).await
    }

    /// 同 [`ControllerSession::recv_input`]，带整个调用的超时上限。
    ///
    /// # Errors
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
    /// # Errors
    ///
    /// 同 [`crate::send_input`]。
    pub async fn send_input(&mut self, event: &InputEvent) -> Result<usize, StreamError> {
        send_input_frame(&mut self.conn, event).await
    }

    /// 发送任意 [`LinkMessage`]（例如 `Chat`）；返回整帧字节数。
    ///
    /// # Errors
    ///
    /// 同 [`crate::send_link_message`]。
    pub async fn send_link_message(&mut self, message: &LinkMessage) -> Result<usize, StreamError> {
        send_link_message(&mut self.conn, message).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_input::MockInjector;

    #[test]
    fn default_config_and_builders() {
        let config = HostSessionConfig::default();
        assert_eq!(config.max_frames, None);
        assert_eq!(config.input_grace, Duration::from_millis(500));

        let config = config
            .with_max_frames(8)
            .with_input_grace(Duration::from_millis(1500));
        assert_eq!(config.max_frames, Some(8));
        assert_eq!(config.input_grace, Duration::from_millis(1500));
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
            media: MediaStats {
                frames_sent: 7,
                frames_skipped: 1,
                keyframes_sent: 1,
                ..Default::default()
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
