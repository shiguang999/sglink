// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`FlowClient`]：把 `/ws` 信令、四级回落引擎、WebRTC（L2/L4）与 TCP 中继（L3）
//! 串成一次 `connect_peer` 调用。
//!
//! # 信号协议（`signal.data` JSON）
//!
//! | 阶段 | 消息 | 方向 |
//! |---|---|---|
//! | L1 LAN 候选请求 | `{"type":"lan_candidate_request"}` | 控制端 → 对端 |
//! | L1 LAN 候选回复 | `{"type":"lan_candidate","device_id":"<对端>","ips":["192.168.1.20"],"port":9587}` | 对端 → 控制端 |
//! | L2 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>"}` | offerer → answerer |
//! | L2 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>"}` | answerer → offerer |
//! | L4 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>","level":"turn"}` | offerer → answerer |
//! | L4 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>","level":"turn"}` | answerer → offerer |
//! | L3 relay token | `{"type":"relay_token", ...}`（`RelayTokenOffer`，offerer 取 token 或本地生成后发出） | offerer → answerer |
//!
//! - **offerer 由 `device_id` 字典序决定**（较小者 offer，与 `pair_via_signal` 一致），
//!   两端同时调用 `connect_peer` 不会撞车；`connect_peer_as_offerer` 例外（强制 offerer，
//!   用于控制端主动连被动等待的 `accept_incoming`）。
//! - **L1（`LanDirect`）**：`FlowConfig::lan_target` 已设时直接 `lan_connect(target, …)`；
//!   否则每次 `connect_peer*` 的 L1 探针用信令向对端发 `lan_candidate_request`，对端
//!   （`accept_incoming` 或另一端的 `connect_peer` L1 等待）回 `lan_candidate`（本机 LAN
//!   IPv4 列表 + 监听端口）；控制端对候选 `ip:port` 并行 `lan_connect`（6 位连接码握手，
//!   被控端由独立 `LanListener` 接受），先成功者胜。整级受 `timeout_for(Level::LanDirect)`
//!   （默认 2s）约束，失败/超时回落 L2。**flow 不监听 9587**；`accept_incoming` 只应答
//!   候选请求，不把 L1 当作可应答的入站连接（L1 数据连接必须由 `LanListener` 接受）。
//!   旧版对端收到这两种新信令会当作无关信令缓存（`accept_incoming` 不误接），控制端 L1
//!   等到 2s 超时后照常回落 L2（向后兼容，只是拿不到 L1 加速）。
//! - L2 的消息**不带 `level` 字段**（与约定完全一致）；L4 复用同一对 `type`，但带
//!   `"level":"turn"`，避免 L2 失败后 L4 的 offer/answer 被仍在等 L2 信令的一端误收。
//! - L2/L4 等待 SDP 期间收到的其它信令（例如 L3 的 `relay_token`）不会被丢弃：
//!   进入 flow 级 backlog；进入 L3 时若已有对端的 `relay_token`，直接以 **host** 用它
//!   建连；否则按角色：offerer 取 token 发信令后作 **viewer**，answerer 等 `relay_token`
//!   作 **host**。传输由 [`FlowConfig::relay_proto`] 决定（默认 `auto`：先 mxpyrd 原生帧，
//!   失败回退旧 WS `/relay`）。
//! - SDP 信令不带 session id：一次成功的 `connect_peer` 之后重连是干净的；若上一次
//!   尝试失败并残留 `rtc_offer` / `rtc_answer`，下一次尝试可能先读到残留信令
//!   （answerer 会接受残留 offer 并等待超时，随后回落 L3/L4；L4 有 `level` 隔离）。
//!   需要严格隔离时请为每次尝试新建 `FlowClient`。
//!
//! # 被动接收入站连接（`accept_incoming`）
//!
//! [`FlowClient::accept_incoming`] 是 `connect_peer` 的接收侧：等待任意 peer 发来的
//! **连接请求**（L2 `rtc_offer`、L4 `rtc_offer` + `level:"turn"`、L3 `relay_token`），
//! 自动以 **answerer** 角色完成建连并返回 [`IncomingConnection`]（`peer_id` +
//! [`Connection`]）；`timeout` 内没有任何合适请求 → `Ok(None)`。
//!
//! - 入站请求的层级必须在 [`FlowConfig::connect`] 的尝试计划（`plan()`）内，否则视为
//!   「level 不匹配」被忽略并缓存；普通聊天、`rtc_answer`、未知 `level`、缺 `sdp` 的
//!   offer 等无关信令同样被忽略并缓存（不误接，也不丢，之后可用 `recv_signal()` 取回）。
//! - 收到 `lan_candidate_request` 时**不**作为入站连接返回，而是在后台回一条
//!   `lan_candidate`（[`LanCandidate`]：本机 LAN IPv4 + `FlowConfig::lan_listen_port`）；
//!   该控制信令被消费、不进 backlog。应答不阻塞读取循环（`tokio::spawn`），也不受
//!   `plan` 是否包含 L1 影响（局域网监听是独立循环，是否接收 L1 由 `LanListener` 决定）。
//! - 收到 offer 后强制作为 answerer（**不**按 `device_id` 字典序重新选举）：L2/L4 复用
//!   `connect_peer` 的 SDP 交换与 DataChannel 等待逻辑；L4 answerer 同样先
//!   `POST /api/turn-credentials` 取 TURN 凭据。L3 用 `relay_token` 作为 mxpyrd host
//!   （或 auto 回退旧 `/relay`）。
//! - 应答当前候选的同时**继续接收后续入站请求**，并发的尝试「先成功者胜」，其余取消：
//!   发起方 L2 超时后发来的 `relay_token` 不会被仍在进行的慢 L2 应答堵住（反之亦然）。
//!   单次应答失败（例如 L2 超时）后 `accept_incoming` 会在剩余 `timeout` 内继续等待，
//!   以承接发起方的 L2→L3→L4 回落；直到成功、超时（返回最后一次失败原因）或信令
//!   连接关闭（返回 [`LinkError::SignalClosed`]）。
//! - 入站请求的应答超时使用 `ConnectConfig::timeout_for(level)`（与 `connect_peer`
//!   的每级超时一致）；`timeout` 参数只限定**空闲时**「等待入站请求」的时间
//!   （有尝试在途时继续接收后续候选，不受该截止时间限制）。
//! - **角色**：`connect_peer` 按 `device_id` 字典序选举 offerer（较小者），用于对等
//!   双端并发；控制端主动连被控端（被控端 `accept_incoming`）时，控制端改用
//!   [`FlowClient::connect_peer_as_offerer`] 强制作为 offerer（L2/L3/L4 都支持），
//!   这样与被控端 `device_id` 大小无关，不会出现双方都等对方发 offer 的死等。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sglink_connect::{ConnectReport, Level, ProbeError, connect_with};
use sglink_link::{LinkError, RelayClient, RelayTokenOffer, Signal, SignalAck, SignalClient};
use sglink_rtc::{PeerEvent, RtcPeer};
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::auth::{AuthRole, authenticate_connection};
use crate::config::{Endpoint, FlowConfig, RelayProto, ResolvedFlowConfig};
use crate::connection::{Connection, RtcConnection};
use crate::error::FlowError;
use crate::http::{TurnCredentials, fetch_turn_credentials};
use crate::lan::{LAN_CANDIDATE_REQUEST_TYPE, LanCandidate, is_lan_candidate_request};
use crate::mxpyrd as mx;

/// L2/L4 SDP offer 的 `signal.data.type`。
pub const RTC_OFFER_TYPE: &str = "rtc_offer";
/// L2/L4 SDP answer 的 `signal.data.type`。
pub const RTC_ANSWER_TYPE: &str = "rtc_answer";
/// L4（TURN）SDP 信令的 `signal.data.level` 取值；L2 不带 `level` 字段。
pub const RTC_TURN_LEVEL: &str = "turn";

/// L1 `lan_connect` 握手 `Hello` 里声明的设备名（仅展示用；认证绑定 device_id）。
const LAN_CLIENT_NAME: &str = "SgLink";

/// `accept_incoming` 每轮读取信令时持锁等待的上限。
///
/// 为了在「尝试当前候选」的同时继续接收下一条候选，读信令不能长期占住
/// `Shared::signal` 的互斥锁：在途的 RTC 尝试还要拿这把锁回发 `rtc_answer`。
/// 按这个时间片释放锁重试；信令读取是取消安全的（mpsc 接收不会丢消息）。
const SIGNAL_READ_SLICE: Duration = Duration::from_millis(20);

/// 一次带时间上限的信令读取结果（尚未按入站候选过滤）。
enum SignalPoll {
    /// 收到一条信令（任意类型，由调用方分类 / 缓存）。
    Signal(Signal),
    /// 时间片内没有信令（连接未关闭）。
    Idle,
    /// 信令连接已关闭。
    Closed,
}

/// `connect_peer` 期间共享给回落探针的状态。
#[derive(Debug)]
struct Shared {
    device_id: String,
    signal: Mutex<SignalClient>,
    /// 等待某类 RTC 信令时暂存的其它信令（按到达顺序）。
    backlog: Mutex<VecDeque<Signal>>,
    /// 某一级成功建立后放入连接句柄，由 `connect_peer` 取走。
    slot: Mutex<Option<Connection>>,
    /// 最近一次 L4 取到的 TURN 凭据（可观测性 / 测试）。
    last_turn_credentials: Mutex<Option<TurnCredentials>>,
    /// 最近一次 L3 `auto` 从 mxpyrd 回退 legacy 时，mxpyrd 的失败原因（可观测性 / 测试）。
    relay_fallback: Mutex<Option<String>>,
}

impl Shared {
    /// 取下一条信令：先 flow backlog，再从 `SignalClient` 读。
    async fn next_signal(&self) -> Result<Option<Signal>, LinkError> {
        if let Some(signal) = self.backlog.lock().await.pop_front() {
            return Ok(Some(signal));
        }
        self.signal.lock().await.recv_signal().await
    }

    /// 等待一条满足 `matches` 的信令；不匹配的信令进入 backlog，后续可再取出。
    async fn wait_for_signal<F>(&self, mut matches: F) -> Result<Option<Signal>, LinkError>
    where
        F: FnMut(&Signal) -> bool,
    {
        // 先扫描已有 backlog（保持不匹配信令的原有顺序）。
        {
            let mut backlog = self.backlog.lock().await;
            let mut kept = VecDeque::with_capacity(backlog.len());
            let mut found = None;
            while let Some(signal) = backlog.pop_front() {
                if found.is_none() && matches(&signal) {
                    found = Some(signal);
                } else {
                    kept.push_back(signal);
                }
            }
            *backlog = kept;
            if let Some(signal) = found {
                return Ok(Some(signal));
            }
        }
        // 再从信令连接读，直到匹配或关闭。
        loop {
            let Some(signal) = self.signal.lock().await.recv_signal().await? else {
                return Ok(None);
            };
            if matches(&signal) {
                return Ok(Some(signal));
            }
            self.backlog.lock().await.push_back(signal);
        }
    }

    /// 从 backlog 里取出来自 `peer_id` 的第一条 `relay_token` offer 的 token。
    async fn take_relay_token_offer(&self, peer_id: &str) -> Result<Option<String>, LinkError> {
        let mut backlog = self.backlog.lock().await;
        let mut kept = VecDeque::with_capacity(backlog.len());
        let mut token = None;
        while let Some(signal) = backlog.pop_front() {
            if token.is_none()
                && signal.from == peer_id
                && let Some(offer) = RelayTokenOffer::parse(&signal.data)
            {
                token = Some(offer.token().to_string());
                continue;
            }
            kept.push_back(signal);
        }
        *backlog = kept;
        Ok(token)
    }

    /// 从 backlog 里按到达顺序取出所有「入站连接请求」候选（层级在 `plan` 内）；
    /// 其它信令保持原有顺序留在 backlog（之后仍可由 `recv_signal()` 取回）。
    async fn take_incoming_candidates(&self, plan: &[Level]) -> VecDeque<Signal> {
        let mut backlog = self.backlog.lock().await;
        let mut kept = VecDeque::with_capacity(backlog.len());
        let mut found = VecDeque::new();
        while let Some(signal) = backlog.pop_front() {
            if is_incoming_candidate(&signal, plan) {
                found.push_back(signal);
            } else {
                kept.push_back(signal);
            }
        }
        *backlog = kept;
        found
    }

    /// 在 `wait` 时间内尝试读一条信令（不分类）；超时 → `Idle`，连接关闭 → `Closed`。
    ///
    /// 只在读的这 `wait` 时间内持有 `Shared::signal` 锁。调用方可以按短时间片反复调用，
    /// 让在途的连接尝试仍有机会拿到锁回发 `rtc_answer` 等信令。
    async fn recv_signal_slice(&self, wait: Duration) -> Result<SignalPoll, LinkError> {
        let received =
            tokio::time::timeout(wait, async { self.signal.lock().await.recv_signal().await })
                .await;
        match received {
            Err(_) => Ok(SignalPoll::Idle),
            Ok(Ok(Some(signal))) => Ok(SignalPoll::Signal(signal)),
            Ok(Ok(None)) => Ok(SignalPoll::Closed),
            Ok(Err(error)) => Err(error),
        }
    }

    /// 等待下一条层级在 `plan` 内的入站连接请求；无关信令按到达顺序缓存到 backlog。
    ///
    /// 每次只持锁 [`SIGNAL_READ_SLICE`]，所以即使本方法与在途的连接尝试一起被
    /// `tokio::select!` 等待，尝试里发 `rtc_answer` 也不会被堵住。`deadline` 到期 →
    /// `Ok(None)`（到期时仍会先轮询一次已排队的信令）；信令连接关闭 →
    /// `Err(LinkError::SignalClosed)`。
    async fn wait_incoming_signal(
        self: &Arc<Self>,
        deadline: Instant,
        plan: &[Level],
        config: &ResolvedFlowConfig,
    ) -> Result<Option<Signal>, LinkError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(SIGNAL_READ_SLICE);
            match self.recv_signal_slice(wait).await? {
                SignalPoll::Signal(signal) => {
                    if self.reply_lan_candidate_if_requested(&signal, config) {
                        continue;
                    }
                    if is_incoming_candidate(&signal, plan) {
                        return Ok(Some(signal));
                    }
                    self.backlog.lock().await.push_back(signal);
                }
                SignalPoll::Idle => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                SignalPoll::Closed => return Err(LinkError::SignalClosed),
            }
        }
    }

    /// 无限期等待下一条层级在 `plan` 内的入站连接请求（无关信令缓存到 backlog）。
    ///
    /// 只在**有并发尝试在途**时使用：调用方整体时长已由各尝试的 per-level 超时界定，
    /// 此时继续接收后续候选（例如发起方 L2 超时后发来的 L3 `relay_token`）不应再受
    /// `accept_incoming(timeout)` 截止时间限制——否则 `timeout` 只是轮询间隔时（桌面
    /// 被控端用 500ms），10s 后才到达的 `relay_token` 仍会被慢的 L2 尝试堵住。
    async fn next_incoming_signal(
        self: &Arc<Self>,
        plan: &[Level],
        config: &ResolvedFlowConfig,
    ) -> Result<Signal, LinkError> {
        loop {
            match self.recv_signal_slice(SIGNAL_READ_SLICE).await? {
                SignalPoll::Signal(signal) => {
                    if self.reply_lan_candidate_if_requested(&signal, config) {
                        continue;
                    }
                    if is_incoming_candidate(&signal, plan) {
                        return Ok(signal);
                    }
                    self.backlog.lock().await.push_back(signal);
                }
                SignalPoll::Idle => {}
                SignalPoll::Closed => return Err(LinkError::SignalClosed),
            }
        }
    }

    /// 若 `signal` 是 `lan_candidate_request`，后台回复本机 `lan_candidate`
    /// （LAN IPv4 列表 + 监听端口）；返回 `true` 表示已消费该信令（不缓存）。
    ///
    /// 回复放在 `tokio::spawn` 里：发送要拿 `Shared::signal` 锁做一次请求/应答，
    /// 不能堵住当前读取循环（`accept_incoming` 还要继续接候选，`connect_peer`
    /// 还要继续等 SDP / relay token）。发送失败（对端离线 / 信令关闭）静默丢弃，
    /// 由控制端 L1 超时兜底回落 L2。
    fn reply_lan_candidate_if_requested(
        self: &Arc<Self>,
        signal: &Signal,
        config: &ResolvedFlowConfig,
    ) -> bool {
        if !is_lan_candidate_request(&signal.data) {
            return false;
        }
        let shared = Arc::clone(self);
        let config = config.clone();
        let requester = signal.from.clone();
        tokio::spawn(async move {
            let candidate = LanCandidate::new(
                Some(shared.device_id.clone()),
                config.lan_candidate_ips(),
                config.flow.lan_listen_port,
            );
            let _ = shared
                .signal
                .lock()
                .await
                .send_signal(&requester, candidate.to_json())
                .await;
        });
        true
    }

    /// 等待 `peer_id` 的 `lan_candidate`（L1 候选交换）。
    ///
    /// - 只认 `signal.from == peer_id` 的 `lan_candidate`（载荷见 [`LanCandidate`]）；
    ///   `device_id` 字段若存在且与 `from` 不一致则忽略该条。
    /// - 等待期间收到对端的 `lan_candidate_request` 会立即后台回复（双端同时
    ///   `connect_peer` 时两边都会请求候选），不会互相等死。
    /// - 其它信令进入 flow backlog；每次只持 `Shared::signal` 锁
    ///   [`SIGNAL_READ_SLICE`]；`deadline` 到期返回 [`FlowError::Timeout`]。
    async fn wait_lan_candidate(
        self: &Arc<Self>,
        config: &ResolvedFlowConfig,
        peer_id: &str,
        deadline: Instant,
    ) -> Result<LanCandidate, FlowError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(FlowError::Timeout {
                    operation: "LAN candidate exchange",
                    elapsed: config.flow.connect.timeout_for(Level::LanDirect),
                });
            }
            match self
                .recv_signal_slice(remaining.min(SIGNAL_READ_SLICE))
                .await?
            {
                SignalPoll::Signal(signal) => {
                    if signal.from == peer_id
                        && let Some(candidate) = LanCandidate::parse(&signal.data)
                        && candidate
                            .device_id
                            .as_deref()
                            .is_none_or(|device_id| device_id == peer_id)
                    {
                        return Ok(candidate);
                    }
                    if self.reply_lan_candidate_if_requested(&signal, config) {
                        continue;
                    }
                    self.backlog.lock().await.push_back(signal);
                }
                SignalPoll::Idle => {}
                SignalPoll::Closed => return Err(FlowError::Link(LinkError::SignalClosed)),
            }
        }
    }
}

/// 一条被动接受的入站连接：发起方 `peer_id` 与已建立的 [`Connection`]。
///
/// 由 [`FlowClient::accept_incoming`] 返回；`connection.level()` 即对端请求的层级
/// （L2 `P2p` / L3 `TcpRelay` / L4 `Turn`）。
#[derive(Debug)]
pub struct IncomingConnection {
    /// 发起本次连接的远端 `device_id`（`rtc_offer` / `relay_token` 信令的 `from`）。
    pub peer_id: String,
    /// 已建立的连接（与 `connect_peer` 返回的 [`Connection`] 语义一致）。
    pub connection: Connection,
}

/// 入站连接请求的种类（从 `signal.data` 解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum IncomingKind {
    /// L2（无 `level`）或 L4（`level:"turn"`）的 SDP offer。
    Rtc(Level),
    /// L3：对端发来的 `relay_token`（[`RelayTokenOffer`]）。
    Relay(String),
}

/// `accept_incoming` 里单个候选的并发尝试结果。
struct IncomingAttemptOutcome {
    /// 候选到达序号（越大越晚）；全部失败时用它决定「最后一次失败原因」。
    index: u64,
    /// 发起该候选的远端 `device_id`。
    peer_id: String,
    result: Result<Connection, FlowError>,
    /// 该次尝试里 L3 是否发生 mxpyrd → legacy 回退（成功时写入 `last_relay_fallback`）。
    relay_fallback: Option<String>,
}

/// `connect_peer*` 的 offerer / answerer 角色选择方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoleMode {
    /// 按 `device_id` 字典序自动选举（较小者 offerer，与 `pair_via_signal` 一致）。
    Auto,
    /// 强制作为 offerer（`connect_peer_as_offerer`；不按字典序选举）。
    Offerer,
}

/// 已注册的 flow 客户端：一次 `Endpoint::connect()` 的结果。
///
/// 持有 `/ws` 信令连接（`SignalClient`，已 `register`）、`RelayClient` 与回落配置。
/// 调用 [`FlowClient::connect_peer`] 与对端建立 L2/L3/L4 连接；用
/// [`FlowClient::last_report`] 查看最近一次四级的尝试记录。
///
/// `FlowClient` 的 `connect_peer` / `send_signal` / `recv_signal` 都需要 `&self` 或
/// `&mut self` 串行使用（内部用 `tokio::sync::Mutex` 保护信令连接）。
#[derive(Debug)]
pub struct FlowClient {
    shared: Arc<Shared>,
    relay: RelayClient,
    config: ResolvedFlowConfig,
    last_report: Option<ConnectReport>,
    /// `Some` = 最近一次 L3 自动回退时为 mxpyrd 记录的失败原因（见
    /// [`FlowClient::last_relay_fallback`]）。
    last_relay_fallback: Option<String>,
}

impl FlowClient {
    pub(crate) fn from_parts(
        signal: SignalClient,
        relay: RelayClient,
        config: ResolvedFlowConfig,
        device_id: String,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                device_id,
                signal: Mutex::new(signal),
                backlog: Mutex::new(VecDeque::new()),
                slot: Mutex::new(None),
                last_turn_credentials: Mutex::new(None),
                relay_fallback: Mutex::new(None),
            }),
            relay,
            config,
            last_report: None,
            last_relay_fallback: None,
        }
    }

    /// 等价于 [`Endpoint::connect`]。
    pub async fn connect(endpoint: Endpoint) -> Result<Self, FlowError> {
        endpoint.connect().await
    }

    /// 本机已注册的 `device_id`。
    pub fn device_id(&self) -> &str {
        &self.shared.device_id
    }

    /// 信令服务器地址（明文为规范化后的 `host:port`，TLS 为 `wss://host:port`）。
    pub fn server(&self) -> &str {
        &self.config.signal_endpoint
    }

    /// 当前回落配置。
    pub fn config(&self) -> &FlowConfig {
        &self.config.flow
    }

    /// 最近一次 `connect_peer` 的四级回落报告（成功或全部失败）；预检离线 /
    /// 协议错误时为 `None`。
    pub fn last_report(&self) -> Option<&ConnectReport> {
        self.last_report.as_ref()
    }

    /// 最近一次 L3 `auto` 回退时的记录：`Some(原因)` 表示先尝试了 mxpyrd 原生帧但失败，
    /// 随后回退旧 WS `/relay`（成功或失败）；`None` 表示没有发生回退（直接 mxpyrd 成功、
    /// 强制 legacy，或尚未尝试 L3）。成功连接后可用 [`Connection::is_mxpyrd`] 确认最终
    /// 走的是哪条路径。
    pub fn last_relay_fallback(&self) -> Option<&str> {
        self.last_relay_fallback.as_deref()
    }

    /// 最近一次 L4 尝试从 `/api/turn-credentials` 取到的凭据。
    pub async fn last_turn_credentials(&self) -> Option<TurnCredentials> {
        self.shared.last_turn_credentials.lock().await.clone()
    }

    /// 底层共享的 [`SignalClient`]（高级用法；持锁期间不要再调用本客户端的方法）。
    pub fn signal_client(&self) -> &Mutex<SignalClient> {
        &self.shared.signal
    }

    /// 发送一条自定义 `/ws` 信令（`signal.data` 任意 JSON）。
    pub async fn send_signal(
        &self,
        to: &str,
        data: impl Into<Value>,
    ) -> Result<SignalAck, FlowError> {
        Ok(self
            .shared
            .signal
            .lock()
            .await
            .send_signal(to, data)
            .await?)
    }

    /// 接收下一条 `/ws` 信令（先返回 flow backlog 中暂存的信令）。
    pub async fn recv_signal(&self) -> Result<Option<Signal>, FlowError> {
        Ok(self.shared.next_signal().await?)
    }

    /// 带超时地接收下一条 `/ws` 信令。
    pub async fn recv_signal_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<Signal>, FlowError> {
        tokio::time::timeout(timeout, self.recv_signal())
            .await
            .map_err(|_| FlowError::Timeout {
                operation: "signal recv",
                elapsed: timeout,
            })?
    }

    /// 与 `peer_id` 建立连接：按 [`FlowConfig::connect`] 的计划依次尝试
    /// L1 局域网直连（`lan_target` 直连，或经信令交换 LAN 候选后 `lan_connect`）→
    /// L2 WebRTC → L3 TCP 中继 → L4 TURN。
    ///
    /// L1 默认预算 2s：控制端发 `lan_candidate_request`，对端（`accept_incoming` 或
    /// 并发 `connect_peer` 的另一端）回 `lan_candidate`（本机 LAN IPv4 + 监听端口），
    /// 控制端对候选并行 `lan_connect`；被控端必须另有 `LanListener` 接受该连接。
    /// 候选不可达 / 超时 / 对端离线未回 → 该级失败，照常回落 L2。
    ///
    /// 两端应**并发**调用（例如 `tokio::join!`）；角色（offerer / answerer）由
    /// `device_id` 字典序自动决定，与 `pair_via_signal` 一致。
    ///
    /// 这是**对等双端**的连接方式（双方都调用 `connect_peer`）。若对端是被动等待的
    /// 「被控端」（调用 [`FlowClient::accept_incoming`]），控制端应改用
    /// [`FlowClient::connect_peer_as_offerer`] 强制作为 offerer——否则当控制端
    /// `device_id` 字典序更大时，双方会各自等待对方发 offer。
    ///
    /// 成功后返回 [`Connection`]，其 [`Connection::level`] 即最终层级；最近一次
    /// 报告见 [`FlowClient::last_report`]。全部失败返回
    /// [`FlowError::ConnectFailed`]（内含完整报告）。
    ///
    /// 默认会先 `lookup(peer_id)`：对端不在线时快速返回 [`FlowError::PeerOffline`]，
    /// 不跑回落引擎（可用 [`FlowConfig::with_preflight_lookup`] 关闭）。
    pub async fn connect_peer(&mut self, peer_id: &str) -> Result<Connection, FlowError> {
        self.connect_peer_with_role(peer_id, RoleMode::Auto).await
    }

    /// 与 [`FlowClient::connect_peer`] 相同（同一套回落计划、预检、报告与错误模型），
    /// 但**强制以 offerer 角色**发起连接（不按 `device_id` 字典序选举）。
    ///
    /// 适用于「控制端主动连被控端」：被控端调用 [`FlowClient::accept_incoming`] 被动
    /// 等待，控制端调用本方法强制发请求（L2 `rtc_offer` / L3 `relay_token` / L4
    /// `rtc_offer` + `level:"turn"`），因此**不要求**控制端 `device_id` 字典序小于
    /// 被控端。对等双端并发连接仍应使用 [`FlowClient::connect_peer`]（双方同时调用，
    /// 按字典序自动分工，不会撞车）。
    ///
    /// - L2 / L4：总是 `create_offer` → 发 `rtc_offer` → 等 `rtc_answer` → 等通道；
    /// - L3：总是发 `relay_token` 的一方（取/生成本地 token → 发 `relay_token` →
    ///   作为 mxpyrd **viewer**；auto 失败回退旧 WS `/relay`，legacy 强制时直接旧 WS）。
    /// - L1：总是发 `lan_candidate_request` 并拨号对端候选的一方（`lan_target` 已设时
    ///   仍是直接连 `lan_target`）；`accept_incoming` 侧只回 `lan_candidate`。
    ///
    /// 其余语义（`peer_id` 校验、默认 `lookup` 预检、`last_report()`、失败报告）与
    /// `connect_peer` 完全一致。接收端收到 offer 后强制作为 answerer 应答
    /// （`accept_incoming`）。
    pub async fn connect_peer_as_offerer(
        &mut self,
        peer_id: &str,
    ) -> Result<Connection, FlowError> {
        self.connect_peer_with_role(peer_id, RoleMode::Offerer)
            .await
    }

    async fn connect_peer_with_role(
        &mut self,
        peer_id: &str,
        role: RoleMode,
    ) -> Result<Connection, FlowError> {
        // 本地配置校验：连接码不合法时直接失败（不跑回落引擎，last_report 保持 None）。
        self.config.connection_code()?;
        if peer_id.is_empty() {
            return Err(FlowError::Protocol("peer_id must not be empty".to_string()));
        }
        if peer_id == self.shared.device_id {
            return Err(FlowError::Protocol(
                "peer_id must differ from the local device_id".to_string(),
            ));
        }
        self.last_report = None;
        self.last_relay_fallback = None;

        // 配置了 L1 局域网直连目标时跳过 lookup 预检：局域网直连不依赖信令在线。
        if self.config.flow.preflight_lookup && self.config.flow.lan_target.is_none() {
            let mut signal = self.shared.signal.lock().await;
            match signal.lookup(peer_id).await {
                Ok(result) if result.is_online() => {}
                Ok(_) => return Err(FlowError::PeerOffline(peer_id.to_string())),
                Err(LinkError::Signal { code, .. }) if code == "device_not_found" => {
                    return Err(FlowError::PeerOffline(peer_id.to_string()));
                }
                Err(error) => return Err(FlowError::Link(error)),
            }
        }

        // 新一次尝试：丢弃上一次残留的 flow backlog / 连接槽。
        self.shared.backlog.lock().await.clear();
        *self.shared.slot.lock().await = None;
        *self.shared.relay_fallback.lock().await = None;

        let shared = Arc::clone(&self.shared);
        let relay = self.relay.clone();
        let config = self.config.clone();
        let peer = peer_id.to_string();
        let probe = move |level: Level| {
            let shared = Arc::clone(&shared);
            let relay = relay.clone();
            let config = config.clone();
            let peer = peer.clone();
            async move { probe_level(level, shared, relay, config, peer, role).await }
        };
        let report = connect_with(&probe, &self.config.flow.connect).await;
        self.last_report = Some(report.clone());
        self.last_relay_fallback = self.shared.relay_fallback.lock().await.clone();

        let connection = self.shared.slot.lock().await.take();
        match (report.final_level, connection) {
            (Some(level), Some(connection)) => {
                if connection.level() != level {
                    return Err(FlowError::Protocol(format!(
                        "fallback engine reported {level:?} but established {:?}",
                        connection.level()
                    )));
                }
                Ok(connection)
            }
            (Some(level), None) => Err(FlowError::Protocol(format!(
                "level {level:?} succeeded but no connection handle was produced"
            ))),
            (None, _) => Err(FlowError::ConnectFailed(report)),
        }
    }

    /// 被动等待并接受一条入站连接：等待任意 peer 发来的连接请求（L2 `rtc_offer`、
    /// L4 `rtc_offer` + `level:"turn"`、L3 `relay_token`），自动以 **answerer** 角色
    /// 完成建连并返回 [`IncomingConnection`]（发起方 `peer_id` + [`Connection`]）。
    ///
    /// - `timeout` 内没有合适的入站请求 → `Ok(None)`（不产生错误）。
    /// - 只接受 `FlowConfig::connect` 的尝试计划（`ConnectConfig::plan()`）内的层级；
    ///   普通聊天、`rtc_answer`、未知 `level`、缺字符串 `sdp` 的 offer、以及被禁用
    ///   层级的请求都会被忽略并按到达顺序缓存（之后可用 [`FlowClient::recv_signal`]
    ///   取回），不会误接。
    /// - 收到请求后强制作为 answerer（不按 `device_id` 重新选举）：L2/L4 复用
    ///   `connect_peer` 的 SDP 交换与 DataChannel 等待；L4 answerer 同样先
    ///   `POST /api/turn-credentials` 取凭据。L3 用 `relay_token` 作为 mxpyrd **host**
    ///   （`register_host` → `incoming` → `accept_session` → `RELAY`/`RELAY_ACK`；auto
    ///   失败回退旧 `/relay`）。
    /// - 收到第一条候选后**不会阻塞在它上面**：应答当前候选（以及 backlog 里已有的
    ///   全部候选）的同时继续接收后续入站请求；每个候选按到达顺序各起一个并发尝试，
    ///   **先成功者胜**，其余取消。因此发起方 L2 超时后发来的 `relay_token` 不会被
    ///   慢的 L2 应答堵住；`timeout` 只是轮询间隔（如桌面被控端 500ms）时也一样——
    ///   有尝试在途期间继续监听后续候选，不受 `timeout` 截止时间限制（已被取消）。
    /// - 单次应答使用 `ConnectConfig::timeout_for(level)` 作为超时；失败后若 `timeout`
    ///   内还有新的入站请求（发起方 L2→L3→L4 回落），会继续尝试。超时前收到过请求但
    ///   都失败 → `Err(最后一次到达的候选的失败原因)`；等待期间信令连接关闭 →
    ///   `Err(FlowError::Link(LinkError::SignalClosed))`。截止后仍在途的尝试会等其
    ///   结束（成功仍返回 `Ok(Some(..))`）；期间到达的后续候选同样会被尝试。
    /// - 每次调用会刷新 `last_report()` 为 `None`（被动接收入站不走四级回落引擎）；
    ///   连接层级见 `IncomingConnection::connection.level()`。
    ///
    /// **与 `connect_peer` 的分工**：`connect_peer` 按 `device_id` 字典序选举 offerer
    /// （较小者），所以对等双端并发时双方都能自动分工；若一端只调用本方法被动等待，
    /// 发起方应调用 [`FlowClient::connect_peer_as_offerer`]（强制 offerer），否则当
    /// 发起方 `device_id` 更大时双方会各自等待对方发 offer，本方法只能等到 `timeout`
    /// 返回 `Ok(None)`。控制端 `connect_peer_as_offerer` + 被控端 `accept_incoming`
    /// 与被控端 `device_id` 大小无关。
    ///
    /// 与 [`FlowClient::connect_peer`] 一样需要 `&mut self`：同一个 `FlowClient` 同一
    /// 时刻只能运行一个 connect / accept。
    pub async fn accept_incoming(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<IncomingConnection>, FlowError> {
        // 本地配置校验：连接码不合法时直接失败（不进入等待循环）。
        let connection_code = self.config.connection_code()?;
        self.last_report = None;
        self.last_relay_fallback = None;
        *self.shared.relay_fallback.lock().await = None;
        *self.shared.slot.lock().await = None;
        let plan = self.config.flow.connect.plan();
        let deadline = Instant::now() + timeout;
        // 先看之前缓存的入站请求（例如上一次 connect_peer 等待期间收到的其它 peer 的
        // offer / relay_token）全部作为候选起并发尝试；无关信令继续留在 backlog。
        let pending = self.shared.take_incoming_candidates(&plan).await;
        let mut attempts: JoinSet<IncomingAttemptOutcome> = JoinSet::new();
        let mut next_index: u64 = 0;
        // 「最后一次失败原因」按候选到达顺序取（与串行时最后尝试的候选一致），
        // 不受到达先后与完成先后不一致的影响。
        let mut last_error: Option<(u64, FlowError)> = None;
        // 空闲时到截止时间就不再等新候选；有尝试在途时继续监听（见 next_incoming_signal）。
        let mut listening = true;

        for signal in pending {
            let index = next_index;
            next_index += 1;
            spawn_incoming_attempt(
                &mut attempts,
                &self.shared,
                &self.relay,
                &self.config,
                &connection_code,
                index,
                signal,
            );
        }

        loop {
            if attempts.is_empty() {
                if !listening {
                    return match last_error {
                        Some((_, error)) => Err(error),
                        None => Ok(None),
                    };
                }
                // 没有在途尝试：等待下一条候选或截止时间。
                match self
                    .shared
                    .wait_incoming_signal(deadline, &plan, &self.config)
                    .await?
                {
                    Some(signal) => {
                        let index = next_index;
                        next_index += 1;
                        spawn_incoming_attempt(
                            &mut attempts,
                            &self.shared,
                            &self.relay,
                            &self.config,
                            &connection_code,
                            index,
                            signal,
                        );
                    }
                    None => listening = false,
                }
                continue;
            }

            // 有在途尝试：一边等它结束，一边继续接收后续候选（L2→L3 回落不会被慢的 L2
            // 应答堵住）。新候选另起一个尝试；先成功者胜，其余取消。
            let mut incoming_wake: Option<Result<Signal, LinkError>> = None;
            let joined = tokio::select! {
                joined = attempts.join_next() => joined,
                incoming = self.shared.next_incoming_signal(&plan, &self.config) => {
                    incoming_wake = Some(incoming);
                    None
                }
            };

            if let Some(incoming) = incoming_wake {
                match incoming {
                    Ok(signal) => {
                        let index = next_index;
                        next_index += 1;
                        spawn_incoming_attempt(
                            &mut attempts,
                            &self.shared,
                            &self.relay,
                            &self.config,
                            &connection_code,
                            index,
                            signal,
                        );
                    }
                    Err(error) => {
                        attempts.abort_all();
                        while attempts.join_next().await.is_some() {}
                        return Err(error.into());
                    }
                }
                continue;
            }

            match joined {
                Some(Ok(outcome)) => match outcome.result {
                    Ok(connection) => {
                        attempts.abort_all();
                        while attempts.join_next().await.is_some() {}
                        self.last_relay_fallback = outcome.relay_fallback;
                        return Ok(Some(IncomingConnection {
                            peer_id: outcome.peer_id,
                            connection,
                        }));
                    }
                    Err(error) => {
                        if last_error
                            .as_ref()
                            .is_none_or(|(index, _)| outcome.index >= *index)
                        {
                            last_error = Some((outcome.index, error));
                        }
                    }
                },
                Some(Err(join_error)) => {
                    // 任务只在成功返回后被 abort；这里只是防御性兜底（例如 panic）。
                    let error = FlowError::ConnectionFailed(format!(
                        "incoming attempt failed: {join_error}"
                    ));
                    if last_error
                        .as_ref()
                        .is_none_or(|(index, _)| next_index >= *index)
                    {
                        last_error = Some((next_index, error));
                    }
                }
                None => {}
            }
        }
    }

    /// 关闭 `/ws` 信令连接（幂等）；未取走的连接句柄也会被关闭。
    ///
    /// 已建立的 [`Connection`] 独立于信令连接，需要单独 `close().await`。
    pub async fn close(&mut self) -> Result<(), FlowError> {
        let pending = self.shared.slot.lock().await.take();
        if let Some(mut connection) = pending {
            let _ = connection.close().await;
        }
        self.shared.signal.lock().await.close().await?;
        Ok(())
    }
}

/// 为一个入站候选起一个并发尝试任务（`accept_incoming` 的「先成功者胜」）。
fn spawn_incoming_attempt(
    attempts: &mut JoinSet<IncomingAttemptOutcome>,
    shared: &Arc<Shared>,
    relay: &RelayClient,
    config: &ResolvedFlowConfig,
    connection_code: &Option<String>,
    index: u64,
    signal: Signal,
) {
    let shared = Arc::clone(shared);
    let relay = relay.clone();
    let config = config.clone();
    let connection_code = connection_code.clone();
    attempts.spawn(async move {
        run_incoming_attempt(shared, relay, config, connection_code, signal, index).await
    });
}

/// 应答一条入站候选（RTC answerer 或 L3 relay host），并按该层级的
/// `ConnectConfig::timeout_for(level)` 限时。
async fn run_incoming_attempt(
    shared: Arc<Shared>,
    relay: RelayClient,
    config: ResolvedFlowConfig,
    connection_code: Option<String>,
    signal: Signal,
    index: u64,
) -> IncomingAttemptOutcome {
    let peer_id = signal.from.clone();
    let auth_timeout = config.flow.auth_timeout;
    let mut relay_fallback = None;
    let result = match classify_incoming(&signal) {
        Some(IncomingKind::Rtc(level)) => {
            let attempt_timeout = config.flow.connect.timeout_for(level);
            match tokio::time::timeout(attempt_timeout, async {
                let mut connection = establish_rtc(
                    &shared,
                    &config,
                    &peer_id,
                    level,
                    RoleMode::Auto,
                    Some(&signal),
                )
                .await?;
                if let Some(code) = connection_code.as_deref() {
                    authenticate_connection(
                        &mut connection,
                        AuthRole::Responder,
                        code,
                        &shared.device_id,
                        &peer_id,
                        auth_timeout,
                    )
                    .await?;
                }
                Ok::<Connection, FlowError>(connection)
            })
            .await
            {
                Ok(result) => result,
                Err(_) => Err(FlowError::Timeout {
                    operation: "incoming RTC answer",
                    elapsed: attempt_timeout,
                }),
            }
        }
        Some(IncomingKind::Relay(token)) => {
            let attempt_timeout = config.flow.connect.timeout_for(Level::TcpRelay);
            match tokio::time::timeout(attempt_timeout, async {
                let (deadline, mxpyrd_deadline) =
                    relay_deadlines(config.relay_proto, attempt_timeout);
                let (opened, fallback) = open_relay_with_token(
                    &shared,
                    &relay,
                    &config,
                    &token,
                    false,
                    deadline,
                    mxpyrd_deadline,
                )
                .await;
                relay_fallback = fallback;
                let mut connection = opened?;
                if let Some(code) = connection_code.as_deref() {
                    authenticate_connection(
                        &mut connection,
                        AuthRole::Responder,
                        code,
                        &shared.device_id,
                        &peer_id,
                        auth_timeout,
                    )
                    .await?;
                }
                Ok::<Connection, FlowError>(connection)
            })
            .await
            {
                Ok(result) => result,
                Err(_) => Err(FlowError::Timeout {
                    operation: "incoming relay accept",
                    elapsed: attempt_timeout,
                }),
            }
        }
        None => Err(FlowError::Protocol(format!(
            "signal from `{peer_id}` is not an incoming connection candidate"
        ))),
    };
    IncomingAttemptOutcome {
        index,
        peer_id,
        result,
        relay_fallback,
    }
}

/// 回落引擎的探针：尝试 `level`，成功时把连接句柄放进 `shared.slot`。
async fn probe_level(
    level: Level,
    shared: Arc<Shared>,
    relay: RelayClient,
    config: ResolvedFlowConfig,
    peer_id: String,
    role: RoleMode,
) -> Result<(), ProbeError> {
    let result = match level {
        Level::LanDirect => establish_lan(&shared, &config, &peer_id).await,
        Level::P2p => establish_rtc(&shared, &config, &peer_id, Level::P2p, role, None).await,
        Level::TcpRelay => establish_relay(&shared, &relay, &config, &peer_id, role).await,
        Level::Turn => establish_rtc(&shared, &config, &peer_id, Level::Turn, role, None).await,
    };
    // D09=B：L2/L3/L4 建连后做一次 6 位连接码 challenge-response。
    // L1（lan_connect）的连接码握手已在链路握手阶段完成，不再重复。
    // 主动 connect 的两侧都会走到这里：offerer 侧 = Initiator（client），
    // answerer 侧 = Responder（server），与被控端的 accept_incoming 语义一致。
    let result = match result {
        Ok(mut connection) => {
            if level != Level::LanDirect {
                match config.connection_code() {
                    Ok(Some(code)) => {
                        let is_offerer = match role {
                            RoleMode::Offerer => true,
                            RoleMode::Auto => shared.device_id.as_str() < peer_id.as_str(),
                        };
                        let auth_role = if is_offerer {
                            AuthRole::Initiator
                        } else {
                            AuthRole::Responder
                        };
                        let timeout = config.flow.auth_timeout;
                        if let Err(error) = authenticate_connection(
                            &mut connection,
                            auth_role,
                            &code,
                            &shared.device_id,
                            &peer_id,
                            timeout,
                        )
                        .await
                        {
                            let _ = connection.close().await;
                            return Err(ProbeError::new(error.to_string()));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => return Err(ProbeError::new(error.to_string())),
                }
            }
            Ok(connection)
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(connection) => {
            *shared.slot.lock().await = Some(connection);
            Ok(())
        }
        Err(error) => Err(ProbeError::new(error.to_string())),
    }
}

/// L1：局域网直连。
///
/// 两条路径：
/// 1. `FlowConfig::lan_target` 已设 → 直接 `lan_connect(target, …)`（旧行为；跳过 lookup）。
/// 2. 否则经 `/ws` 信令做候选交换：发 `lan_candidate_request` → 等对端 `lan_candidate`
///    （本机 LAN IPv4 列表 + `LanListener` 监听端口）→ 对所有候选**并行** `lan_connect`
///    （先成功者胜，其余取消）。被控端的数据连接由它自己的 `LanListener` 接受
///    （例如 UI 的 `spawn_lan_listener`），flow 不另起 9587 监听。
///
/// 整级预算 = `ConnectConfig::timeout_for(Level::LanDirect)`（默认 2s）：函数内部用同一
/// 预算设 deadline（外层回落引擎还会再包一层超时）；候选交换占满预算则 L1 失败，回落 L2。
/// 连接码取 `lan_code`，否则 `connection_code`（单个码）；两者都没有则 L1 失败。
async fn establish_lan(
    shared: &Arc<Shared>,
    config: &ResolvedFlowConfig,
    peer_id: &str,
) -> Result<Connection, FlowError> {
    let Some(code) = config.lan_handshake_code()? else {
        return Err(FlowError::Protocol(
            "LAN direct requires `lan_code` or `connection_code` for the 6-character handshake"
                .to_string(),
        ));
    };
    if let Some(target) = config.flow.lan_target.as_deref() {
        return crate::lan::lan_connect(target, &code, &shared.device_id, LAN_CLIENT_NAME).await;
    }

    let total = config.flow.connect.timeout_for(Level::LanDirect);
    let deadline = Instant::now() + total;
    // 1) 请对端通告 LAN 候选。
    let request = json!({ "type": LAN_CANDIDATE_REQUEST_TYPE });
    let ack = shared
        .signal
        .lock()
        .await
        .send_signal(peer_id, request)
        .await?;
    if ack.delivered == 0 {
        return Err(FlowError::Link(LinkError::Signal {
            code: "device_offline".to_string(),
            message: format!("lan candidate request to `{peer_id}` was not delivered"),
        }));
    }
    // 2) 等候选（期间也回应对方发来的候选请求，支持双端同时 connect_peer）。
    let candidate = shared.wait_lan_candidate(config, peer_id, deadline).await?;
    // 3) 并行拨号所有候选，先成功者胜。
    dial_lan_candidates(shared, peer_id, &code, &candidate, deadline, total).await
}

/// 对候选的 `ip:port` 列表并行 `lan_connect`（先成功者胜，其余取消）。
///
/// - 每个连接成功回来要核对握手 `Hello` 里的对端 device_id 等于目标 `peer_id`
///   （防止同一端口上的其它设备误接）；不一致的关闭并当作失败。
/// - 全部失败返回最后一次错误；`deadline` 到期取消其余尝试并返回
///   [`FlowError::Timeout`]（`elapsed` = L1 整级预算）。
async fn dial_lan_candidates(
    shared: &Arc<Shared>,
    peer_id: &str,
    code: &str,
    candidate: &LanCandidate,
    deadline: Instant,
    timeout: Duration,
) -> Result<Connection, FlowError> {
    let addresses = candidate.socket_addrs();
    if addresses.is_empty() {
        return Err(FlowError::ConnectionFailed(format!(
            "peer `{peer_id}` advertised no usable LAN IPv4 candidates"
        )));
    }
    let mut attempts: JoinSet<Result<Connection, FlowError>> = JoinSet::new();
    for address in &addresses {
        let target = address.to_string();
        let code = code.to_string();
        let local_id = shared.device_id.clone();
        let expected_peer = peer_id.to_string();
        attempts.spawn(async move {
            let connection =
                crate::lan::lan_connect(&target, &code, &local_id, LAN_CLIENT_NAME).await?;
            let matches_peer = connection
                .as_lan()
                .is_some_and(|lan| lan.peer_id() == expected_peer);
            if matches_peer {
                return Ok(connection);
            }
            let mut connection = connection;
            let _ = connection.close().await;
            Err(FlowError::LanHandshake(format!(
                "LAN peer at {target} is not `{expected_peer}`"
            )))
        });
    }

    let mut last_error: Option<FlowError> = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let joined = match tokio::time::timeout(remaining, attempts.join_next()).await {
            Ok(joined) => joined,
            Err(_) => {
                attempts.abort_all();
                while attempts.join_next().await.is_some() {}
                return Err(FlowError::Timeout {
                    operation: "LAN dial",
                    elapsed: timeout,
                });
            }
        };
        match joined {
            Some(Ok(Ok(connection))) => {
                attempts.abort_all();
                while attempts.join_next().await.is_some() {}
                return Ok(connection);
            }
            Some(Ok(Err(error))) => last_error = Some(error),
            Some(Err(join_error)) => {
                last_error = Some(FlowError::ConnectionFailed(format!(
                    "LAN dial task failed: {join_error}"
                )));
            }
            None => {
                return Err(last_error.unwrap_or_else(|| {
                    FlowError::ConnectionFailed(format!(
                        "no reachable LAN candidate for `{peer_id}`"
                    ))
                }));
            }
        }
    }
}

/// L2 / L4：建 `RtcPeer`、经信令交换 SDP、等 DataChannel 打开。
///
/// `incoming_offer` 为 `Some` 时表示这是 `accept_incoming` 收到的入站 offer：强制以
/// answerer 角色直接应答该 offer（不再按 `device_id` 字典序选举）；为 `None` 时由
/// `role` 决定角色：`Auto` 按字典序选举（`connect_peer`），`Offerer` 强制 offerer
/// （`connect_peer_as_offerer`）。
async fn establish_rtc(
    shared: &Shared,
    config: &ResolvedFlowConfig,
    peer_id: &str,
    level: Level,
    role: RoleMode,
    incoming_offer: Option<&Signal>,
) -> Result<Connection, FlowError> {
    let rtc_config = match level {
        Level::P2p => config.l2_rtc_config(),
        Level::Turn => {
            let credentials = obtain_turn_credentials(shared, config).await?;
            config.l4_rtc_config(&credentials)
        }
        other => return Err(FlowError::UnimplementedLevel(other)),
    };
    let guard = PeerGuard::new(RtcPeer::new(rtc_config).await?);
    match incoming_offer {
        Some(offer) => answer_rtc_offer(shared, guard.peer(), offer, level).await?,
        None => exchange_rtc(shared, guard.peer(), peer_id, level, role).await?,
    }
    Ok(Connection::Rtc(RtcConnection::new(
        guard.into_peer(),
        level,
    )))
}

/// 在探针被回落引擎超时取消（future 被 drop）时，也能关闭已创建的 `RtcPeer`。
///
/// webrtc-rs 的 driver task 只有 `close()` 才可靠退出，而 `RtcPeer` 没有 `Drop`。
/// 成功时 `into_peer` 把 peer 交给 `RtcConnection`（后者有自己的 `Drop`）；
/// 失败或超时取消时，这个 guard 的 `Drop` 会 spawn 一个关闭任务。
struct PeerGuard {
    peer: Option<RtcPeer>,
}

impl PeerGuard {
    fn new(peer: RtcPeer) -> Self {
        Self { peer: Some(peer) }
    }

    fn peer(&self) -> &RtcPeer {
        self.peer
            .as_ref()
            .expect("PeerGuard peer is only taken on success or drop")
    }

    fn into_peer(mut self) -> RtcPeer {
        self.peer.take().expect("PeerGuard peer is taken once")
    }
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        if let Some(peer) = self.peer.take()
            && !peer.is_closed()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                let _ = peer.close().await;
            });
        }
    }
}

/// 取 `/api/turn-credentials` 并记录到 `shared`。
async fn obtain_turn_credentials(
    shared: &Shared,
    config: &ResolvedFlowConfig,
) -> Result<TurnCredentials, FlowError> {
    let body = config.turn_request_body(&shared.device_id);
    let credentials = fetch_turn_credentials(
        &config.turn_credentials_url,
        &body,
        config.flow.turn_http_timeout,
        config.flow.tls_extra_ca.as_deref(),
    )
    .await?;
    *shared.last_turn_credentials.lock().await = Some(credentials.clone());
    Ok(credentials)
}

/// SDP offer/answer 交换 + 等待 DataChannel 打开。
///
/// 角色：`RoleMode::Auto` 按 `device_id` 字典序（较小者 offerer，与 `pair_via_signal`
/// 一致）；`RoleMode::Offerer` 强制 offerer（`connect_peer_as_offerer`）。
async fn exchange_rtc(
    shared: &Shared,
    peer: &RtcPeer,
    peer_id: &str,
    level: Level,
    role: RoleMode,
) -> Result<(), FlowError> {
    let is_offerer = match role {
        RoleMode::Auto => shared.device_id.as_str() < peer_id,
        RoleMode::Offerer => true,
    };
    if is_offerer {
        // offerer：create_offer → send → 等 answer → accept_answer
        let offer = peer.create_offer().await?;
        shared
            .signal
            .lock()
            .await
            .send_signal(peer_id, rtc_signal_payload(RTC_OFFER_TYPE, &offer, level))
            .await?;
        let answer_signal = shared
            .wait_for_signal(|signal| is_rtc_signal(signal, peer_id, RTC_ANSWER_TYPE, level))
            .await?
            .ok_or(FlowError::Link(LinkError::SignalClosed))?;
        let answer = sdp_from_signal(&answer_signal)?;
        peer.accept_answer(answer).await?;
        wait_for_channel(peer).await
    } else {
        // answerer：等 offer → accept_offer → send answer
        let offer_signal = shared
            .wait_for_signal(|signal| is_rtc_signal(signal, peer_id, RTC_OFFER_TYPE, level))
            .await?
            .ok_or(FlowError::Link(LinkError::SignalClosed))?;
        answer_rtc_offer(shared, peer, &offer_signal, level).await
    }
}

/// answerer：用收到的 `rtc_offer` 生成 answer 并回发，然后等 DataChannel 打开。
///
/// `connect_peer`（按字典序选出的 answerer）与 `accept_incoming`（强制 answerer）
/// 共用这段逻辑，保证两条路径的 SDP 交换与通道等待行为一致。
async fn answer_rtc_offer(
    shared: &Shared,
    peer: &RtcPeer,
    offer_signal: &Signal,
    level: Level,
) -> Result<(), FlowError> {
    let offer = sdp_from_signal(offer_signal)?;
    let answer = peer.accept_offer(offer).await?;
    shared
        .signal
        .lock()
        .await
        .send_signal(
            &offer_signal.from,
            rtc_signal_payload(RTC_ANSWER_TYPE, &answer, level),
        )
        .await?;
    wait_for_channel(peer).await
}

/// 等 DataChannel 打开；`Failed` / `Closed` / 流结束都算失败。
async fn wait_for_channel(peer: &RtcPeer) -> Result<(), FlowError> {
    if peer.is_channel_open() {
        return Ok(());
    }
    loop {
        match peer.recv().await {
            Some(PeerEvent::ChannelOpen { .. }) => return Ok(()),
            Some(PeerEvent::Failed) => {
                return Err(FlowError::ConnectionFailed(
                    "RTC peer reported Failed before the data channel opened".to_string(),
                ));
            }
            Some(PeerEvent::Closed) | Some(PeerEvent::ChannelClose { .. }) | None => {
                return Err(FlowError::ConnectionFailed(
                    "RTC peer closed before the data channel opened".to_string(),
                ));
            }
            Some(_) => continue,
        }
    }
}

/// L3 的时间预算：整体 deadline 与 mxpyrd 子 deadline。
///
/// `total` = `ConnectConfig::timeout_for(Level::TcpRelay)`；留一点余量给外层包装与连接码
/// 认证。`auto` 时 mxpyrd 只用 `total` 的 3/5，剩下时间留给 legacy WS 回退；强制
/// `mxpyrd` 时用满 `total`。
fn relay_deadlines(proto: RelayProto, total: Duration) -> (Instant, Instant) {
    let now = Instant::now();
    let margin = (total / 10).min(Duration::from_millis(150));
    let deadline = now + total.saturating_sub(margin);
    let mxpyrd_total = match proto {
        RelayProto::Auto => total * 3 / 5,
        _ => total,
    };
    let mxpyrd_deadline = now + mxpyrd_total.saturating_sub(margin);
    (deadline, mxpyrd_deadline)
}

/// 旧 WS `/relay?token=` 连接（强制 legacy，或 auto 的 mxpyrd 失败回退）。
async fn connect_legacy_relay(
    relay: &RelayClient,
    token: &str,
    deadline: Instant,
) -> Result<Connection, FlowError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    match tokio::time::timeout(remaining, relay.connect_with_token(token)).await {
        Ok(Ok(connection)) => Ok(Connection::Relay(connection)),
        Ok(Err(error)) => Err(FlowError::Link(error)),
        Err(_) => Err(FlowError::Timeout {
            operation: "legacy /relay connect",
            elapsed: remaining,
        }),
    }
}

/// 用两端共享的 token 建立 L3 连接。
///
/// - `viewer = true`：offerer（控制端）→ mxpyrd `connect_viewer`；
/// - `viewer = false`：answerer（被控端）→ mxpyrd `register_host` / `accept_session`。
///
/// 协议选择：`Legacy` 直接旧 WS；`Mxpyrd` 强制原生帧（失败不回退）；`Auto` 先 mxpyrd，
/// 失败时把原因记录到 `shared.relay_fallback` 再回退旧 WS `/relay`（同一个 token）。
///
/// 返回值第二项是该次调用里 `auto` 回退旧 WS 的原因（`None` = 没有回退），供并发尝试
/// 各自记录自己的 `last_relay_fallback`；`shared.relay_fallback` 仍按原时机写入
/// （`connect_peer` 继续从它读取）。
async fn open_relay_with_token(
    shared: &Shared,
    relay: &RelayClient,
    config: &ResolvedFlowConfig,
    token: &str,
    viewer: bool,
    deadline: Instant,
    mxpyrd_deadline: Instant,
) -> (Result<Connection, FlowError>, Option<String>) {
    let proto = config.relay_proto;
    if proto == RelayProto::Legacy {
        return (connect_legacy_relay(relay, token, deadline).await, None);
    }
    let addr = config.mxpyrd_addr();
    let mxpyrd_result = if viewer {
        mx::connect_viewer(addr, token, mxpyrd_deadline).await
    } else {
        mx::accept_host(addr, token, &shared.device_id, mxpyrd_deadline).await
    };
    match mxpyrd_result {
        Ok(connection) => (Ok(Connection::Mxpyrd(connection)), None),
        Err(error) => {
            let note = format!("mxpyrd failed: {error}");
            if proto == RelayProto::Mxpyrd {
                return (Err(FlowError::ConnectionFailed(note)), None);
            }
            // auto：记录 mxpyrd 失败原因后回退旧 WS /relay；同一个 token 仍归 legacy 可用。
            *shared.relay_fallback.lock().await = Some(note.clone());
            let result = match connect_legacy_relay(relay, token, deadline).await {
                Ok(connection) => Ok(connection),
                Err(legacy_error) => Err(FlowError::ConnectionFailed(format!(
                    "{note}; legacy /relay fallback failed: {legacy_error}"
                ))),
            };
            (result, Some(note))
        }
    }
}

/// 取 token 并发 `relay_token` 信令给对端。
///
/// 优先 `POST /api/relay-token`（这样同一个 token 在 auto 回退旧 WS 时仍有效）；当服务端
/// 已关闭 legacy 端点（`--legacy-relay off` → 404/405/410）且协议不是强制 legacy 时，
/// mxpyrd 只需要两端共享一个随机 token，由 offerer 本地生成（[`mx::local_relay_token`]）。
async fn issue_relay_token(
    shared: &Shared,
    relay: &RelayClient,
    config: &ResolvedFlowConfig,
    peer_id: &str,
) -> Result<String, FlowError> {
    let proto = config.relay_proto;
    let (token, offer) = match relay.request_token().await {
        Ok(token) => {
            let offer = RelayTokenOffer::from_token(&token);
            (token.token.clone(), offer)
        }
        Err(LinkError::TokenHttp { status, .. })
            if proto != RelayProto::Legacy && matches!(status, 404 | 405 | 410) =>
        {
            let token = mx::local_relay_token();
            let offer = RelayTokenOffer {
                kind: RelayTokenOffer::KIND.to_string(),
                token: token.clone(),
                relay_path: None,
                expires_in_secs: None,
                pair_timeout_secs: None,
                device_id: Some(shared.device_id.clone()),
            };
            (token, offer)
        }
        Err(error) => return Err(FlowError::Link(error)),
    };
    let data = serde_json::to_value(&offer).map_err(|error| {
        FlowError::Link(LinkError::SignalProtocol(format!(
            "encode relay token offer: {error}"
        )))
    })?;
    let ack = shared
        .signal
        .lock()
        .await
        .send_signal(peer_id, data)
        .await?;
    if ack.delivered == 0 {
        return Err(FlowError::Link(LinkError::Signal {
            code: "device_offline".to_string(),
            message: format!("relay token offer to `{peer_id}` was not delivered"),
        }));
    }
    Ok(token)
}

/// answerer（`connect_peer` Auto 的非 offerer 侧）等对端发来 `relay_token` 信令。
async fn wait_relay_token(
    shared: &Shared,
    peer_id: &str,
    deadline: Instant,
) -> Result<String, FlowError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let wait = shared.wait_for_signal(|signal| {
        signal.from == peer_id && RelayTokenOffer::parse(&signal.data).is_some()
    });
    let signal = match tokio::time::timeout(remaining, wait).await {
        Err(_) => {
            return Err(FlowError::Timeout {
                operation: "relay token exchange",
                elapsed: remaining,
            });
        }
        Ok(Err(error)) => return Err(FlowError::Link(error)),
        Ok(Ok(None)) => return Err(FlowError::Link(LinkError::SignalClosed)),
        Ok(Ok(Some(signal))) => signal,
    };
    let offer = RelayTokenOffer::parse(&signal.data).ok_or_else(|| {
        FlowError::Protocol(format!(
            "relay_token signal from `{peer_id}` is missing a token"
        ))
    })?;
    Ok(offer.token().to_string())
}

/// L3：经信令交换 relay token，再按 `FlowConfig::relay_proto` 走 mxpyrd 原生帧或旧
/// WS `/relay`。
///
/// 角色：offerer（`RoleMode::Offerer`，或 `Auto` 下 `device_id` 较小者）是 **viewer**；
/// answerer 是 **host**。如果等待 L2/L4 信令时已经把对端的 `relay_token` 暂存进
/// backlog，说明对端是 offerer，本端直接作为 host 用它建连（不再等第二次）。
async fn establish_relay(
    shared: &Shared,
    relay: &RelayClient,
    config: &ResolvedFlowConfig,
    peer_id: &str,
    role: RoleMode,
) -> Result<Connection, FlowError> {
    let total = config.flow.connect.timeout_for(Level::TcpRelay);
    let (deadline, mxpyrd_deadline) = relay_deadlines(config.relay_proto, total);
    if role != RoleMode::Offerer
        && let Some(token) = shared.take_relay_token_offer(peer_id).await?
    {
        return open_relay_with_token(
            shared,
            relay,
            config,
            &token,
            false,
            deadline,
            mxpyrd_deadline,
        )
        .await
        .0;
    }
    let is_offerer = match role {
        RoleMode::Offerer => true,
        RoleMode::Auto => shared.device_id.as_str() < peer_id,
    };
    if is_offerer {
        let token = issue_relay_token(shared, relay, config, peer_id).await?;
        return open_relay_with_token(
            shared,
            relay,
            config,
            &token,
            true,
            deadline,
            mxpyrd_deadline,
        )
        .await
        .0;
    }
    let token = wait_relay_token(shared, peer_id, deadline).await?;
    open_relay_with_token(
        shared,
        relay,
        config,
        &token,
        false,
        deadline,
        mxpyrd_deadline,
    )
    .await
    .0
}

/// 构造 `rtc_offer` / `rtc_answer` 的 `signal.data`。
///
/// L2 只含 `type` + `sdp`（约定）；L4 额外带 `"level":"turn"` 以区分同一对 type。
fn rtc_signal_payload(kind: &str, sdp: &str, level: Level) -> Value {
    let mut payload = json!({ "type": kind, "sdp": sdp });
    if level == Level::Turn {
        payload["level"] = json!(RTC_TURN_LEVEL);
    }
    payload
}

/// 判断一条信令是否是指定层级、指定类型的 RTC SDP 信令（且来自 `peer_id`）。
fn is_rtc_signal(signal: &Signal, peer_id: &str, kind: &str, level: Level) -> bool {
    if signal.from != peer_id {
        return false;
    }
    let Some(data) = signal.data.as_object() else {
        return false;
    };
    if data.get("type").and_then(Value::as_str) != Some(kind) {
        return false;
    }
    match data.get("level").and_then(Value::as_str) {
        None => level == Level::P2p,
        Some(RTC_TURN_LEVEL) => level == Level::Turn,
        Some(_) => false,
    }
}

/// 判断一条信令是否是「某个 peer 发起连接」的请求，并解析出层级 / relay token。
///
/// 只认三种：L2 `rtc_offer`（无 `level`）、L4 `rtc_offer`（`level:"turn"`）、
/// `relay_token`（[`RelayTokenOffer`]）。`rtc_answer`、普通聊天、未知 `level`、
/// 缺少字符串 `sdp` 的 offer 都返回 `None`：调用方会忽略并缓存它们，不会误接。
fn classify_incoming(signal: &Signal) -> Option<IncomingKind> {
    if let Some(data) = signal.data.as_object()
        && data.get("type").and_then(Value::as_str) == Some(RTC_OFFER_TYPE)
    {
        let level = match data.get("level").and_then(Value::as_str) {
            None => Level::P2p,
            Some(RTC_TURN_LEVEL) => Level::Turn,
            Some(_) => return None,
        };
        if !data.get("sdp").is_some_and(Value::is_string) {
            return None;
        }
        return Some(IncomingKind::Rtc(level));
    }
    RelayTokenOffer::parse(&signal.data).map(|offer| IncomingKind::Relay(offer.token().to_string()))
}

/// 该入站请求的层级是否在本次 `ConnectConfig` 的尝试计划（`plan()`）内。
///
/// 被禁用（或强制层级之外）的请求不算候选：调用方会忽略并缓存，不误接。
fn is_incoming_candidate(signal: &Signal, plan: &[Level]) -> bool {
    match classify_incoming(signal) {
        Some(IncomingKind::Rtc(level)) => plan.contains(&level),
        Some(IncomingKind::Relay(_)) => plan.contains(&Level::TcpRelay),
        None => false,
    }
}

/// 取 `signal.data.sdp` 字符串。
fn sdp_from_signal(signal: &Signal) -> Result<&str, FlowError> {
    signal
        .data
        .get("sdp")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            FlowError::Protocol(format!(
                "RTC signal from `{}` is missing a string `sdp` field",
                signal.from
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signal(from: &str, data: Value) -> Signal {
        Signal {
            from: from.to_string(),
            to: "bob".to_string(),
            data,
        }
    }

    #[test]
    fn l2_payload_is_exactly_type_and_sdp() {
        let payload = rtc_signal_payload(RTC_OFFER_TYPE, "v=0", Level::P2p);
        assert_eq!(payload, json!({"type": "rtc_offer", "sdp": "v=0"}));
        let payload = rtc_signal_payload(RTC_ANSWER_TYPE, "v=0", Level::P2p);
        assert_eq!(payload, json!({"type": "rtc_answer", "sdp": "v=0"}));
    }

    #[test]
    fn l4_payload_is_tagged_with_turn_level() {
        let payload = rtc_signal_payload(RTC_OFFER_TYPE, "v=0", Level::Turn);
        assert_eq!(
            payload,
            json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"})
        );
        let payload = rtc_signal_payload(RTC_ANSWER_TYPE, "v=0", Level::Turn);
        assert_eq!(
            payload,
            json!({"type": "rtc_answer", "sdp": "v=0", "level": "turn"})
        );
    }

    #[test]
    fn rtc_signal_matching_respects_peer_type_and_level() {
        let l2_offer = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
        let l4_offer = signal(
            "alice",
            json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
        );
        let l2_answer = signal("alice", json!({"type": "rtc_answer", "sdp": "v=0"}));
        assert!(is_rtc_signal(
            &l2_offer,
            "alice",
            RTC_OFFER_TYPE,
            Level::P2p
        ));
        assert!(!is_rtc_signal(&l2_offer, "bob", RTC_OFFER_TYPE, Level::P2p));
        assert!(!is_rtc_signal(
            &l2_offer,
            "alice",
            RTC_ANSWER_TYPE,
            Level::P2p
        ));
        assert!(!is_rtc_signal(
            &l2_offer,
            "alice",
            RTC_OFFER_TYPE,
            Level::Turn
        ));
        assert!(is_rtc_signal(
            &l4_offer,
            "alice",
            RTC_OFFER_TYPE,
            Level::Turn
        ));
        assert!(!is_rtc_signal(
            &l4_offer,
            "alice",
            RTC_OFFER_TYPE,
            Level::P2p
        ));
        assert!(is_rtc_signal(
            &l2_answer,
            "alice",
            RTC_ANSWER_TYPE,
            Level::P2p
        ));
        assert!(!is_rtc_signal(
            &l2_answer,
            "alice",
            RTC_ANSWER_TYPE,
            Level::Turn
        ));
    }

    #[test]
    fn unrelated_signals_do_not_match_rtc_predicates() {
        let relay_token = signal("alice", json!({"type": "relay_token", "token": "abc"}));
        let chat = signal("alice", json!({"kind": "chat", "text": "hi"}));
        let not_object = signal("alice", json!("rtc_offer"));
        for candidate in [&relay_token, &chat, &not_object] {
            assert!(!is_rtc_signal(
                candidate,
                "alice",
                RTC_OFFER_TYPE,
                Level::P2p
            ));
            assert!(!is_rtc_signal(
                candidate,
                "alice",
                RTC_ANSWER_TYPE,
                Level::Turn
            ));
        }
    }

    #[test]
    fn sdp_extraction_requires_a_string_sdp() {
        let good = signal(
            "alice",
            json!({"type": "rtc_offer", "sdp": "v=0\r\na=ice-ufrag:AbCd1234\r\n"}),
        );
        assert_eq!(
            sdp_from_signal(&good).unwrap(),
            "v=0\r\na=ice-ufrag:AbCd1234\r\n"
        );

        let missing = signal("alice", json!({"type": "rtc_offer"}));
        assert!(matches!(
            sdp_from_signal(&missing),
            Err(FlowError::Protocol(_))
        ));
        let wrong_type = signal("alice", json!({"type": "rtc_offer", "sdp": 42}));
        assert!(matches!(
            sdp_from_signal(&wrong_type),
            Err(FlowError::Protocol(_))
        ));
    }

    #[test]
    fn incoming_classification_only_accepts_offers_and_relay_tokens() {
        let l2 = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
        let l4 = signal(
            "alice",
            json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
        );
        let relay = signal("alice", json!({"type": "relay_token", "token": "tok"}));

        assert_eq!(classify_incoming(&l2), Some(IncomingKind::Rtc(Level::P2p)));
        assert_eq!(classify_incoming(&l4), Some(IncomingKind::Rtc(Level::Turn)));
        assert_eq!(
            classify_incoming(&relay),
            Some(IncomingKind::Relay("tok".to_string()))
        );

        let answer = signal("alice", json!({"type": "rtc_answer", "sdp": "v=0"}));
        let chat = signal("alice", json!({"kind": "chat", "text": "hi"}));
        let bogus_level = signal(
            "alice",
            json!({"type": "rtc_offer", "sdp": "v=0", "level": "webrtc"}),
        );
        let no_sdp = signal("alice", json!({"type": "rtc_offer"}));
        let bad_sdp = signal("alice", json!({"type": "rtc_offer", "sdp": 42}));
        let empty_token = signal("alice", json!({"type": "relay_token", "token": " "}));
        let not_object = signal("alice", json!("rtc_offer"));
        for candidate in [
            &answer,
            &chat,
            &bogus_level,
            &no_sdp,
            &bad_sdp,
            &empty_token,
            &not_object,
        ] {
            assert_eq!(classify_incoming(candidate), None, "{candidate:?}");
        }
    }

    #[test]
    fn incoming_candidates_follow_the_connect_plan() {
        let l2 = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
        let l4 = signal(
            "alice",
            json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
        );
        let relay = signal("alice", json!({"type": "relay_token", "token": "tok"}));

        let all = [Level::LanDirect, Level::P2p, Level::TcpRelay, Level::Turn];
        assert!(is_incoming_candidate(&l2, &all));
        assert!(is_incoming_candidate(&l4, &all));
        assert!(is_incoming_candidate(&relay, &all));

        let l2_only = [Level::P2p];
        assert!(is_incoming_candidate(&l2, &l2_only));
        assert!(!is_incoming_candidate(&l4, &l2_only));
        assert!(!is_incoming_candidate(&relay, &l2_only));

        let l3_only = [Level::TcpRelay];
        assert!(!is_incoming_candidate(&l2, &l3_only));
        assert!(is_incoming_candidate(&relay, &l3_only));

        let l4_only = [Level::Turn];
        assert!(!is_incoming_candidate(&l2, &l4_only));
        assert!(is_incoming_candidate(&l4, &l4_only));

        let l1_only = [Level::LanDirect];
        assert!(!is_incoming_candidate(&l2, &l1_only));
        assert!(!is_incoming_candidate(&l4, &l1_only));
        assert!(!is_incoming_candidate(&relay, &l1_only));
    }

    #[test]
    fn lan_candidate_control_signals_are_not_incoming_connection_candidates() {
        let request = signal("alice", json!({"type": "lan_candidate_request"}));
        let candidate = signal(
            "alice",
            json!({"type": "lan_candidate", "ips": ["192.168.1.20"], "port": 9587}),
        );
        let all = [Level::LanDirect, Level::P2p, Level::TcpRelay, Level::Turn];
        for signal in [&request, &candidate] {
            assert_eq!(classify_incoming(signal), None, "{signal:?}");
            assert!(!is_incoming_candidate(signal, &all), "{signal:?}");
        }
        assert!(is_lan_candidate_request(&request.data));
        assert!(!is_lan_candidate_request(&candidate.data));
        assert!(LanCandidate::parse(&candidate.data).is_some());
        assert!(LanCandidate::parse(&request.data).is_none());
    }
}
