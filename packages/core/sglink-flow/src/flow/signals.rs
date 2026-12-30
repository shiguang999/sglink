// SPDX-License-Identifier: AGPL-3.0-or-later
//! flow 的信令层：`/ws` 信令读取与 backlog 暂存、LAN 候选交换、
//! RTC / 中继信令负载的构造与匹配、入站连接请求分类。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sglink_connect::Level;
use sglink_link::{LinkError, RelayTokenOffer, Signal};
use tokio::time::Instant;

use crate::config::ResolvedFlowConfig;
use crate::error::FlowError;
use crate::lan::{LanCandidate, is_lan_candidate_request};

use super::types::{
    IncomingKind, RTC_OFFER_TYPE, RTC_TURN_LEVEL, SIGNAL_READ_SLICE, Shared, SignalPoll,
};

impl Shared {
    /// 取下一条信令：先 flow backlog，再从 `SignalClient` 读。
    pub(super) async fn next_signal(&self) -> Result<Option<Signal>, LinkError> {
        if let Some(signal) = self.backlog.lock().await.pop_front() {
            return Ok(Some(signal));
        }
        self.signal.lock().await.recv_signal().await
    }

    /// 等待一条满足 `matches` 的信令；不匹配的信令进入 backlog，后续可再取出。
    pub(super) async fn wait_for_signal<F>(
        &self,
        mut matches: F,
    ) -> Result<Option<Signal>, LinkError>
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
    pub(super) async fn take_relay_token_offer(
        &self,
        peer_id: &str,
    ) -> Result<Option<String>, LinkError> {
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
    pub(super) async fn take_incoming_candidates(&self, plan: &[Level]) -> VecDeque<Signal> {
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
    pub(super) async fn wait_incoming_signal(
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
    pub(super) async fn next_incoming_signal(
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
    pub(super) async fn wait_lan_candidate(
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

/// 构造 `rtc_offer` / `rtc_answer` 的 `signal.data`。
///
/// L2 只含 `type` + `sdp`（约定）；L4 额外带 `"level":"turn"` 以区分同一对 type。
pub(super) fn rtc_signal_payload(kind: &str, sdp: &str, level: Level) -> Value {
    let mut payload = json!({ "type": kind, "sdp": sdp });
    if level == Level::Turn {
        payload["level"] = json!(RTC_TURN_LEVEL);
    }
    payload
}

/// 判断一条信令是否是指定层级、指定类型的 RTC SDP 信令（且来自 `peer_id`）。
pub(super) fn is_rtc_signal(signal: &Signal, peer_id: &str, kind: &str, level: Level) -> bool {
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
pub(super) fn classify_incoming(signal: &Signal) -> Option<IncomingKind> {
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
pub(super) fn is_incoming_candidate(signal: &Signal, plan: &[Level]) -> bool {
    match classify_incoming(signal) {
        Some(IncomingKind::Rtc(level)) => plan.contains(&level),
        Some(IncomingKind::Relay(_)) => plan.contains(&Level::TcpRelay),
        None => false,
    }
}

/// 取 `signal.data.sdp` 字符串。
pub(super) fn sdp_from_signal(signal: &Signal) -> Result<&str, FlowError> {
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
