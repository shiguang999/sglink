// SPDX-License-Identifier: AGPL-3.0-or-later
//! L2/L4 WebRTC：`RtcPeer` 生命周期、SDP offer / answer 交换与 DataChannel 等待。

use sglink_connect::Level;
use sglink_link::{LinkError, Signal};
use sglink_rtc::{PeerEvent, RtcPeer};

use crate::config::ResolvedFlowConfig;
use crate::connection::{Connection, RtcConnection};
use crate::error::FlowError;
use crate::http::{TurnCredentials, fetch_turn_credentials};

use super::signals::{is_rtc_signal, rtc_signal_payload, sdp_from_signal};
use super::types::{RTC_ANSWER_TYPE, RTC_OFFER_TYPE, RoleMode, Shared};

/// L2 / L4：建 `RtcPeer`、经信令交换 SDP、等 DataChannel 打开。
///
/// `incoming_offer` 为 `Some` 时表示这是 `accept_incoming` 收到的入站 offer：强制以
/// answerer 角色直接应答该 offer（不再按 `device_id` 字典序选举）；为 `None` 时由
/// `role` 决定角色：`Auto` 按字典序选举（`connect_peer`），`Offerer` 强制 offerer
/// （`connect_peer_as_offerer`）。
pub(super) async fn establish_rtc(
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
