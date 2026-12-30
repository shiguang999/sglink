// SPDX-License-Identifier: AGPL-3.0-or-later
//! 连接码挑战-响应认证。
//!
//! 被控端显示的 6 位连接码被用作预共享密钥，
//! 用于认证握手的双方：
//!
//! 1. 应答方（[`ServerAuthState`]）生成一个新的 32 字节 nonce，并发送
//!    一个 [`AuthChallenge`]，其中包含该 nonce、双方设备 ID、握手
//!    `context`，以及应答方自己的证明（这样发起方可以验证
//!    应答方也知道连接码）。
//! 2. 发起方（[`ClientAuthState`]）验证该证明，并发送
//!    一个 [`AuthResponse`] 作答——对同一 transcript 的带密钥 BLAKE3
//!    证明，使用不同的角色标签。
//! 3. 应答方以常量时间验证响应证明。
//!
//! 证明是带密钥的 BLAKE3 哈希，其密钥由规范化后的
//! 连接码派生：
//!
//! ```text
//! key       = derive_key("sglink connection-code auth key v1", code)
//! responder = keyed_hash(key, transcript("responder", challenge fields))
//! initiator = keyed_hash(key, transcript("initiator", challenge fields))
//! ```
//!
//! transcript 为每个字段加上长度前缀，并绑定协议版本、
//! nonce、双方设备 ID 与握手上下文。不同的角色标签
//! 防止把应答方的证明反射成发起方的响应。
//!
//! 重放：一个 [`ServerAuthState`] 只能使用一次。任何响应（无论有效与否）
//! 都会消耗掉它的挑战，而每次新握手都会得到新的随机 nonce，
//! 因此从旧握手捕获的响应会被拒绝，报
//! [`AuthError::NonceMismatch`]。无状态的 [`verify_response`] 辅助函数
//! 只做密码学校验；需要防重放时
//! 请使用 [`ServerAuthState`]。
//!
//! 安全提示：32 字符字母表中的 6 个字符约有 30
//! 比特熵。从捕获的挑战或响应做离线猜测本质上是
//! 可能的；请在服务端应用中定期更换连接码，
//! 并对失败的握手做限流。

use std::fmt;

use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

/// 连接码的字符数。
pub const CONNECTION_CODE_LEN: usize = 6;

/// 连接码的字符表（32 个无歧义的大写字母和
/// 数字：不含 `0`、`O`、`1`、`I`）。
///
/// 与 `sglink-ui` 的 `identity_store::CODE_ALPHABET` 相同。
pub const CONNECTION_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// 随机挑战 nonce 的字节长度。
pub const NONCE_LEN: usize = 32;

/// 认证证明的字节长度。
pub const PROOF_LEN: usize = 32;

/// 当前连接码认证协议版本。
pub const AUTH_PROTOCOL_VERSION: u16 = 1;

/// 连接码密钥派生的域分隔。
const KEY_DERIVATION_CONTEXT: &str = "sglink connection-code auth key v1";

/// 证明 transcript 的域分隔。
const TRANSCRIPT_DOMAIN: &[u8] = b"sglink/connection-code-auth/v1";

/// 连接码挑战-响应认证的错误。
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    /// 提供的字符串不是有效的 6 位连接码。
    #[error("invalid connection code")]
    InvalidConnectionCode,
    /// 该挑战使用了我们不支持的认证协议版本。
    #[error("unsupported connection-code auth version {0}")]
    UnsupportedVersion(u16),
    /// 应答方的证明无效：连接码错误，或挑战被篡改。
    #[error("challenge proof is invalid")]
    InvalidChallengeProof,
    /// 发起方的响应证明无效。
    #[error("response proof is invalid")]
    InvalidResponseProof,
    /// 该响应没有应答此挑战（例如重放的旧响应）。
    #[error("response nonce does not match the challenge")]
    NonceMismatch,
    /// 此挑战已被使用过；请签发新挑战。
    #[error("challenge already used")]
    ChallengeUsed,
}

/// `code` 是否恰为 [`CONNECTION_CODE_ALPHABET`] 中的 6 个字符。
pub fn is_valid_connection_code(code: &str) -> bool {
    code.len() == CONNECTION_CODE_LEN
        && code
            .bytes()
            .all(|byte| CONNECTION_CODE_ALPHABET.contains(&byte))
}

/// 规范化用户输入的连接码（去除首尾空白、ASCII 转大写）并
/// 校验。规范连接码始终是 [`CONNECTION_CODE_ALPHABET`] 中的
/// 6 个大写字符。
pub fn normalize_connection_code(input: &str) -> Result<String, AuthError> {
    let normalized = input.trim().to_ascii_uppercase();
    if is_valid_connection_code(&normalized) {
        Ok(normalized)
    } else {
        Err(AuthError::InvalidConnectionCode)
    }
}

/// 生成一个新的随机 6 位连接码。
pub fn random_connection_code() -> String {
    let mut rng = rand::rng();
    (0..CONNECTION_CODE_LEN)
        .map(|_| {
            let index = rng.random_range(0..CONNECTION_CODE_ALPHABET.len());
            CONNECTION_CODE_ALPHABET[index] as char
        })
        .collect()
}

/// 比较两个字节串，不在首个不同字节处提前退出。
///
/// 长度检查只会泄漏长度，而这里的长度是公开的（所有证明
/// 都是 [`PROOF_LEN`] 字节）。除最终接受/拒绝的判定外，调用方
/// 不应将本函数用于依赖秘密的控制流。
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    // 让比较对优化器保持不透明，避免循环被短路
    // 或被折叠为提前退出的 memcmp。
    std::hint::black_box(difference) == 0
}

/// 应答方（持有/显示连接码的设备）发送的挑战。
///
/// 它携带应答方的证明，使发起方能在暴露自己的证明之前
/// 先认证应答方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthChallenge {
    /// 认证协议版本（[`AUTH_PROTOCOL_VERSION`]）。
    pub version: u16,
    /// 应答方选择的随机一次性 nonce。
    pub nonce: [u8; NONCE_LEN],
    /// 发起方的设备 ID，与它 hello 中携带的完全一致。
    pub initiator_device_id: String,
    /// 应答方的设备 ID，与它 hello 中携带的完全一致。
    pub responder_device_id: String,
    /// 握手上下文标签（如 `"sglink.interconnect/1"`）。
    pub context: String,
    /// 应答方知道连接码的证明。
    pub responder_proof: [u8; PROOF_LEN],
}

impl AuthChallenge {
    /// 此挑战是否绑定到预期的握手参与方
    /// 与上下文。
    ///
    /// 证明校验只能说明应答方知道连接码；调用方
    /// 还应检查本函数，以免为另一对设备或另一种传输签发的
    /// 挑战被接受进本次握手。
    pub fn binds(
        &self,
        initiator_device_id: &str,
        responder_device_id: &str,
        context: &str,
    ) -> bool {
        self.initiator_device_id == initiator_device_id
            && self.responder_device_id == responder_device_id
            && self.context == context
    }
}

/// 发起方对 [`AuthChallenge`] 的应答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResponse {
    /// 回显本响应所应答的挑战 nonce。
    pub nonce: [u8; NONCE_LEN],
    /// 发起方知道连接码的证明。
    pub proof: [u8; PROOF_LEN],
}

/// 由连接码派生的密钥。Drop 时清零，且绝不打印。
struct AuthKey([u8; 32]);

impl AuthKey {
    fn from_code(code: &str) -> Result<Self, AuthError> {
        let mut normalized = normalize_connection_code(code)?;
        let key = blake3::derive_key(KEY_DERIVATION_CONTEXT, normalized.as_bytes());
        normalized.zeroize();
        Ok(Self(key))
    }
}

impl Drop for AuthKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for AuthKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthKey(<redacted>)")
    }
}

/// 某个证明属于握手的哪一侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProofRole {
    Responder,
    Initiator,
}

impl ProofRole {
    fn label(self) -> &'static [u8] {
        match self {
            Self::Responder => b"responder",
            Self::Initiator => b"initiator",
        }
    }
}

/// 追加 `name || value`，使用无歧义的 32 位大端长度前缀。
fn push_field(out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    out.extend_from_slice(&(name.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value);
}

/// 绑定到证明里的规范 transcript。涵盖协议版本、nonce、
/// 双方设备 ID、上下文以及证明角色。
fn transcript(role: ProofRole, challenge: &AuthChallenge) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    push_field(&mut out, b"domain", TRANSCRIPT_DOMAIN);
    push_field(&mut out, b"role", role.label());
    push_field(&mut out, b"version", &challenge.version.to_be_bytes());
    push_field(&mut out, b"nonce", &challenge.nonce);
    push_field(
        &mut out,
        b"initiator",
        challenge.initiator_device_id.as_bytes(),
    );
    push_field(
        &mut out,
        b"responder",
        challenge.responder_device_id.as_bytes(),
    );
    push_field(&mut out, b"context", challenge.context.as_bytes());
    out
}

/// 为 `challenge` 按 `role` 计算带密钥的 BLAKE3 证明。
fn compute_proof(key: &AuthKey, role: ProofRole, challenge: &AuthChallenge) -> [u8; PROOF_LEN] {
    let mut hasher = blake3::Hasher::new_keyed(&key.0);
    hasher.update(&transcript(role, challenge));
    *hasher.finalize().as_bytes()
}

fn verify_challenge_with_key(key: &AuthKey, challenge: &AuthChallenge) -> Result<(), AuthError> {
    if challenge.version != AUTH_PROTOCOL_VERSION {
        return Err(AuthError::UnsupportedVersion(challenge.version));
    }
    let expected = compute_proof(key, ProofRole::Responder, challenge);
    if constant_time_eq(&expected, &challenge.responder_proof) {
        Ok(())
    } else {
        Err(AuthError::InvalidChallengeProof)
    }
}

fn verify_response_with_key(
    key: &AuthKey,
    challenge: &AuthChallenge,
    response: &AuthResponse,
) -> Result<(), AuthError> {
    if challenge.version != AUTH_PROTOCOL_VERSION {
        return Err(AuthError::UnsupportedVersion(challenge.version));
    }
    if response.nonce != challenge.nonce {
        return Err(AuthError::NonceMismatch);
    }
    let expected = compute_proof(key, ProofRole::Initiator, challenge);
    if constant_time_eq(&expected, &response.proof) {
        Ok(())
    } else {
        Err(AuthError::InvalidResponseProof)
    }
}

/// 验证挑战确实由知道 `connection_code` 的对端生成。
///
/// 发起方必须调用它（直接调用或经由 [`ClientAuthState`]）
/// 再发送自己的响应；它会检查版本，然后以常量时间
/// 校验应答方的证明。
pub fn verify_challenge(connection_code: &str, challenge: &AuthChallenge) -> Result<(), AuthError> {
    let key = AuthKey::from_code(connection_code)?;
    verify_challenge_with_key(&key, challenge)
}

/// 在验证应答方证明之后应答挑战。
///
/// 这是 [`ClientAuthState::new`] 加
/// [`ClientAuthState::respond`] 的无状态等价写法。
pub fn answer_challenge(
    connection_code: &str,
    challenge: &AuthChallenge,
) -> Result<AuthResponse, AuthError> {
    let key = AuthKey::from_code(connection_code)?;
    verify_challenge_with_key(&key, challenge)?;
    Ok(AuthResponse {
        nonce: challenge.nonce,
        proof: compute_proof(&key, ProofRole::Initiator, challenge),
    })
}

/// 用该响应所应答的挑战来验证发起方的响应。
///
/// 会检查应答方自己的证明、nonce 回显以及响应
/// 证明。它是**无状态**的，因此无法记住某个挑战是否
/// 已被应答过；单次使用且防重放的校验
/// 请用 [`ServerAuthState`]。
pub fn verify_response(
    connection_code: &str,
    challenge: &AuthChallenge,
    response: &AuthResponse,
) -> Result<(), AuthError> {
    let key = AuthKey::from_code(connection_code)?;
    verify_challenge_with_key(&key, challenge)?;
    verify_response_with_key(&key, challenge, response)
}

/// 应答方认证状态：一个挑战，最多一个响应。
///
/// ```
/// use sglink_identity::{ClientAuthState, ServerAuthState};
///
/// let mut server = ServerAuthState::new("ABCDEF", "pc", "phone", "demo/1").unwrap();
/// let client = ClientAuthState::new("ABCDEF", server.challenge().clone()).unwrap();
/// let response = client.respond();
/// server.verify_response(&response).unwrap();
/// ```
///
/// 连接码与派生密钥绝不会出现在 `Debug` 输出中。
pub struct ServerAuthState {
    key: AuthKey,
    challenge: AuthChallenge,
    used: bool,
}

impl fmt::Debug for ServerAuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAuthState")
            .field("challenge", &self.challenge)
            .field("used", &self.used)
            .finish_non_exhaustive()
    }
}

impl ServerAuthState {
    /// 为一次握手创建新挑战。
    ///
    /// - `connection_code`：6 位连接码（会去空白并转大写）。
    /// - `initiator_device_id`：发起方的设备 ID（通常来自它的 hello）。
    /// - `responder_device_id`：本应答方的设备 ID。
    /// - `context`：把证明绑定到握手上下文，例如每种传输/协议版本
    ///   一个常量。
    ///
    /// 每次调用都会抽取一个新的随机 32 字节 nonce。
    pub fn new(
        connection_code: &str,
        initiator_device_id: impl Into<String>,
        responder_device_id: impl Into<String>,
        context: impl Into<String>,
    ) -> Result<Self, AuthError> {
        let key = AuthKey::from_code(connection_code)?;
        let mut nonce = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce);
        let mut challenge = AuthChallenge {
            version: AUTH_PROTOCOL_VERSION,
            nonce,
            initiator_device_id: initiator_device_id.into(),
            responder_device_id: responder_device_id.into(),
            context: context.into(),
            responder_proof: [0u8; PROOF_LEN],
        };
        challenge.responder_proof = compute_proof(&key, ProofRole::Responder, &challenge);
        Ok(Self {
            key,
            challenge,
            used: false,
        })
    }

    /// 要发给发起方的挑战。
    pub fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    /// 是否已经尝试过响应（无论成功与否）。
    pub fn is_used(&self) -> bool {
        self.used
    }

    /// 验证发起方的响应。
    ///
    /// 单次使用：第一次调用就会消耗掉挑战，即使响应
    /// 无效，因此调用方必须创建新的 [`ServerAuthState`]（新
    /// nonce）才能接受下一次尝试。后续调用返回
    /// [`AuthError::ChallengeUsed`]，这也会拒绝重放
    /// 之前已被接受的响应。
    pub fn verify_response(&mut self, response: &AuthResponse) -> Result<(), AuthError> {
        if self.used {
            return Err(AuthError::ChallengeUsed);
        }
        self.used = true;
        verify_response_with_key(&self.key, &self.challenge, response)
    }
}

/// 发起方认证状态：验证挑战并作答。
///
/// 连接码与派生密钥绝不会出现在 `Debug` 输出中。
pub struct ClientAuthState {
    key: AuthKey,
    challenge: AuthChallenge,
}

impl fmt::Debug for ClientAuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientAuthState")
            .field("challenge", &self.challenge)
            .finish_non_exhaustive()
    }
}

impl ClientAuthState {
    /// 使用 `connection_code` 验证 `challenge`。
    ///
    /// 如果应答方不知道连接码，或挑战被篡改，则以
    /// [`AuthError::InvalidChallengeProof`] 失败；遇到未来的协议版本则报
    /// [`AuthError::UnsupportedVersion`]。
    ///
    /// 调用方还应使用 [`AuthChallenge::binds`] 检查
    /// 挑战中列出的设备 ID 与握手上下文是否符合预期。
    pub fn new(connection_code: &str, challenge: AuthChallenge) -> Result<Self, AuthError> {
        let key = AuthKey::from_code(connection_code)?;
        verify_challenge_with_key(&key, &challenge)?;
        Ok(Self { key, challenge })
    }

    /// 本状态所验证的挑战。
    pub fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    /// 生成要回给应答方的响应。
    pub fn respond(&self) -> AuthResponse {
        AuthResponse {
            nonce: self.challenge.nonce,
            proof: compute_proof(&self.key, ProofRole::Initiator, &self.challenge),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "ABCDEF";
    const OTHER_CODE: &str = "GHJKLM";
    const INITIATOR: &str = "00112233445566778899aabbccddeeff";
    const RESPONDER: &str = "ffeeddccbbaa99887766554433221100";
    const CONTEXT: &str = "sglink.interconnect/1";

    fn new_server(code: &str) -> ServerAuthState {
        ServerAuthState::new(code, INITIATOR, RESPONDER, CONTEXT).expect("server state")
    }

    fn client(code: &str, challenge: &AuthChallenge) -> Result<ClientAuthState, AuthError> {
        ClientAuthState::new(code, challenge.clone())
    }

    #[test]
    fn connection_code_alphabet_matches_identity_store() {
        assert_eq!(
            CONNECTION_CODE_ALPHABET,
            b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
        );
        assert_eq!(CONNECTION_CODE_ALPHABET.len(), 32);
        assert_eq!(CONNECTION_CODE_LEN, 6);
        assert!(is_valid_connection_code("ABCDEF"));
        assert!(is_valid_connection_code("234567"));
        assert!(is_valid_connection_code("Z9Y8X7"));
        assert!(
            !is_valid_connection_code("ABCDE0"),
            "0 is not in the alphabet"
        );
        assert!(
            !is_valid_connection_code("ABCDE1"),
            "1 is not in the alphabet"
        );
        assert!(
            !is_valid_connection_code("ABCDEO"),
            "O is not in the alphabet"
        );
        assert!(
            !is_valid_connection_code("ABCDEI"),
            "I is not in the alphabet"
        );
        assert!(!is_valid_connection_code("ABCDE"));
        assert!(!is_valid_connection_code("ABCDEFG"));
        assert!(!is_valid_connection_code("abcdef"));
        assert!(!is_valid_connection_code("ABCDE "));
        assert!(!is_valid_connection_code(""));
    }

    #[test]
    fn user_entered_codes_are_normalized_and_validated() {
        assert_eq!(
            normalize_connection_code("  abcdef \n").expect("normalized"),
            "ABCDEF"
        );
        assert_eq!(
            normalize_connection_code("234567").expect("normalized"),
            "234567"
        );
        assert_eq!(
            normalize_connection_code("ABCDE0"),
            Err(AuthError::InvalidConnectionCode)
        );
        assert_eq!(
            normalize_connection_code("ABC DEF"),
            Err(AuthError::InvalidConnectionCode)
        );

        let mut server = new_server("  abcdef ");
        let challenge = server.challenge().clone();
        let client = ClientAuthState::new("ABCDEF", challenge).expect("case-insensitive code");
        server.verify_response(&client.respond()).expect("verified");
    }

    #[test]
    fn random_codes_are_valid_and_nonces_are_fresh() {
        for _ in 0..128 {
            let code = random_connection_code();
            assert!(is_valid_connection_code(&code), "invalid code {code:?}");
        }
        let first = new_server(CODE);
        let second = new_server(CODE);
        assert_ne!(
            first.challenge().nonce,
            second.challenge().nonce,
            "each challenge must get a fresh nonce"
        );
    }

    #[test]
    fn correct_code_authenticates_both_sides() {
        let mut server = new_server(CODE);
        let challenge = server.challenge().clone();
        assert_eq!(challenge.version, AUTH_PROTOCOL_VERSION);
        assert_eq!(challenge.initiator_device_id, INITIATOR);
        assert_eq!(challenge.responder_device_id, RESPONDER);
        assert_eq!(challenge.context, CONTEXT);
        assert!(challenge.binds(INITIATOR, RESPONDER, CONTEXT));
        assert!(!challenge.binds("aa", RESPONDER, CONTEXT));
        assert!(!challenge.binds(INITIATOR, "bb", CONTEXT));
        assert!(!challenge.binds(INITIATOR, RESPONDER, "sglink.interconnect/2"));

        let client = client(CODE, &challenge).expect("client verifies responder proof");
        let response = client.respond();
        assert_eq!(response.nonce, challenge.nonce);
        assert_ne!(
            challenge.responder_proof, response.proof,
            "responder and initiator proofs use distinct roles"
        );

        assert!(!server.is_used());
        server
            .verify_response(&response)
            .expect("server verifies response");
        assert!(server.is_used());
    }

    #[test]
    fn stateless_helpers_roundtrip() {
        let server = new_server(CODE);
        let challenge = server.challenge().clone();
        verify_challenge(CODE, &challenge).expect("challenge verifies");
        let response = answer_challenge(CODE, &challenge).expect("answer");
        verify_response(CODE, &challenge, &response).expect("response verifies");
    }

    #[test]
    fn wrong_code_is_rejected_on_both_sides() {
        // 发起方用的是错码：它无法验证应答方的证明。
        let mut correct_server = new_server(CODE);
        let challenge = correct_server.challenge().clone();
        assert_eq!(
            client(OTHER_CODE, &challenge).unwrap_err(),
            AuthError::InvalidChallengeProof
        );
        assert_eq!(
            verify_challenge(OTHER_CODE, &challenge),
            Err(AuthError::InvalidChallengeProof)
        );

        // 应答方用的是错码：它签发的挑战证明不会被持有正确
        // 连接码的客户端接受。
        let wrong_server = new_server(OTHER_CODE);
        let wrong_challenge = wrong_server.challenge().clone();
        assert_eq!(
            client(CODE, &wrong_challenge).unwrap_err(),
            AuthError::InvalidChallengeProof
        );

        // 用错误密钥计算的响应会被正确的服务端拒绝。
        let correct_client = client(CODE, &challenge).expect("correct client");
        let response = correct_client.respond();
        assert_eq!(
            correct_server.verify_response(&response),
            Ok(()),
            "sanity: the correct response passes"
        );

        let mut wrong_key_server = new_server(CODE);
        let wrong_key_challenge = wrong_key_server.challenge().clone();
        let wrong_key = AuthKey::from_code(OTHER_CODE).expect("key");
        let wrong_response = AuthResponse {
            nonce: wrong_key_challenge.nonce,
            proof: compute_proof(&wrong_key, ProofRole::Initiator, &wrong_key_challenge),
        };
        assert_eq!(
            wrong_key_server.verify_response(&wrong_response),
            Err(AuthError::InvalidResponseProof)
        );

        // 无状态校验在挑战阶段就会因错码被拒绝。
        let server = new_server(CODE);
        let fresh = server.challenge().clone();
        let fresh_response = client(CODE, &fresh).expect("client").respond();
        assert_eq!(
            verify_response(OTHER_CODE, &fresh, &fresh_response),
            Err(AuthError::InvalidChallengeProof)
        );
    }

    #[test]
    fn tampered_challenge_and_response_are_rejected() {
        let mut server = new_server(CODE);
        let challenge = server.challenge().clone();
        let response = client(CODE, &challenge).expect("client").respond();

        let mut tampered = Vec::new();
        let mut c = challenge.clone();
        c.nonce[0] ^= 0x01;
        tampered.push(("nonce", c));
        let mut c = challenge.clone();
        c.initiator_device_id = "aa".into();
        tampered.push(("initiator id", c));
        let mut c = challenge.clone();
        c.responder_device_id = "bb".into();
        tampered.push(("responder id", c));
        let mut c = challenge.clone();
        c.context = "sglink.interconnect/2".into();
        tampered.push(("context", c));
        let mut c = challenge.clone();
        c.responder_proof[0] ^= 0x01;
        tampered.push(("responder proof", c));

        for (field, tampered_challenge) in &tampered {
            assert!(
                client(CODE, tampered_challenge).is_err(),
                "client accepted a challenge with a tampered {field}"
            );
            assert!(
                verify_challenge(CODE, tampered_challenge).is_err(),
                "challenge with a tampered {field} verified"
            );
        }

        let mut future = challenge.clone();
        future.version = AUTH_PROTOCOL_VERSION + 1;
        assert_eq!(
            client(CODE, &future).unwrap_err(),
            AuthError::UnsupportedVersion(AUTH_PROTOCOL_VERSION + 1)
        );

        // 被篡改的响应证明。
        let mut tampered_response = response.clone();
        tampered_response.proof[0] ^= 0x01;
        assert_eq!(
            server.verify_response(&tampered_response),
            Err(AuthError::InvalidResponseProof)
        );

        // 被篡改的 nonce 回显（一个针对别的挑战的响应）。
        let mut wrong_nonce = response.clone();
        wrong_nonce.nonce[0] ^= 0x01;
        let mut server = new_server(CODE);
        assert_eq!(
            server.verify_response(&wrong_nonce),
            Err(AuthError::NonceMismatch)
        );
        assert!(
            server.is_used(),
            "a failed attempt still consumes the challenge"
        );
    }

    #[test]
    fn replayed_responses_and_old_challenges_are_rejected() {
        // 第一次握手成功。
        let mut first = new_server(CODE);
        let first_challenge = first.challenge().clone();
        let first_response = client(CODE, &first_challenge).expect("client").respond();
        first
            .verify_response(&first_response)
            .expect("first response accepted");

        // 复用同一个挑战/状态会被拒绝。
        assert_eq!(
            first.verify_response(&first_response),
            Err(AuthError::ChallengeUsed)
        );

        // 新的服务端状态会生成新 nonce，并拒绝旧响应。
        let mut second = new_server(CODE);
        assert_ne!(second.challenge().nonce, first_challenge.nonce);
        assert_eq!(
            second.verify_response(&first_response),
            Err(AuthError::NonceMismatch)
        );

        // 把捕获的旧挑战重放给客户端，得到的是针对旧 nonce 的证明；
        // 新的服务端仍会拒绝它。
        let replayed_response = client(CODE, &first_challenge).expect("client").respond();
        assert_eq!(replayed_response, first_response);
        let mut third = new_server(CODE);
        assert_eq!(
            third.verify_response(&replayed_response),
            Err(AuthError::NonceMismatch)
        );

        // 失败的尝试会消耗掉挑战：即使之后给出正确响应
        // 也会被拒绝，调用方必须签发新挑战。
        let mut fourth = new_server(CODE);
        let challenge = fourth.challenge().clone();
        let good_response = client(CODE, &challenge).expect("client").respond();
        let mut bad_response = good_response.clone();
        bad_response.proof[0] ^= 0x80;
        assert_eq!(
            fourth.verify_response(&bad_response),
            Err(AuthError::InvalidResponseProof)
        );
        assert_eq!(
            fourth.verify_response(&good_response),
            Err(AuthError::ChallengeUsed)
        );
    }

    #[test]
    fn proofs_bind_device_ids_and_context() {
        let key = AuthKey::from_code(CODE).expect("key");
        let make_challenge = |initiator: &str, responder: &str, context: &str| {
            let mut challenge = AuthChallenge {
                version: AUTH_PROTOCOL_VERSION,
                nonce: [0x5a; NONCE_LEN],
                initiator_device_id: initiator.into(),
                responder_device_id: responder.into(),
                context: context.into(),
                responder_proof: [0u8; PROOF_LEN],
            };
            challenge.responder_proof = compute_proof(&key, ProofRole::Responder, &challenge);
            challenge
        };
        let challenge = make_challenge("aa", "bb", CONTEXT);
        let response = AuthResponse {
            nonce: challenge.nonce,
            proof: compute_proof(&key, ProofRole::Initiator, &challenge),
        };
        verify_response(CODE, &challenge, &response).expect("baseline");

        // nonce 与连接码相同，但绑定的字段不同。重新签名的挑战
        // 本身能通过校验，但针对原始挑战的响应不行。
        for (field, other) in [
            ("initiator", make_challenge("cc", "bb", CONTEXT)),
            ("responder", make_challenge("aa", "dd", CONTEXT)),
            (
                "context",
                make_challenge("aa", "bb", "sglink.interconnect/2"),
            ),
        ] {
            verify_challenge(CODE, &other).expect("re-signed challenge verifies");
            assert_eq!(
                verify_response(CODE, &other, &response),
                Err(AuthError::InvalidResponseProof),
                "response must be bound to the {field}"
            );
        }

        // 在比较任何证明之前，版本变化就会被拒绝。
        let mut future = challenge.clone();
        future.version = AUTH_PROTOCOL_VERSION + 1;
        assert_eq!(
            verify_response(CODE, &future, &response),
            Err(AuthError::UnsupportedVersion(AUTH_PROTOCOL_VERSION + 1))
        );
    }

    #[test]
    fn constant_time_eq_checks_content_and_length() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"0123456789abcdef", b"0123456789abcdef"));
        assert!(!constant_time_eq(b"0123456789abcdef", b"0123466789abcdef"));
        assert!(!constant_time_eq(b"0123456789abcdef", b"0123456789abcde"));
        assert!(!constant_time_eq(b"", b"\0"));
    }

    #[test]
    fn invalid_codes_are_rejected_before_any_crypto() {
        assert_eq!(
            ServerAuthState::new("abc", INITIATOR, RESPONDER, CONTEXT).unwrap_err(),
            AuthError::InvalidConnectionCode
        );
        assert_eq!(
            ClientAuthState::new("ABCDE0", new_server(CODE).challenge().clone()).unwrap_err(),
            AuthError::InvalidConnectionCode
        );
        assert_eq!(
            verify_challenge("ABCDEFG", &new_server(CODE).challenge().clone()),
            Err(AuthError::InvalidConnectionCode)
        );
        assert_eq!(
            answer_challenge("abc", &new_server(CODE).challenge().clone()),
            Err(AuthError::InvalidConnectionCode)
        );
    }

    #[test]
    fn debug_output_does_not_leak_the_code() {
        let server = new_server(CODE);
        let rendered = format!("{server:?}");
        assert!(rendered.contains("ServerAuthState"));
        assert!(!rendered.contains(CODE));
        assert!(!rendered.contains("AuthKey("));

        let challenge = server.challenge().clone();
        let client = client(CODE, &challenge).expect("client");
        let rendered = format!("{client:?}");
        assert!(rendered.contains("ClientAuthState"));
        assert!(!rendered.contains(CODE));
        assert!(!rendered.contains("AuthKey("));
    }
}
