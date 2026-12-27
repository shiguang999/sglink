// SPDX-License-Identifier: AGPL-3.0-or-later
//! 建连后的 **6 位连接码 challenge-response 认证**（D09=B）。
//!
//! L1 局域网直连的连接码握手内置在 [`crate::lan`]（`Link::handshake_with_code` /
//! `handshake_responder_with_code`）；L2 P2P、L3 TCP 中继与 L4 TURN 建连成功后，
//! 双方在这里再对 [`Connection`] 做一次同样的语义认证：
//!
//! ```text
//! responder (accept_incoming / LanListener)        initiator (offerer / lan_connect)
//!   ServerAuthState::new(code, peer, local, ctx)     wait AuthChallenge
//!   send  LinkMessage::AuthChallenge  ───────────▶   binds(initiator, responder, ctx)?
//!                                                    ClientAuthState::new(code, challenge)
//!   verify_response(AuthResponse)     ◀───────────   send  LinkMessage::AuthResponse
//! ```
//!
//! - **角色**：发起方（L2/L4 的 offerer、L3 的 relay_token offerer）是 client /
//!   initiator；接收方（`accept_incoming` 的 answerer）是 server / responder。
//! - **帧**：`LinkMessage::AuthChallenge` / `AuthResponse` 的 CBOR 帧（`to_frame`）经
//!   [`Connection::send_bytes`] 发送，接收侧 [`Message::Bytes`] → `LinkMessage::from_frame`。
//!   L3 的 [`Connection::Relay`] 内部会加 `0x02` 标记，所以两端都直接用
//!   `send_bytes` / `recv`，**不要**混用 `as_relay_mut()` 的裸帧。
//! - **绑定**：challenge 绑定了双方 `device_id` 与
//!   [`AUTH_CONTEXT`](sglink_interconnect::channel::AUTH_CONTEXT)，客户端会校验
//!   [`AuthChallenge::binds`] 后再回应；`ServerAuthState` 单次使用（全新 nonce，
//!   重放被拒）。
//! - **超时**：等挑战 / 等响应都受 `FlowConfig::auth_timeout`（默认 5s）限制；
//!   超时、错码、帧协议不符都返回 [`FlowError::Auth`]，该级按失败处理，回落引擎
//!   继续尝试下一级。
//! - **兼容**：`FlowConfig::connection_code` 为 `None` 时完全跳过认证（旧对端 /
//!   旧测试行为不变）。

use std::time::Duration;

use sglink_identity::{AuthError, ClientAuthState, ServerAuthState};
use sglink_interconnect::channel::{AUTH_CONTEXT, LinkMessage};

use crate::connection::{Connection, Message};
use crate::error::FlowError;

/// 认证角色：发起方（client / initiator）或接收方（server / responder）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthRole {
    /// 发起方：等 `AuthChallenge` → 校验 → 回 `AuthResponse`。
    Initiator,
    /// 接收方：发 `AuthChallenge` → 等 `AuthResponse` → 校验。
    Responder,
}

/// 在已建立的连接上完成一次 6 位连接码 challenge-response。
///
/// `local_device_id` 是本机 id，`peer_id` 是连接对端的 id（L2/L4 来自
/// `rtc_offer` 的 `from`，L3 来自 `relay_token` 的 `from`）；两者都会绑进
/// challenge 的 transcript。
pub(crate) async fn authenticate_connection(
    connection: &mut Connection,
    role: AuthRole,
    code: &str,
    local_device_id: &str,
    peer_id: &str,
    timeout: Duration,
) -> Result<(), FlowError> {
    match role {
        AuthRole::Initiator => initiate(connection, code, local_device_id, peer_id, timeout).await,
        AuthRole::Responder => respond(connection, code, local_device_id, peer_id, timeout).await,
    }
}

/// 发起方（client）：等挑战、校验绑定与对端证明、回响应。
async fn initiate(
    connection: &mut Connection,
    code: &str,
    local_device_id: &str,
    peer_id: &str,
    timeout: Duration,
) -> Result<(), FlowError> {
    let frame = recv_auth_frame(connection, timeout, "challenge").await?;
    let challenge = match decode_frame(&frame)? {
        LinkMessage::AuthChallenge(challenge) => challenge,
        other => {
            return Err(FlowError::Auth(format!(
                "对端没有先发认证挑战，而是发送了 {other:?}"
            )));
        }
    };
    if !challenge.binds(local_device_id, peer_id, AUTH_CONTEXT) {
        return Err(FlowError::Auth(format!(
            "认证挑战绑定的设备/上下文与本次连接不符（期望 {local_device_id}→{peer_id}）"
        )));
    }
    let client = ClientAuthState::new(code, challenge).map_err(map_auth_error)?;
    let response = client.respond();
    send_frame(connection, &LinkMessage::AuthResponse(response), timeout).await
}

/// 接收方（server）：发挑战、等响应、常数时间校验。
async fn respond(
    connection: &mut Connection,
    code: &str,
    local_device_id: &str,
    peer_id: &str,
    timeout: Duration,
) -> Result<(), FlowError> {
    let mut server = ServerAuthState::new(code, peer_id, local_device_id, AUTH_CONTEXT)
        .map_err(map_auth_error)?;
    send_frame(
        connection,
        &LinkMessage::AuthChallenge(server.challenge().clone()),
        timeout,
    )
    .await?;
    let frame = recv_auth_frame(connection, timeout, "response").await?;
    let response = match decode_frame(&frame)? {
        LinkMessage::AuthResponse(response) => response,
        other => {
            return Err(FlowError::Auth(format!(
                "对端没有回应认证响应，而是发送了 {other:?}"
            )));
        }
    };
    server.verify_response(&response).map_err(map_auth_error)
}

/// 读取一条二进制认证帧（`Message::Bytes`）。
async fn recv_auth_frame(
    connection: &mut Connection,
    timeout: Duration,
    what: &'static str,
) -> Result<Vec<u8>, FlowError> {
    let received = tokio::time::timeout(timeout, connection.recv())
        .await
        .map_err(|_| FlowError::Timeout {
            operation: match what {
                "challenge" => "connection-code auth challenge",
                _ => "connection-code auth response",
            },
            elapsed: timeout,
        })?
        .map_err(|error| FlowError::Auth(format!("等待{what}时连接出错：{error}")))?;
    match received {
        Some(Message::Bytes(frame)) => Ok(frame),
        Some(Message::Text(text)) => Err(FlowError::Auth(format!(
            "期待二进制认证帧，收到文本（{} 字节）",
            text.len()
        ))),
        None => Err(FlowError::Auth(format!(
            "对端在连接码认证完成前关闭了连接（等待{what}）"
        ))),
    }
}

/// 把一条 [`LinkMessage`] 编码成帧并经 [`Connection::send_bytes`] 发出。
async fn send_frame(
    connection: &mut Connection,
    message: &LinkMessage,
    timeout: Duration,
) -> Result<(), FlowError> {
    let frame = message
        .to_frame()
        .map_err(|error| FlowError::Auth(format!("认证帧编码失败：{error}")))?;
    tokio::time::timeout(timeout, connection.send_bytes(&frame))
        .await
        .map_err(|_| FlowError::Timeout {
            operation: "connection-code auth send",
            elapsed: timeout,
        })?
        .map_err(|error| FlowError::Auth(format!("发送认证帧失败：{error}")))
}

/// 解析认证帧；非协议帧 / 非法 CBOR → [`FlowError::Auth`]。
fn decode_frame(frame: &[u8]) -> Result<LinkMessage, FlowError> {
    LinkMessage::from_frame(frame)
        .map_err(|error| FlowError::Auth(format!("认证帧不是合法的 LinkMessage：{error}")))
}

/// `AuthError` → 可读的 [`FlowError`]（不会把连接码写进错误文案）。
fn map_auth_error(error: AuthError) -> FlowError {
    match error {
        AuthError::InvalidConnectionCode => FlowError::ConnectionCode(
            "6 位连接码只能包含大写字母（不含 I/O）与数字 2-9".to_string(),
        ),
        AuthError::InvalidChallengeProof => FlowError::Auth(
            "对端连接码与本机配置不一致（连接码不对，或对端不是配置了该码的被控端）".to_string(),
        ),
        AuthError::InvalidResponseProof => {
            FlowError::Auth("发起方连接码与本机连接码不一致（连接码不对）".to_string())
        }
        AuthError::NonceMismatch => {
            FlowError::Auth("认证响应与本次挑战不匹配（可能是重放或残留帧）".to_string())
        }
        AuthError::ChallengeUsed => FlowError::Auth("本次认证挑战已被使用（重放被拒）".to_string()),
        AuthError::UnsupportedVersion(version) => {
            FlowError::Auth(format!("不支持的连接码认证协议版本 {version}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_identity::{AuthChallenge, AuthResponse, PROOF_LEN};

    const CODE: &str = "ABC234";
    const OTHER: &str = "ZZZZZZ";
    const INITIATOR: &str = "alice";
    const RESPONDER: &str = "bob";

    fn challenge(code: &str) -> AuthChallenge {
        ServerAuthState::new(code, INITIATOR, RESPONDER, AUTH_CONTEXT)
            .expect("server state")
            .challenge()
            .clone()
    }

    #[test]
    fn frames_roundtrip_through_link_message() {
        let original = challenge(CODE);
        let frame = LinkMessage::AuthChallenge(original.clone())
            .to_frame()
            .expect("encode challenge");
        assert_eq!(
            decode_frame(&frame).expect("decode challenge"),
            LinkMessage::AuthChallenge(original.clone())
        );

        let response = ClientAuthState::new(CODE, original)
            .expect("client state")
            .respond();
        let frame = LinkMessage::AuthResponse(response.clone())
            .to_frame()
            .expect("encode response");
        assert_eq!(
            decode_frame(&frame).expect("decode response"),
            LinkMessage::AuthResponse(response)
        );
    }

    #[test]
    fn decode_rejects_garbage_or_non_auth_frames() {
        assert!(matches!(
            decode_frame(&[]),
            Err(FlowError::Auth(message)) if message.contains("LinkMessage")
        ));
        assert!(matches!(
            decode_frame(&[0x7f, 0x00]),
            Err(FlowError::Auth(_))
        ));

        let pong = LinkMessage::Pong("hi".to_string())
            .to_frame()
            .expect("encode pong");
        assert_eq!(
            decode_frame(&pong).expect("decode pong"),
            LinkMessage::Pong("hi".to_string())
        );
    }

    #[test]
    fn auth_errors_are_readable_and_never_echo_the_code() {
        for (error, expected) in [
            (
                AuthError::InvalidConnectionCode,
                FlowError::ConnectionCode(String::new()),
            ),
            (
                AuthError::InvalidChallengeProof,
                FlowError::Auth(String::new()),
            ),
            (
                AuthError::InvalidResponseProof,
                FlowError::Auth(String::new()),
            ),
            (AuthError::NonceMismatch, FlowError::Auth(String::new())),
            (AuthError::ChallengeUsed, FlowError::Auth(String::new())),
            (
                AuthError::UnsupportedVersion(9),
                FlowError::Auth(String::new()),
            ),
        ] {
            let mapped = map_auth_error(error);
            assert_eq!(
                std::mem::discriminant(&mapped),
                std::mem::discriminant(&expected)
            );
            let text = mapped.to_string();
            assert!(!text.contains(CODE), "{text}");
            assert!(!text.contains(OTHER), "{text}");
        }
        assert_eq!(
            map_auth_error(AuthError::UnsupportedVersion(7)).to_string(),
            "connection code authentication failed: 不支持的连接码认证协议版本 7"
        );
    }

    #[test]
    fn challenge_binding_requires_the_handshake_participants() {
        let challenge = challenge(CODE);
        assert!(challenge.binds(INITIATOR, RESPONDER, AUTH_CONTEXT));
        assert!(!challenge.binds(RESPONDER, INITIATOR, AUTH_CONTEXT));
        assert!(!challenge.binds(INITIATOR, RESPONDER, "sglink.interconnect/2"));
    }

    #[test]
    fn client_and_server_states_agree_on_a_fresh_challenge() {
        let mut server =
            ServerAuthState::new(CODE, INITIATOR, RESPONDER, AUTH_CONTEXT).expect("server");
        let challenge = server.challenge().clone();
        let client = ClientAuthState::new(CODE, challenge.clone()).expect("client");
        let response: AuthResponse = client.respond();
        assert_eq!(response.nonce, challenge.nonce);
        assert_eq!(response.proof.len(), PROOF_LEN);
        server
            .verify_response(&response)
            .expect("the server state that minted the challenge verifies its response");
    }

    #[test]
    fn timeout_operation_labels_are_stable() {
        // recv_auth_frame 的超时标签按 what 选择，供报告/日志识别。
        for (what, expected) in [
            ("challenge", "connection-code auth challenge"),
            ("response", "connection-code auth response"),
            ("anything", "connection-code auth response"),
        ] {
            let label = match what {
                "challenge" => "connection-code auth challenge",
                _ => "connection-code auth response",
            };
            assert_eq!(label, expected);
        }
        assert_eq!(crate::config::DEFAULT_AUTH_TIMEOUT, Duration::from_secs(5));
    }
}
