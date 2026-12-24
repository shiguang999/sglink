// SPDX-License-Identifier: AGPL-3.0-or-later
//! 最小可用的 WebRTC peer 封装（基于 `str0m`）。
//!
//! 本模块把 sans-IO 的 [`str0m::Rtc`] 和一个真实 UDP socket 绑在一起：
//! 调用方通过 [`RtcPeer::create_offer`] / [`RtcPeer::accept_offer`] /
//! [`RtcPeer::accept_answer`] 交换 SDP（`str0m` 0.26 会把本地 ICE 候选写进 SDP），
//! 再用 [`RtcPeer::poll`] 驱动 ICE/DTLS/SCTP 状态机，收发 DataChannel 消息。
//!
//! 当前只支持**本机回环 / 显式绑定地址的 host 候选**。L2 需要的 STUN srflx 候选、
//! L4 需要的 TURN relay 候选、NIC 枚举、媒体轨（RTP）都还没接入，见
//! `docs/调研-WebRTC-spike.md`。

use std::fmt;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::{ChannelConfig, ChannelId};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcError};

/// `str0m` 的 DataChannel 可靠性配置（重新导出，方便调用方配置）。
pub use str0m::channel::Reliability;

/// 构造 [`RtcPeer`] 的配置。
///
/// 默认值面向本机回环：绑定 `127.0.0.1:0`，DataChannel 标签 `sglink`，可靠有序。
#[derive(Debug, Clone)]
pub struct PeerConfig {
    /// UDP socket 绑定地址。默认 `127.0.0.1:0`（回环 + 临时端口）。
    ///
    /// 生产环境绑定 `0.0.0.0:0` 时必须同时填写 [`PeerConfig::advertised_addrs`]，
    /// 否则对端会拿到不可路由的 `0.0.0.0` 候选。
    pub bind_addr: SocketAddr,
    /// 写进 SDP 的本地 host 候选地址。为空时使用 socket 实际绑定地址。
    ///
    /// 绑 `0.0.0.0` 时由调用方枚举网卡后填入；IPv6 同理。
    pub advertised_addrs: Vec<SocketAddr>,
    /// 本端作为 offerer 创建 DataChannel 时使用的标签；默认 `sglink`。
    pub channel_label: String,
    /// 是否保证有序（默认 `true`）。
    pub ordered: bool,
    /// 可靠性模式（默认 [`Reliability::Reliable`]）。
    ///
    /// 未来输入事件可考虑 `ordered: false` + `MaxRetransmits { retransmits: 0 }`。
    pub reliability: Reliability,
}

impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            advertised_addrs: Vec::new(),
            channel_label: "sglink".to_owned(),
            ordered: true,
            reliability: Reliability::Reliable,
        }
    }
}

impl PeerConfig {
    /// 回环配置：绑定 `127.0.0.1:0`，其余取默认值。
    pub fn loopback() -> Self {
        Self::default()
    }

    /// 绑定到指定地址（host 候选默认使用实际绑定地址）。
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            ..Self::default()
        }
    }

    /// 设置本端创建的 DataChannel 标签。
    pub fn with_channel_label(mut self, label: impl Into<String>) -> Self {
        self.channel_label = label.into();
        self
    }

    /// 设置 DataChannel 的有序性与可靠性。
    pub fn with_reliability(mut self, ordered: bool, reliability: Reliability) -> Self {
        self.ordered = ordered;
        self.reliability = reliability;
        self
    }

    /// 设置写进 SDP 的本地 host 候选地址（例如绑 `0.0.0.0` 时枚举出的网卡地址）。
    pub fn with_advertised_addrs(mut self, addrs: impl IntoIterator<Item = SocketAddr>) -> Self {
        self.advertised_addrs = addrs.into_iter().collect();
        self
    }
}

/// `RtcPeer` 对外暴露的事件（由 `str0m::Event` 映射而来）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerEvent {
    /// ICE + DTLS 已连通（`str0m::Event::Connected`）。
    Connected,
    /// ICE 状态变化（New / Checking / Connected / Completed / Disconnected）。
    IceState(IceConnectionState),
    /// DataChannel 已打开；`id` 可用于 [`RtcPeer::send_on`]。
    ChannelOpen { id: ChannelId, label: String },
    /// 收到一条 DataChannel 消息。
    Data {
        id: ChannelId,
        binary: bool,
        data: Vec<u8>,
    },
    /// DataChannel 被对端关闭。
    ChannelClose(ChannelId),
    /// DTLS 或 SCTP 关联关闭（`str0m::Event::Closed`）。
    Closed,
}

/// `RtcPeer` 的错误类型。
#[derive(Debug, thiserror::Error)]
pub enum PeerError {
    /// 本地 UDP socket 的 I/O 错误。
    #[error("udp i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// `str0m` 引擎错误（ICE/DTLS/SCTP/SDP 协商等）。
    #[error("webrtc engine error: {0}")]
    Rtc(#[from] RtcError),
    /// 对端 SDP 字符串无法解析。
    #[error("invalid SDP: {0}")]
    Sdp(String),
    /// 没有待处理的本地 offer；先调用 [`RtcPeer::create_offer`]。
    #[error("no pending local offer; call create_offer() first")]
    NoPendingOffer,
    /// 本地没有产生 offer（没有需要协商的变更）。
    #[error("nothing to negotiate: create_offer() produced no SDP")]
    NoOffer,
    /// DataChannel 尚未打开（还没收到 `ChannelOpen`）。
    #[error("no data channel is open yet")]
    ChannelNotOpen,
    /// 发送缓冲区已满；调用方应先 [`RtcPeer::poll`] 再重试。
    #[error("data channel send buffer is full; poll and retry")]
    SendBufferFull,
}

/// 一个绑定真实 UDP socket 的 WebRTC peer（DataChannel spike）。
///
/// 典型用法（offerer 侧）：
///
/// 1. [`RtcPeer::new`] → [`RtcPeer::create_offer`]，把 SDP 交给信令；
/// 2. 收到 answer 后 [`RtcPeer::accept_answer`]；
/// 3. 循环 [`RtcPeer::poll`]，直到收到 [`PeerEvent::ChannelOpen`]；
/// 4. [`RtcPeer::send_text`] / [`RtcPeer::send_binary`]，并从 poll 事件里收消息。
///
/// answerer 侧只需 `new` → `accept_offer` → 把 answer 交给信令 → `poll`。
///
/// 注意：`poll` 是阻塞的（内部用 `UdpSocket::recv_from` + read timeout），
/// 单个 `RtcPeer` 不应跨线程并发调用；两 peer 回环用两个线程即可。
pub struct RtcPeer {
    rtc: Rtc,
    socket: UdpSocket,
    local_addr: SocketAddr,
    channel_label: String,
    ordered: bool,
    reliability: Reliability,
    pending_offer: Option<SdpPendingOffer>,
    channel_id: Option<ChannelId>,
    channel_open: bool,
    connected: bool,
    pending_events: Vec<PeerEvent>,
    next_timeout: Option<Instant>,
    recv_buf: Vec<u8>,
}

impl fmt::Debug for RtcPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RtcPeer")
            .field("local_addr", &self.local_addr)
            .field("channel_label", &self.channel_label)
            .field("channel_id", &self.channel_id)
            .field("channel_open", &self.channel_open)
            .field("connected", &self.connected)
            .finish_non_exhaustive()
    }
}

impl RtcPeer {
    /// 绑定本地 UDP socket 并创建 `str0m::Rtc`，同时把 host 候选加入会话。
    ///
    /// 不发起任何网络请求（没有 STUN/TURN），所以 host 候选立即可用。
    pub fn new(config: PeerConfig) -> Result<Self, PeerError> {
        let socket = UdpSocket::bind(config.bind_addr)?;
        let local_addr = socket.local_addr()?;

        let advertised = if config.advertised_addrs.is_empty() {
            vec![local_addr]
        } else {
            config.advertised_addrs.clone()
        };

        let mut rtc = Rtc::builder().build(Instant::now());
        for addr in advertised {
            let candidate = Candidate::host(addr, "udp").map_err(RtcError::from)?;
            rtc.add_local_candidate(candidate);
        }

        let mut peer = Self {
            rtc,
            socket,
            local_addr,
            channel_label: config.channel_label,
            ordered: config.ordered,
            reliability: config.reliability,
            pending_offer: None,
            channel_id: None,
            channel_open: false,
            connected: false,
            pending_events: Vec::new(),
            next_timeout: None,
            recv_buf: vec![0_u8; 64 * 1024],
        };
        // add_local_candidate 是一次 mutation，按 str0m 的约定先 drain 到 Timeout。
        peer.drain_outputs()?;
        Ok(peer)
    }

    /// 本地 UDP socket 实际绑定的地址（host 候选默认使用它）。
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// 是否已连通（ICE + DTLS + SCTP 会话均就绪）。
    pub fn is_connected(&self) -> bool {
        self.rtc.is_connected()
    }

    /// 当前已打开/已知的 DataChannel id。
    pub fn channel_id(&self) -> Option<ChannelId> {
        self.channel_id
    }

    /// 创建 offer（内部创建一个 DataChannel 并返回 SDP 字符串）。
    ///
    /// `str0m` 0.26 会把本地 host 候选写进 SDP 的 `a=candidate` 行，因此本次 spike
    /// 只需交换这一个 SDP 字符串，不需要单独 trickle ICE。生产环境如果候选后到，
    /// 可再用 `Rtc::add_local_candidate` + 自定义信令补发（尚未封装）。
    pub fn create_offer(&mut self) -> Result<String, PeerError> {
        let mut changes = self.rtc.sdp_api();
        let channel_id = changes.add_channel_with_config(ChannelConfig {
            label: self.channel_label.clone(),
            ordered: self.ordered,
            reliability: self.reliability,
            ..Default::default()
        });
        let (offer, pending) = changes.apply().ok_or(PeerError::NoOffer)?;
        self.pending_offer = Some(pending);
        self.channel_id = Some(channel_id);
        let sdp = offer.to_sdp_string();
        self.drain_outputs()?;
        Ok(sdp)
    }

    /// 接受对端 offer，返回本地 answer 的 SDP 字符串。
    pub fn accept_offer(&mut self, sdp: &str) -> Result<String, PeerError> {
        let offer = SdpOffer::from_sdp_string(sdp).map_err(|e| PeerError::Sdp(e.to_string()))?;
        let answer = self.rtc.sdp_api().accept_offer(offer)?;
        let sdp = answer.to_sdp_string();
        self.drain_outputs()?;
        Ok(sdp)
    }

    /// 接受对端 answer（必须已有 [`RtcPeer::create_offer`] 产生的 pending offer）。
    pub fn accept_answer(&mut self, sdp: &str) -> Result<(), PeerError> {
        if self.pending_offer.is_none() {
            return Err(PeerError::NoPendingOffer);
        }
        let answer = SdpAnswer::from_sdp_string(sdp).map_err(|e| PeerError::Sdp(e.to_string()))?;
        let pending = self.pending_offer.take().ok_or(PeerError::NoPendingOffer)?;
        self.rtc.sdp_api().accept_answer(pending, answer)?;
        self.drain_outputs()?;
        Ok(())
    }

    /// 在当前打开的 DataChannel 上发送文本消息（UTF-8）。
    pub fn send_text(&mut self, text: &str) -> Result<(), PeerError> {
        self.send(false, text.as_bytes())
    }

    /// 在当前打开的 DataChannel 上发送二进制消息。
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), PeerError> {
        self.send(true, data)
    }

    /// 在当前打开的 DataChannel 上发送消息；`binary == false` 表示文本。
    pub fn send(&mut self, binary: bool, data: &[u8]) -> Result<(), PeerError> {
        let id = self.channel_id.ok_or(PeerError::ChannelNotOpen)?;
        self.send_on(id, binary, data)
    }

    /// 在指定 DataChannel 上发送消息（多通道场景用 [`PeerEvent::ChannelOpen`] 的 id）。
    pub fn send_on(&mut self, id: ChannelId, binary: bool, data: &[u8]) -> Result<(), PeerError> {
        if !self.channel_open && self.channel_id == Some(id) {
            return Err(PeerError::ChannelNotOpen);
        }
        let accepted = {
            let mut channel = self.rtc.channel(id).ok_or(PeerError::ChannelNotOpen)?;
            channel.write(binary, data)?
        };
        // write() 是 mutation：即使缓冲区满也要把已产生的输出 drain 掉。
        self.drain_outputs()?;
        if !accepted {
            return Err(PeerError::SendBufferFull);
        }
        Ok(())
    }

    /// 主动断开（关闭 DTLS/SCTP 并停止产出）。
    pub fn close(&mut self) {
        self.channel_open = false;
        self.rtc.disconnect();
        // disconnect 后 poll_output 可能仍有收尾输出；尽量 drain，忽略错误。
        let _ = self.drain_outputs();
    }

    /// 驱动事件循环最多 `timeout` 时长，返回期间产生的应用事件。
    ///
    /// 内部流程遵循 `str0m` 的 single-mutation invariant：每次 `handle_input`
    /// （收到 UDP 包或超时）之后都会把 `poll_output` 排空到 `Timeout`，再进行下一次
    /// mutation。`Output::Transmit` 直接经本地 UDP socket 发出。
    ///
    /// 返回空 `Vec` 表示在 `timeout` 内没有新事件（并不代表出错）。
    pub fn poll(&mut self, timeout: Duration) -> Result<Vec<PeerEvent>, PeerError> {
        let deadline = Instant::now() + timeout;
        self.drain_outputs()?;

        loop {
            if !self.pending_events.is_empty() {
                return Ok(std::mem::take(&mut self.pending_events));
            }

            let now = Instant::now();
            if now >= deadline {
                return Ok(Vec::new());
            }

            // 等到 str0m 的下一个定时器或调用方的 deadline，先到者为准。
            let wait_until = match self.next_timeout {
                Some(t) if t < deadline => t,
                _ => deadline,
            };
            let wait = wait_until.saturating_duration_since(now);

            if !wait.is_zero() {
                self.socket.set_read_timeout(Some(wait))?;
                match self.socket.recv_from(&mut self.recv_buf) {
                    Ok((len, source)) => {
                        let now = Instant::now();
                        let destination = self.local_addr;
                        let receive =
                            Receive::new(Protocol::Udp, source, destination, &self.recv_buf[..len])
                                .map_err(RtcError::from)?;
                        self.rtc.handle_input(Input::Receive(now, receive))?;
                        self.drain_outputs()?;
                        continue;
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        // 没收到包：落到下面喂一个 Timeout，让 str0m 推进定时器。
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }

            self.rtc.handle_input(Input::Timeout(Instant::now()))?;
            self.drain_outputs()?;
            if !self.pending_events.is_empty() {
                return Ok(std::mem::take(&mut self.pending_events));
            }
            if Instant::now() >= deadline {
                return Ok(Vec::new());
            }
        }
    }

    /// 把 `str0m` 的输出排空到 `Output::Timeout`：发 UDP 包、映射事件、记录下个定时器。
    fn drain_outputs(&mut self) -> Result<(), PeerError> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(next) => {
                    self.next_timeout = Some(next);
                    return Ok(());
                }
                Output::Transmit(transmit) => {
                    self.socket
                        .send_to(&transmit.contents, transmit.destination)?;
                }
                Output::Event(event) => self.on_event(event),
            }
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Connected => {
                self.connected = true;
                self.pending_events.push(PeerEvent::Connected);
            }
            Event::IceConnectionStateChange(state) => {
                if !state.is_connected() {
                    self.connected = false;
                }
                self.pending_events.push(PeerEvent::IceState(state));
            }
            Event::ChannelOpen(id, label) => {
                self.channel_id = Some(id);
                self.channel_open = true;
                self.pending_events
                    .push(PeerEvent::ChannelOpen { id, label });
            }
            Event::ChannelData(data) => {
                self.pending_events.push(PeerEvent::Data {
                    id: data.id,
                    binary: data.binary,
                    data: data.data,
                });
            }
            Event::ChannelClose(id) => {
                if self.channel_id == Some(id) {
                    self.channel_open = false;
                }
                self.pending_events.push(PeerEvent::ChannelClose(id));
            }
            Event::Closed => {
                self.connected = false;
                self.channel_open = false;
                self.pending_events.push(PeerEvent::Closed);
            }
            _ => {
                // 媒体/RTP/统计等事件在 spike 中未接入；后续按需映射。
            }
        }
    }
}
