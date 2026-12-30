// SPDX-License-Identifier: AGPL-3.0-or-later
//! flow 模块共享的常量与数据类型：`Shared` 状态、[`FlowClient`]、[`IncomingConnection`]
//! 以及入站候选 / 角色等内部枚举。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use sglink_connect::{ConnectReport, Level};
use sglink_link::{RelayClient, Signal, SignalClient};
use tokio::sync::Mutex;

use crate::config::ResolvedFlowConfig;
use crate::connection::Connection;
use crate::error::FlowError;
use crate::http::TurnCredentials;

/// L2/L4 SDP offer 的 `signal.data.type`。
pub const RTC_OFFER_TYPE: &str = "rtc_offer";
/// L2/L4 SDP answer 的 `signal.data.type`。
pub const RTC_ANSWER_TYPE: &str = "rtc_answer";
/// L4（TURN）SDP 信令的 `signal.data.level` 取值；L2 不带 `level` 字段。
pub const RTC_TURN_LEVEL: &str = "turn";

/// L1 `lan_connect` 握手 `Hello` 里声明的设备名（仅展示用；认证绑定 device_id）。
pub(super) const LAN_CLIENT_NAME: &str = "SgLink";

/// `accept_incoming` 每轮读取信令时持锁等待的上限。
///
/// 为了在「尝试当前候选」的同时继续接收下一条候选，读信令不能长期占住
/// `Shared::signal` 的互斥锁：在途的 RTC 尝试还要拿这把锁回发 `rtc_answer`。
/// 按这个时间片释放锁重试；信令读取是取消安全的（mpsc 接收不会丢消息）。
pub(super) const SIGNAL_READ_SLICE: Duration = Duration::from_millis(20);

/// 一次带时间上限的信令读取结果（尚未按入站候选过滤）。
pub(super) enum SignalPoll {
    /// 收到一条信令（任意类型，由调用方分类 / 缓存）。
    Signal(Signal),
    /// 时间片内没有信令（连接未关闭）。
    Idle,
    /// 信令连接已关闭。
    Closed,
}

/// `connect_peer` 期间共享给回落探针的状态。
#[derive(Debug)]
pub(super) struct Shared {
    pub(super) device_id: String,
    pub(super) signal: Mutex<SignalClient>,
    /// 等待某类 RTC 信令时暂存的其它信令（按到达顺序）。
    pub(super) backlog: Mutex<VecDeque<Signal>>,
    /// 某一级成功建立后放入连接句柄，由 `connect_peer` 取走。
    pub(super) slot: Mutex<Option<Connection>>,
    /// 最近一次 L4 取到的 TURN 凭据（可观测性 / 测试）。
    pub(super) last_turn_credentials: Mutex<Option<TurnCredentials>>,
    /// 最近一次 L3 `auto` 从 mxpyrd 回退 legacy 时，mxpyrd 的失败原因（可观测性 / 测试）。
    pub(super) relay_fallback: Mutex<Option<String>>,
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
pub(super) enum IncomingKind {
    /// L2（无 `level`）或 L4（`level:"turn"`）的 SDP offer。
    Rtc(Level),
    /// L3：对端发来的 `relay_token`（[`RelayTokenOffer`]）。
    Relay(String),
}

/// `accept_incoming` 里单个候选的并发尝试结果。
pub(super) struct IncomingAttemptOutcome {
    /// 候选到达序号（越大越晚）；全部失败时用它决定「最后一次失败原因」。
    pub(super) index: u64,
    /// 发起该候选的远端 `device_id`。
    pub(super) peer_id: String,
    pub(super) result: Result<Connection, FlowError>,
    /// 该次尝试里 L3 是否发生 mxpyrd → legacy 回退（成功时写入 `last_relay_fallback`）。
    pub(super) relay_fallback: Option<String>,
}

/// `connect_peer*` 的 offerer / answerer 角色选择方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoleMode {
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
    pub(super) shared: Arc<Shared>,
    pub(super) relay: RelayClient,
    pub(super) config: ResolvedFlowConfig,
    pub(super) last_report: Option<ConnectReport>,
    /// `Some` = 最近一次 L3 自动回退时为 mxpyrd 记录的失败原因（见
    /// [`FlowClient::last_relay_fallback`]）。
    pub(super) last_relay_fallback: Option<String>,
}
