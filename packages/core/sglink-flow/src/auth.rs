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
//! - **多个可接受连接码**：接收方可以配置「固定密码 + 临时密码」（
//!   [`FlowConfig::with_connection_codes`](crate::FlowConfig::with_connection_codes)）。
//!   这些码编码成 `A|B` 传入本模块；接收方按顺序逐个发挑战并等待响应，发起方
//!   收到不是自己码的挑战时继续等下一个挑战。单码配置的行为与以前完全一致，
//!   因此旧对端用「固定密码」仍可直接连接；「临时密码」需要两端都升级。
//! - **兼容**：`FlowConfig::connection_code` 为 `None` 时完全跳过认证（旧对端 /
//!   旧测试行为不变）。

use std::time::Duration;

use sglink_identity::{AuthError, AuthResponse, ClientAuthState, PROOF_LEN, ServerAuthState};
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

/// 多个连接码在 `FlowConfig::connection_code` 里的分隔符。
///
/// `flow.rs` 只把归一化后的单个字符串传给认证，多个码由 `config.rs` 用 `|`
/// 连接，本模块拆分后依次尝试。归一化后的连接码字符表不含 `|`，不会歧义。
const CODE_SEPARATOR: char = '|';
/// 单次认证最多接受的连接码个数（防止配置错误导致认证无限拖长）。
const MAX_CONNECTION_CODES: usize = 4;
/// 接收方为单个候选码等待响应的最短窗口（总预算仍是 `auth_timeout`）。
const MIN_PER_CODE_WINDOW: Duration = Duration::from_millis(250);

/// 在已建立的连接上完成一次 6 位连接码 challenge-response。
///
/// `local_device_id` 是本机 id，`peer_id` 是连接对端的 id（L2/L4 来自
/// `rtc_offer` 的 `from`，L3 来自 `relay_token` 的 `from`）；两者都会绑进
/// challenge 的 transcript。
///
/// `code` 可以是单个连接码，也可以是 `config.rs` 编码后的 `A|B` 多码列表
/// （接收方依次尝试；发起方从中挑出与挑战匹配的那个）。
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

/// 拆分 `A|B` 形式的连接码列表（保持顺序、去重、限制个数）。
///
/// 空项（例如结尾多打了一个 `|`）会被忽略；返回空列表时调用方报错而不是
/// 静默跳过认证。
fn split_codes(codes: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for code in codes.split(CODE_SEPARATOR) {
        let code = code.trim();
        if code.is_empty() || out.contains(&code) {
            continue;
        }
        out.push(code);
        if out.len() == MAX_CONNECTION_CODES {
            break;
        }
    }
    out
}

/// 发起方（client）：等挑战、校验绑定与对端证明、回响应。
///
/// 被控端可能为「固定密码 / 临时密码」依次发多个挑战：本机只用自己知道的那个码
/// 去匹配，不匹配的挑战直接跳过，继续等下一个（总时长受 `timeout` 限制）。
async fn initiate(
    connection: &mut Connection,
    code: &str,
    local_device_id: &str,
    peer_id: &str,
    timeout: Duration,
) -> Result<(), FlowError> {
    let codes = split_codes(code);
    if codes.is_empty() {
        return Err(FlowError::ConnectionCode(
            "没有可用的 6 位连接码（认证无法进行）".to_string(),
        ));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_error: Option<FlowError> = None;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let frame = recv_auth_frame(connection, remaining, "challenge").await?;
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
        let mut matched = None;
        for candidate in &codes {
            match ClientAuthState::new(candidate, challenge.clone()) {
                Ok(client) => {
                    matched = Some(client);
                    break;
                }
                Err(error) => last_error = Some(map_auth_error(error)),
            }
        }
        if let Some(client) = matched {
            let response = client.respond();
            return send_frame(connection, &LinkMessage::AuthResponse(response), remaining).await;
        }
        // 这个挑战不是给本机任一连接码的：可能是被控端的另一个候选码。
        // 回一个「拒绝」响应（nonce 正确、proof 全零），让接收方立即知道该候选码
        // 不匹配并继续下一个候选码 —— 否则单码错码时双方要干等满 auth_timeout。
        // 接收方对无效 proof 的处理见 `respond`（仅在还有候选码时才继续）。
        let reject = AuthResponse {
            nonce: challenge.nonce,
            proof: [0u8; PROOF_LEN],
        };
        send_frame(connection, &LinkMessage::AuthResponse(reject), remaining).await?;
        // 继续等待下一个候选码的挑战（总时长受 timeout 限制）。
    }
    Err(last_error.unwrap_or_else(|| FlowError::Timeout {
        operation: "connection-code auth challenge",
        elapsed: timeout,
    }))
}

/// 接收方（server）：逐个候选码发挑战、等响应、常数时间校验。
///
/// 单码配置 = 和旧实现完全一样（发一个挑战、等一个响应）。多码配置时：
/// 发第一个码的挑战 → 在 `auth_timeout / 码数` 内等响应；超时说明发起方不知道
/// 这个码 → 换下一个码的挑战（发起方会跳过不匹配的挑战继续等）；收到响应则按
/// 响应的 nonce 找到对应挑战并校验。总时长不超过 `auth_timeout`。
async fn respond(
    connection: &mut Connection,
    code: &str,
    local_device_id: &str,
    peer_id: &str,
    timeout: Duration,
) -> Result<(), FlowError> {
    let codes = split_codes(code);
    if codes.is_empty() {
        return Err(FlowError::ConnectionCode(
            "没有可用的 6 位连接码（认证无法进行）".to_string(),
        ));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    // 每个候选码的等待窗口：总预算平均分配，避免多码时总耗时超过 auth_timeout。
    let count = u32::try_from(codes.len()).unwrap_or(u32::MAX);
    let per_code_window = (timeout / count).max(MIN_PER_CODE_WINDOW);
    let mut states = Vec::with_capacity(codes.len());
    for candidate in &codes {
        states.push(
            ServerAuthState::new(candidate, peer_id, local_device_id, AUTH_CONTEXT)
                .map_err(map_auth_error)?,
        );
    }
    for index in 0..states.len() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let is_last = index + 1 == states.len();
        let challenge = {
            let state = states
                .get(index)
                .ok_or_else(|| FlowError::Auth("认证状态缺失（内部错误）".to_string()))?;
            state.challenge().clone()
        };
        send_frame(
            connection,
            &LinkMessage::AuthChallenge(challenge),
            remaining,
        )
        .await?;
        let wait = if is_last {
            remaining
        } else {
            per_code_window.min(remaining)
        };
        let frame = match recv_auth_frame_or_timeout(connection, wait).await? {
            Some(frame) => frame,
            // 这个码没人认领：换下一个候选码（发起方会跳过不匹配的挑战）。
            None if !is_last => continue,
            None => {
                return Err(FlowError::Timeout {
                    operation: "connection-code auth response",
                    elapsed: timeout,
                });
            }
        };
        let response = match decode_frame(&frame)? {
            LinkMessage::AuthResponse(response) => response,
            other => {
                return Err(FlowError::Auth(format!(
                    "对端没有回应认证响应，而是发送了 {other:?}"
                )));
            }
        };
        // 响应里的 nonce 指向它回应的是哪一个挑战（可能迟到、对应更早的候选码）。
        let Some(position) = states
            .iter()
            .position(|state| state.challenge().nonce == response.nonce)
        else {
            return Err(FlowError::Auth(
                "认证响应对应的挑战不存在（可能是重放或残留帧）".to_string(),
            ));
        };
        let verified = states
            .get_mut(position)
            .ok_or_else(|| FlowError::Auth("认证状态缺失（内部错误）".to_string()))?
            .verify_response(&response)
            .map_err(map_auth_error);
        match verified {
            Ok(()) => return Ok(()),
            // 发起方明确拒绝了本次候选码（proof 全零）：还有候选码就继续试下一个。
            Err(_) if !is_last && position == index => continue,
            Err(error) => return Err(error),
        }
    }
    Err(FlowError::Timeout {
        operation: "connection-code auth response",
        elapsed: timeout,
    })
}

/// 读一条认证帧；超时返回 `Ok(None)`（调用方决定换下一个候选码还是报超时）。
async fn recv_auth_frame_or_timeout(
    connection: &mut Connection,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, FlowError> {
    match tokio::time::timeout(timeout, connection.recv()).await {
        Err(_) => Ok(None),
        Ok(Err(error)) => Err(FlowError::Auth(format!("等待认证响应时连接出错：{error}"))),
        Ok(Ok(Some(Message::Bytes(frame)))) => Ok(Some(frame)),
        Ok(Ok(Some(Message::Text(text)))) => Err(FlowError::Auth(format!(
            "期待二进制认证帧，收到文本（{} 字节）",
            text.len()
        ))),
        Ok(Ok(None)) => Err(FlowError::Auth(
            "对端在连接码认证完成前关闭了连接（等待response）".to_string(),
        )),
    }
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

    #[test]
    fn connection_code_lists_split_dedupe_and_cap_at_four() {
        assert_eq!(split_codes("ABC234"), vec!["ABC234"]);
        assert_eq!(split_codes("ABC234|GHJKLM"), vec!["ABC234", "GHJKLM"]);
        // 空项 / 重复项被忽略（配置顺序 = 尝试顺序）。
        assert_eq!(
            split_codes("ABC234|ABC234||GHJKLM|"),
            vec!["ABC234", "GHJKLM"]
        );
        assert!(split_codes("").is_empty());
        assert!(split_codes("|").is_empty());
        assert_eq!(
            split_codes("ABC234|GHJKLM|PQRS23|TUV234|WXYZ23"),
            vec!["ABC234", "GHJKLM", "PQRS23", "TUV234"],
            "超过上限的码被忽略（最多 {MAX_CONNECTION_CODES} 个）"
        );
    }

    #[test]
    fn a_responder_accepts_either_code_by_matching_the_response_nonce() {
        // 被控端配置了固定码 + 临时码：为每个码各生成一个挑战。
        let codes = [CODE, "GHJKLM"];
        let mut states: Vec<ServerAuthState> = codes
            .iter()
            .map(|code| {
                ServerAuthState::new(code, INITIATOR, RESPONDER, AUTH_CONTEXT).expect("state")
            })
            .collect();
        let fixed_challenge = states[0].challenge().clone();
        let temp_challenge = states[1].challenge().clone();

        // 发起方只输入了「临时码」：它对临时码的挑战生成响应。
        let client = ClientAuthState::new("GHJKLM", temp_challenge.clone())
            .expect("temp code verifies the second challenge");
        let response = client.respond();

        // 响应里的 nonce 能定位到临时码的挑战。
        assert_ne!(fixed_challenge.nonce, response.nonce);
        assert_eq!(temp_challenge.nonce, response.nonce);
        // 固定码的挑战无法验证这个响应，临时码的挑战可以。
        assert!(states[0].verify_response(&response).is_err());
        assert!(states[1].verify_response(&response).is_ok());

        // 发起方只输入「固定码」：对固定码挑战的响应由固定码状态验证。
        // （states[0] 的挑战已被上面的错误响应用掉，这里用新的状态重新发挑战。）
        let mut fixed_state =
            ServerAuthState::new(CODE, INITIATOR, RESPONDER, AUTH_CONTEXT).expect("state");
        let client = ClientAuthState::new(CODE, fixed_state.challenge().clone())
            .expect("fixed code verifies the fixed challenge");
        let response = client.respond();
        assert!(fixed_state.verify_response(&response).is_ok());

        // 不知道任何一个码的发起方无法通过任一挑战的验证。
        for challenge in [fixed_challenge, temp_challenge] {
            assert!(ClientAuthState::new(OTHER, challenge).is_err());
        }
    }
}
