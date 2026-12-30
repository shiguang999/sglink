// SPDX-License-Identifier: AGPL-3.0-or-later
//! L1 局域网直连：经信令交换 LAN 候选并并行拨号（先成功者胜）。

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sglink_connect::Level;
use sglink_link::LinkError;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::config::ResolvedFlowConfig;
use crate::connection::Connection;
use crate::error::FlowError;
use crate::lan::{LAN_CANDIDATE_REQUEST_TYPE, LanCandidate};

use super::types::{LAN_CLIENT_NAME, Shared};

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
pub(super) async fn establish_lan(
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
