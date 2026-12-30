// SPDX-License-Identifier: AGPL-3.0-or-later
//! 主动连接：`connect_peer` / `connect_peer_as_offerer` 与四级回落探针。

use std::sync::Arc;

use sglink_connect::{Level, ProbeError, connect_with};
use sglink_link::{LinkError, RelayClient};

use crate::auth::{AuthRole, authenticate_connection};
use crate::config::ResolvedFlowConfig;
use crate::connection::Connection;
use crate::error::FlowError;

use super::lan::establish_lan;
use super::relay::establish_relay;
use super::rtc::establish_rtc;
use super::types::{FlowClient, RoleMode, Shared};

impl FlowClient {
    /// 与 `peer_id` 建立连接：按
    /// [`FlowConfig::connect`](crate::config::FlowConfig::connect) 的计划依次尝试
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
    /// 不跑回落引擎（可用
    /// [`FlowConfig::with_preflight_lookup`](crate::config::FlowConfig::with_preflight_lookup)
    /// 关闭）。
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
