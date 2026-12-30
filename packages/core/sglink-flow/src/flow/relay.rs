// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 TCP 中继：relay token 交换、mxpyrd 原生帧与旧 WS `/relay` 回退。

use std::time::Duration;

use sglink_connect::Level;
use sglink_link::{LinkError, RelayClient, RelayTokenOffer};
use tokio::time::Instant;

use crate::config::{RelayProto, ResolvedFlowConfig};
use crate::connection::Connection;
use crate::error::FlowError;
use crate::mxpyrd as mx;

use super::types::{RoleMode, Shared};

/// L3 的时间预算：整体 deadline 与 mxpyrd 子 deadline。
///
/// `total` = `ConnectConfig::timeout_for(Level::TcpRelay)`；留一点余量给外层包装与连接码
/// 认证。`auto` 时 mxpyrd 只用 `total` 的 3/5，剩下时间留给 legacy WS 回退；强制
/// `mxpyrd` 时用满 `total`。
pub(super) fn relay_deadlines(proto: RelayProto, total: Duration) -> (Instant, Instant) {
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
pub(super) async fn open_relay_with_token(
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
pub(super) async fn establish_relay(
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
