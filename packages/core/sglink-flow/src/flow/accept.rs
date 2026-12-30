// SPDX-License-Identifier: AGPL-3.0-or-later
//! 被动接收入站连接：`accept_incoming` 与并发候选应答（先成功者胜）。

use std::sync::Arc;
use std::time::Duration;

use sglink_connect::Level;
use sglink_link::{LinkError, RelayClient, Signal};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::auth::{AuthRole, authenticate_connection};
use crate::config::ResolvedFlowConfig;
use crate::connection::Connection;
use crate::error::FlowError;

use super::relay::{open_relay_with_token, relay_deadlines};
use super::rtc::establish_rtc;
use super::signals::classify_incoming;
use super::types::{
    FlowClient, IncomingAttemptOutcome, IncomingConnection, IncomingKind, RoleMode, Shared,
};

impl FlowClient {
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
