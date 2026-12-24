// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`FlowClient`]：把 `/ws` 信令、四级回落引擎、WebRTC（L2/L4）与 TCP 中继（L3）
//! 串成一次 `connect_peer` 调用。
//!
//! # 信号协议（`signal.data` JSON）
//!
//! | 阶段 | 消息 | 方向 |
//! |---|---|---|
//! | L2 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>"}` | offerer → answerer |
//! | L2 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>"}` | answerer → offerer |
//! | L4 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>","level":"turn"}` | offerer → answerer |
//! | L4 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>","level":"turn"}` | answerer → offerer |
//! | L3 relay token | `{"type":"relay_token", ...}`（`RelayTokenOffer`，由 `pair_via_signal` 生成） | 字典序较小者 → 较大者 |
//!
//! - **offerer 由 `device_id` 字典序决定**（较小者 offer，与 `pair_via_signal` 一致），
//!   两端同时调用 `connect_peer` 不会撞车。
//! - L2 的消息**不带 `level` 字段**（与约定完全一致）；L4 复用同一对 `type`，但带
//!   `"level":"turn"`，避免 L2 失败后 L4 的 offer/answer 被仍在等 L2 信令的一端误收。
//! - L2/L4 等待 SDP 期间收到的其它信令（例如 L3 的 `relay_token`）不会被丢弃：
//!   进入 flow 级 backlog；进入 L3 时若已有对端的 `relay_token`，直接用它连 `/relay`，
//!   否则调用 [`pair_via_signal`]。
//! - SDP 信令不带 session id：一次成功的 `connect_peer` 之后重连是干净的；若上一次
//!   尝试失败并残留 `rtc_offer` / `rtc_answer`，下一次尝试可能先读到残留信令
//!   （answerer 会接受残留 offer 并等待超时，随后回落 L3/L4；L4 有 `level` 隔离）。
//!   需要严格隔离时请为每次尝试新建 `FlowClient`。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sglink_connect::{ConnectReport, Level, ProbeError, connect_with};
use sglink_link::{
    LinkError, RelayClient, RelayTokenOffer, Signal, SignalAck, SignalClient, pair_via_signal,
};
use sglink_rtc::{PeerEvent, RtcPeer};
use tokio::sync::Mutex;

use crate::config::{Endpoint, FlowConfig, ResolvedFlowConfig};
use crate::connection::{Connection, RtcConnection};
use crate::error::FlowError;
use crate::http::{TurnCredentials, fetch_turn_credentials};

/// L2/L4 SDP offer 的 `signal.data.type`。
pub const RTC_OFFER_TYPE: &str = "rtc_offer";
/// L2/L4 SDP answer 的 `signal.data.type`。
pub const RTC_ANSWER_TYPE: &str = "rtc_answer";
/// L4（TURN）SDP 信令的 `signal.data.level` 取值；L2 不带 `level` 字段。
pub const RTC_TURN_LEVEL: &str = "turn";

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
            }),
            relay,
            config,
            last_report: None,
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

    /// 信令服务器地址（规范化后的 `host:port`）。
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
    /// L1（未实现，直接失败）→ L2 WebRTC → L3 TCP 中继 → L4 TURN。
    ///
    /// 两端应**并发**调用（例如 `tokio::join!`）；角色（offerer / answerer）由
    /// `device_id` 字典序自动决定，与 `pair_via_signal` 一致。
    ///
    /// 成功后返回 [`Connection`]，其 [`Connection::level`] 即最终层级；最近一次
    /// 报告见 [`FlowClient::last_report`]。全部失败返回
    /// [`FlowError::ConnectFailed`]（内含完整报告）。
    ///
    /// 默认会先 `lookup(peer_id)`：对端不在线时快速返回 [`FlowError::PeerOffline`]，
    /// 不跑回落引擎（可用 [`FlowConfig::with_preflight_lookup`] 关闭）。
    pub async fn connect_peer(&mut self, peer_id: &str) -> Result<Connection, FlowError> {
        if peer_id.is_empty() {
            return Err(FlowError::Protocol("peer_id must not be empty".to_string()));
        }
        if peer_id == self.shared.device_id {
            return Err(FlowError::Protocol(
                "peer_id must differ from the local device_id".to_string(),
            ));
        }
        self.last_report = None;

        if self.config.flow.preflight_lookup {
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

        let shared = Arc::clone(&self.shared);
        let relay = self.relay.clone();
        let config = self.config.clone();
        let peer = peer_id.to_string();
        let probe = move |level: Level| {
            let shared = Arc::clone(&shared);
            let relay = relay.clone();
            let config = config.clone();
            let peer = peer.clone();
            async move { probe_level(level, shared, relay, config, peer).await }
        };
        let report = connect_with(&probe, &self.config.flow.connect).await;
        self.last_report = Some(report.clone());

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

/// 回落引擎的探针：尝试 `level`，成功时把连接句柄放进 `shared.slot`。
async fn probe_level(
    level: Level,
    shared: Arc<Shared>,
    relay: RelayClient,
    config: ResolvedFlowConfig,
    peer_id: String,
) -> Result<(), ProbeError> {
    let result = match level {
        Level::LanDirect => Err(FlowError::UnimplementedLevel(level)),
        Level::P2p => establish_rtc(&shared, &config, &peer_id, Level::P2p).await,
        Level::TcpRelay => establish_relay(&shared, &relay, &peer_id).await,
        Level::Turn => establish_rtc(&shared, &config, &peer_id, Level::Turn).await,
    };
    match result {
        Ok(connection) => {
            *shared.slot.lock().await = Some(connection);
            Ok(())
        }
        Err(error) => Err(ProbeError::new(error.to_string())),
    }
}

/// L2 / L4：建 `RtcPeer`、经信令交换 SDP、等 DataChannel 打开。
async fn establish_rtc(
    shared: &Shared,
    config: &ResolvedFlowConfig,
    peer_id: &str,
    level: Level,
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
    exchange_rtc(shared, guard.peer(), peer_id, level).await?;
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
    )
    .await?;
    *shared.last_turn_credentials.lock().await = Some(credentials.clone());
    Ok(credentials)
}

/// SDP offer/answer 交换 + 等待 DataChannel 打开。
async fn exchange_rtc(
    shared: &Shared,
    peer: &RtcPeer,
    peer_id: &str,
    level: Level,
) -> Result<(), FlowError> {
    if shared.device_id.as_str() < peer_id {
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
    } else {
        // answerer：等 offer → accept_offer → send answer
        let offer_signal = shared
            .wait_for_signal(|signal| is_rtc_signal(signal, peer_id, RTC_OFFER_TYPE, level))
            .await?
            .ok_or(FlowError::Link(LinkError::SignalClosed))?;
        let offer = sdp_from_signal(&offer_signal)?;
        let answer = peer.accept_offer(offer).await?;
        shared
            .signal
            .lock()
            .await
            .send_signal(peer_id, rtc_signal_payload(RTC_ANSWER_TYPE, &answer, level))
            .await?;
    }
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

/// L3：经信令交换 relay token 并连 `/relay`。
///
/// 如果等待 L2/L4 信令时已经把对端的 `relay_token` 暂存进 backlog，直接用它
/// （对端已经走了 `pair_via_signal` 的 offer 侧）；否则调用 `pair_via_signal`。
async fn establish_relay(
    shared: &Shared,
    relay: &RelayClient,
    peer_id: &str,
) -> Result<Connection, FlowError> {
    if let Some(token) = shared.take_relay_token_offer(peer_id).await? {
        let connection = relay.connect_with_token(&token).await?;
        return Ok(Connection::Relay(connection));
    }
    let mut signal = shared.signal.lock().await;
    let connection = pair_via_signal(&mut signal, relay, peer_id).await?;
    drop(signal);
    Ok(Connection::Relay(connection))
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
}
