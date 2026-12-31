// SPDX-License-Identifier: AGPL-3.0-or-later
//! 基于 `webrtc 0.21.5`（webrtc-rs）的 async `RtcPeer` 封装。
//!
//! 一个 [`RtcPeer`] 对应一条 WebRTC `PeerConnection` + 一个主 DataChannel（标签默认
//! `sglink`）。内部由 webrtc-rs 的后台 driver 驱动 ICE/DTLS/SCTP；本封装只负责：
//!
//! - 把 [`RtcConfig`] 映射成 `RTCConfiguration`（STUN/TURN、ICE 策略、UDP 绑定）；
//! - **非 trickle** 的 SDP 交换：`create_offer`/`accept_offer` 等 ICE gathering
//!   `Complete` 后返回带全部候选的 SDP；`accept_answer` 应用 answer；
//! - 把 webrtc-rs 的事件回调（连接状态、通道打开/消息/关闭、远端媒体轨）汇聚成
//!   一条 [`PeerEvent`] 流，用 [`RtcPeer::recv`] 读取；
//! - 提供 `send_text` / `send_bytes` / `close` 等上层（`sglink-link`）可直接用的 API。
//!
//! 线程/运行时要求：必须在 **tokio runtime** 内调用 `RtcPeer::new` 与所有 async 方法。
//! `RtcPeer` 自身是 `Send + Sync`，可在多个任务间通过 `Arc<RtcPeer>` 共享；但
//! [`RtcPeer::recv`] 是单消费者（内部 `Mutex` 串行化），只应由一个任务循环读取。

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::BytesMut;
use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
use tokio::sync::{mpsc, watch};
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::TrackRemote;
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceConnectionState, RTCIceGatheringState, RTCIceServer,
    RTCPeerConnectionState, RTCSessionDescription, Registry, register_default_interceptors,
};
use webrtc::runtime::{Runtime, default_runtime};

use crate::config::{Reliability, RtcConfig};
use crate::media::{self, SampleTrack};

/// `RtcPeer` 对外暴露的事件（由 webrtc-rs 的回调/DataChannel 事件映射而来）。
///
/// 连接状态变化会先发一条原始 [`PeerEvent::ConnectionState`]，再对
/// `Connected`/`Disconnected`/`Failed`/`Closed` 额外发一条便捷事件。上层通常只需匹配
/// 便捷事件 + [`PeerEvent::ChannelOpen`] / [`PeerEvent::Data`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerEvent {
    /// 便捷事件：ICE + DTLS 已连通（同时会有 `ConnectionState(Connected)`）。
    Connected,
    /// 便捷事件：连接暂时断开（同时会有 `ConnectionState(Disconnected)`）。
    Disconnected,
    /// 便捷事件：连接失败（同时会有 `ConnectionState(Failed)`）。
    Failed,
    /// 便捷事件：连接已关闭（本地 `close()` 或对端/底层关闭；之后 `recv()` 会返回 `None`）。
    Closed,
    /// webrtc-rs 的原始连接状态变化（New/Connecting/Connected/Disconnected/Failed/Closed）。
    ConnectionState(RTCPeerConnectionState),
    /// ICE 连接状态变化（New/Checking/Connected/Completed/Disconnected/Failed/Closed）。
    IceState(RTCIceConnectionState),
    /// ICE gathering 状态变化（New/Gathering/Complete）。
    IceGatheringState(RTCIceGatheringState),
    /// DataChannel 已打开；之后才能 `send_text` / `send_bytes`。
    ChannelOpen { label: String },
    /// 收到一条 DataChannel 消息；`binary == false` 表示文本（UTF-8 字节）。
    Data { binary: bool, data: Vec<u8> },
    /// DataChannel 已关闭。
    ChannelClose { label: String },
    /// 收到远端媒体轨（仅 `data_channel_only == false` 时）。
    TrackOpen { kind: RtpCodecKind },
}

/// `RtcPeer` 的错误类型。
#[derive(Debug, thiserror::Error)]
pub enum PeerError {
    /// webrtc-rs 引擎错误（ICE/DTLS/SCTP/SDP/DataChannel/媒体轨等）。
    #[error("webrtc error: {0}")]
    Webrtc(#[from] webrtc::error::Error),
    /// 对端 SDP 字符串无法解析。
    #[error("invalid SDP: {0}")]
    Sdp(String),
    /// 没有待处理的本地 offer；先调用 [`RtcPeer::create_offer`]。
    #[error("no pending local offer; call create_offer() first")]
    NoPendingOffer,
    /// DataChannel 尚未打开（还没收到 [`PeerEvent::ChannelOpen`]，或已关闭）。
    #[error("no data channel is open yet")]
    ChannelNotOpen,
    /// 等待 ICE gathering 完成超时（非 trickle 模式）。
    #[error("timed out waiting for ICE gathering to complete after {0:?}")]
    GatherTimeout(Duration),
    /// ICE gathering 完成但没有本地描述（不应发生）。
    #[error("ICE gathering completed without a local description")]
    NoLocalDescription,
    /// 配置为仅 DataChannel（`data_channel_only == true`），却调用了媒体轨 API。
    #[error("media is disabled: set RtcConfig::data_channel_only = false (with_media(true))")]
    MediaDisabled,
    /// 没有可用的 webrtc 异步 runtime（未启用 `runtime-tokio` feature）。
    #[error("no webrtc async runtime available (enable the runtime-tokio feature)")]
    NoRuntime,
}

/// 共享于 `RtcPeer`、事件 handler 与 DataChannel 泵任务之间的状态。
struct Shared {
    /// 事件发送端；`close()` 后置 `None`，让 `recv()` 自然结束。
    events_tx: Mutex<Option<mpsc::UnboundedSender<PeerEvent>>>,
    /// 当前主 DataChannel（offerer 在 create_offer 时放入；answerer 在 on_data_channel 放入）。
    channel: Mutex<Option<Arc<dyn DataChannel>>>,
    /// 主 DataChannel 是否已 OnOpen。
    channel_open: AtomicBool,
    /// PeerConnection 是否处于 Connected。
    connected: AtomicBool,
    /// 是否已关闭（只发一次 `Closed`）。
    closed: AtomicBool,
    /// 默认通道标签（实际标签在通道 attach 时从 DataChannel 读取）。
    channel_label: String,
    /// ICE gathering 完成信号（`watch`，避免 `Notify` 的丢失唤醒）。
    gathering_tx: watch::Sender<bool>,
    /// 远端媒体轨队列（仅媒体模式使用）。
    track_tx: mpsc::UnboundedSender<Arc<dyn TrackRemote>>,
}

impl Shared {
    fn emit(&self, event: PeerEvent) {
        if let Some(tx) = self
            .events_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
        {
            let _ = tx.send(event);
        }
    }

    /// 幂等地标记关闭：发一次 [`PeerEvent::Closed`]，然后关闭事件流。
    fn mark_closed(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.connected.store(false, Ordering::SeqCst);
        self.channel_open.store(false, Ordering::SeqCst);
        self.emit(PeerEvent::Closed);
        *self
            .events_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// webrtc-rs 的事件回调：把状态变化转发到 [`Shared`]，并为远端 DataChannel 启动泵任务。
struct Handler {
    shared: Arc<Shared>,
    runtime: Arc<dyn Runtime>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.shared.gathering_tx.send(true);
        }
        self.shared.emit(PeerEvent::IceGatheringState(state));
    }

    async fn on_ice_connection_state_change(&self, state: RTCIceConnectionState) {
        self.shared.emit(PeerEvent::IceState(state));
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        self.shared.emit(PeerEvent::ConnectionState(state));
        match state {
            RTCPeerConnectionState::Connected => {
                self.shared.connected.store(true, Ordering::SeqCst);
                self.shared.emit(PeerEvent::Connected);
            }
            RTCPeerConnectionState::Disconnected => {
                self.shared.connected.store(false, Ordering::SeqCst);
                self.shared.emit(PeerEvent::Disconnected);
            }
            RTCPeerConnectionState::Failed => {
                self.shared.connected.store(false, Ordering::SeqCst);
                self.shared.emit(PeerEvent::Failed);
            }
            RTCPeerConnectionState::Closed => self.shared.mark_closed(),
            _ => {}
        }
    }

    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        attach_channel(&self.shared, &self.runtime, dc);
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let kind = track.kind().await;
        let _ = self.shared.track_tx.send(track);
        self.shared.emit(PeerEvent::TrackOpen { kind });
    }
}

/// 保存 DataChannel 并启动事件泵：`OnOpen`/`OnMessage`/`OnClose` → [`PeerEvent`]。
fn attach_channel(shared: &Arc<Shared>, runtime: &Arc<dyn Runtime>, dc: Arc<dyn DataChannel>) {
    {
        let mut slot = shared
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(Arc::clone(&dc));
    }
    shared.channel_open.store(false, Ordering::SeqCst);

    let shared = Arc::clone(shared);
    runtime.spawn(Box::pin(async move {
        let label = dc
            .label()
            .await
            .unwrap_or_else(|_| shared.channel_label.clone());
        while let Some(event) = dc.poll().await {
            match event {
                DataChannelEvent::OnOpen => {
                    shared.channel_open.store(true, Ordering::SeqCst);
                    shared.emit(PeerEvent::ChannelOpen {
                        label: label.clone(),
                    });
                }
                DataChannelEvent::OnMessage(message) => {
                    shared.emit(PeerEvent::Data {
                        binary: !message.is_string,
                        data: message.data.to_vec(),
                    });
                }
                DataChannelEvent::OnClose => {
                    shared.channel_open.store(false, Ordering::SeqCst);
                    shared.emit(PeerEvent::ChannelClose { label });
                    break;
                }
                _ => {}
            }
        }
    }));
}

/// 一个 WebRTC peer：一条 `PeerConnection` + 一个主 DataChannel（+ 可选媒体轨）。
///
/// # 典型用法
///
/// ```no_run
/// use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};
///
/// # async fn run() -> Result<(), sglink_rtc::PeerError> {
/// // offerer
/// let a = RtcPeer::new(RtcConfig::loopback()).await?;
/// let offer = a.create_offer().await?; // 等 ICE gathering 完成，返回完整 SDP
///
/// // answerer（另一台设备 / 另一任务）
/// let b = RtcPeer::new(RtcConfig::loopback()).await?;
/// let answer = b.accept_offer(&offer).await?;
/// a.accept_answer(&answer).await?;
///
/// // 等待通道打开
/// loop {
///     match a.recv().await {
///         Some(PeerEvent::ChannelOpen { .. }) => break,
///         Some(_) => continue,
///         None => return Ok(()),
///     }
/// }
/// a.send_text("hello").await?;
/// # Ok(())
/// # }
/// ```
///
/// 当前只封装**一次** offer/answer 协商（非 trickle）。trickle ICE、ICE restart、
/// 重协商、多通道路由留待后续；单 peer 的 DataChannel 是主通道。
pub struct RtcPeer {
    config: RtcConfig,
    pc: Arc<dyn PeerConnection>,
    runtime: Arc<dyn Runtime>,
    shared: Arc<Shared>,
    events_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<PeerEvent>>,
    gathering_rx: watch::Receiver<bool>,
    track_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<Arc<dyn TrackRemote>>>,
    has_local_offer: AtomicBool,
}

impl fmt::Debug for RtcPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RtcPeer")
            .field("channel_label", &self.config.channel_label)
            .field("ice_transport_policy", &self.config.ice_transport_policy)
            .field("data_channel_only", &self.config.data_channel_only)
            .field("connected", &self.is_connected())
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl RtcPeer {
    /// 按配置创建 `PeerConnection` 并安装事件 handler。
    ///
    /// 必须在 tokio runtime 内调用。`data_channel_only == false` 时会注册 webrtc-rs
    /// 默认编解码器（Opus/H.264/VP8/VP9/AV1…）与默认 interceptor。
    pub async fn new(config: RtcConfig) -> Result<Self, PeerError> {
        let runtime = default_runtime().ok_or(PeerError::NoRuntime)?;

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (track_tx, track_rx) = mpsc::unbounded_channel();
        let (gathering_tx, gathering_rx) = watch::channel(false);

        let shared = Arc::new(Shared {
            events_tx: Mutex::new(Some(events_tx)),
            channel: Mutex::new(None),
            channel_open: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            channel_label: config.channel_label.clone(),
            gathering_tx,
            track_tx,
        });

        let handler: Arc<dyn PeerConnectionEventHandler> = Arc::new(Handler {
            shared: Arc::clone(&shared),
            runtime: Arc::clone(&runtime),
        });

        let mut media_engine = MediaEngine::default();
        let mut registry = Registry::new();
        if config.media_enabled() {
            media_engine.register_default_codecs()?;
            registry = register_default_interceptors(registry, &mut media_engine)?;
        }

        let ice_servers: Vec<RTCIceServer> = config
            .ice_servers
            .iter()
            .map(|server| RTCIceServer {
                urls: server.urls.clone(),
                username: server.username.clone(),
                credential: server.credential.clone(),
            })
            .collect();
        let rtc_configuration = RTCConfigurationBuilder::new()
            .with_ice_servers(ice_servers)
            .with_ice_transport_policy(config.ice_transport_policy)
            .build();

        let mut builder = PeerConnectionBuilder::new()
            .with_configuration(rtc_configuration)
            .with_media_engine(media_engine)
            .with_interceptor_registry(registry)
            .with_handler(handler)
            .with_runtime(Arc::clone(&runtime))
            .with_udp_addrs(config.udp_addrs.clone());
        if let Some(limit) = config.send_buffer_limit {
            builder = builder.with_data_channel_send_buffer_limit(limit);
        }
        let pc: Arc<dyn PeerConnection> = Arc::new(builder.build().await?);

        Ok(Self {
            config,
            pc,
            runtime,
            shared,
            events_rx: tokio::sync::Mutex::new(events_rx),
            gathering_rx,
            track_rx: tokio::sync::Mutex::new(track_rx),
            has_local_offer: AtomicBool::new(false),
        })
    }

    /// 当前配置的只读引用。
    pub fn config(&self) -> &RtcConfig {
        &self.config
    }

    /// 本端作为 offerer 创建 DataChannel 时的标签（answerer 以收到的通道标签为准）。
    pub fn channel_label(&self) -> &str {
        &self.config.channel_label
    }

    /// 是否已连通（ICE + DTLS；以最近一次 `ConnectionState` 为准）。
    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::SeqCst)
    }

    /// 是否已关闭（本地 `close()` 或底层报告 Closed）。
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    /// 当前主 DataChannel 是否已打开（收到 `ChannelOpen` 且未关闭）。
    pub fn is_channel_open(&self) -> bool {
        self.shared.channel_open.load(Ordering::SeqCst)
    }

    /// 创建 offer：内部创建主 DataChannel → `create_offer` → `set_local_description`
    /// → 等 ICE gathering 完成 → 返回带全部候选的 SDP 字符串。
    ///
    /// 非 trickle：返回的 SDP 已包含 host/srflx/relay 候选（取决于 ICE 配置）。
    /// 上层把该字符串交给信令即可。
    pub async fn create_offer(&self) -> Result<String, PeerError> {
        let (max_retransmits, max_packet_life_time) = match self.config.reliability {
            Reliability::Reliable => (None, None),
            Reliability::MaxRetransmits(n) => (Some(n), None),
            Reliability::MaxPacketLifetime(ms) => (None, Some(ms)),
        };
        let init = RTCDataChannelInit {
            ordered: self.config.ordered,
            max_retransmits,
            max_packet_life_time,
            ..Default::default()
        };
        let dc = self
            .pc
            .create_data_channel(&self.config.channel_label, Some(init))
            .await?;
        attach_channel(&self.shared, &self.runtime, dc);

        let offer = self.pc.create_offer(None).await?;
        self.pc.set_local_description(offer).await?;
        self.wait_for_gathering().await?;
        let description = self
            .pc
            .local_description()
            .await
            .ok_or(PeerError::NoLocalDescription)?;
        self.has_local_offer.store(true, Ordering::SeqCst);
        Ok(description.sdp)
    }

    /// 接受对端 offer，返回本地 answer 的 SDP 字符串（同样等 ICE gathering 完成）。
    ///
    /// answerer 的 DataChannel 由 webrtc-rs 在 `on_data_channel` 回调中给出，本方法
    /// 不需要预先创建。
    pub async fn accept_offer(&self, sdp: &str) -> Result<String, PeerError> {
        let offer = RTCSessionDescription::offer(sdp.to_owned())
            .map_err(|e| PeerError::Sdp(e.to_string()))?;
        self.pc.set_remote_description(offer).await?;
        let answer = self.pc.create_answer(None).await?;
        self.pc.set_local_description(answer).await?;
        self.wait_for_gathering().await?;
        let description = self
            .pc
            .local_description()
            .await
            .ok_or(PeerError::NoLocalDescription)?;
        Ok(description.sdp)
    }

    /// 接受对端 answer（必须先 [`RtcPeer::create_offer`]）。
    pub async fn accept_answer(&self, sdp: &str) -> Result<(), PeerError> {
        if !self.has_local_offer.load(Ordering::SeqCst) {
            return Err(PeerError::NoPendingOffer);
        }
        let answer = RTCSessionDescription::answer(sdp.to_owned())
            .map_err(|e| PeerError::Sdp(e.to_string()))?;
        self.pc.set_remote_description(answer).await?;
        Ok(())
    }

    /// 当前本地 SDP（协商后可用于调试/日志）。
    pub async fn local_description(&self) -> Option<String> {
        self.pc
            .local_description()
            .await
            .map(|description| description.sdp)
    }

    /// 当前远端 SDP。
    pub async fn remote_description(&self) -> Option<String> {
        self.pc
            .remote_description()
            .await
            .map(|description| description.sdp)
    }

    /// 在当前打开的主 DataChannel 上发送文本消息（UTF-8）。
    ///
    /// 通道未打开时返回 [`PeerError::ChannelNotOpen`]；底层发送错误返回
    /// [`PeerError::Webrtc`]。配置了 `send_buffer_limit` 时缓冲区满会等待。
    pub async fn send_text(&self, text: &str) -> Result<(), PeerError> {
        let dc = self.open_channel()?;
        dc.send_text(text).await?;
        Ok(())
    }

    /// 在当前打开的主 DataChannel 上发送二进制消息。
    pub async fn send_bytes(&self, data: &[u8]) -> Result<(), PeerError> {
        let dc = self.open_channel()?;
        dc.send(BytesMut::from(data)).await?;
        Ok(())
    }

    /// [`RtcPeer::send_bytes`] 的旧命名别名（兼容 str0m 时期 API）。
    pub async fn send_binary(&self, data: &[u8]) -> Result<(), PeerError> {
        self.send_bytes(data).await
    }

    /// 读取下一条 [`PeerEvent`]。
    ///
    /// `close()` 或底层关闭后会先投递完已排队事件，然后返回 `None`。单消费者：多个
    /// 任务并发调用会被内部 `Mutex` 串行化，每条事件只交付给其中一个调用者。
    pub async fn recv(&self) -> Option<PeerEvent> {
        self.events_rx.lock().await.recv().await
    }

    /// 读取下一个远端媒体轨（仅 `data_channel_only == false`）。
    pub async fn recv_track(&self) -> Option<Arc<dyn TrackRemote>> {
        self.track_rx.lock().await.recv().await
    }

    /// 主动关闭：关闭 DataChannel + `PeerConnection`，发送 `Closed` 并结束事件流。
    ///
    /// 幂等。即使底层 `close()` 报错，也视为已停止并返回该错误。
    pub async fn close(&self) -> Result<(), PeerError> {
        if self.shared.channel_open.load(Ordering::SeqCst) {
            let channel = self
                .shared
                .channel
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if let Some(dc) = channel {
                let _ = dc.close().await;
            }
        }
        let result = self.pc.close().await;
        self.shared.mark_closed();
        result.map_err(PeerError::from)
    }

    /// 添加一条 Opus 静态样本音轨（需要 `data_channel_only == false`）。
    pub async fn add_opus_track(&self, label: &str) -> Result<SampleTrack, PeerError> {
        self.add_sample_track(RtpCodecKind::Audio, label).await
    }

    /// 添加一条 H.264 静态样本视频轨（需要 `data_channel_only == false`）。
    pub async fn add_h264_track(&self, label: &str) -> Result<SampleTrack, PeerError> {
        self.add_sample_track(RtpCodecKind::Video, label).await
    }

    async fn add_sample_track(
        &self,
        kind: RtpCodecKind,
        label: &str,
    ) -> Result<SampleTrack, PeerError> {
        if self.config.data_channel_only {
            return Err(PeerError::MediaDisabled);
        }
        let (payload_type, ssrc) = match kind {
            RtpCodecKind::Audio => (media::OPUS_PAYLOAD_TYPE, media::next_ssrc()),
            RtpCodecKind::Video => (media::H264_PAYLOAD_TYPE, media::next_ssrc()),
            _ => return Err(PeerError::MediaDisabled),
        };
        let encoding = media::encoding_for(kind, ssrc).ok_or(PeerError::MediaDisabled)?;
        let stream_track = media::stream_track(kind, label, ssrc, encoding);
        let track = Arc::new(TrackLocalStaticSample::new(Instant::now(), stream_track)?);
        let sender = self
            .pc
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal>)
            .await?;
        Ok(SampleTrack::new(track, sender, ssrc, payload_type, kind))
    }

    fn open_channel(&self) -> Result<Arc<dyn DataChannel>, PeerError> {
        if !self.shared.channel_open.load(Ordering::SeqCst) {
            return Err(PeerError::ChannelNotOpen);
        }
        self.shared
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(PeerError::ChannelNotOpen)
    }

    async fn wait_for_gathering(&self) -> Result<(), PeerError> {
        if *self.gathering_rx.borrow() {
            return Ok(());
        }
        let mut rx = self.gathering_rx.clone();
        let wait = async {
            // `wait_for` 先检查当前值再等待，天然处理「信号先于等待到达」的竞态。
            let _ = rx.wait_for(|done| *done).await;
        };
        match tokio::time::timeout(self.config.gather_timeout, wait).await {
            Ok(()) => Ok(()),
            Err(_) => {
                // 超时降级：不直接失败，带着「已收集到的候选」继续（host 候选一般早已有，srflx 有更好）。
                log::warn!(
                    "ICE gathering 超时（{:?}），使用已收集到的候选继续",
                    self.config.gather_timeout
                );
                Ok(())
            }
        }
    }
}

/// 兼容命名：`RtcTransport` 是 [`RtcPeer`] 的别名（一个 transport 即一条 PeerConnection）。
pub type RtcTransport = RtcPeer;
