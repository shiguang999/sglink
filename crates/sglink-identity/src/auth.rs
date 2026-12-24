// SPDX-License-Identifier: AGPL-3.0-or-later
//! Connection-code challenge-response authentication.
//!
//! The 6-character connection code shown by the controlled device is used as a
//! pre-shared secret to authenticate both ends of a handshake:
//!
//! 1. The responder ([`ServerAuthState`]) picks a fresh 32-byte nonce and sends
//!    an [`AuthChallenge`] containing the nonce, both device ids, the handshake
//!    `context`, and the responder's own proof (so the initiator can verify the
//!    responder also knows the code).
//! 2. The initiator ([`ClientAuthState`]) verifies that proof and answers with
//!    an [`AuthResponse`], a keyed BLAKE3 proof over the same transcript using a
//!    distinct role label.
//! 3. The responder verifies the response proof in constant time.
//!
//! Proofs are BLAKE3 keyed hashes under a key derived from the normalized
//! connection code:
//!
//! ```text
//! key       = derive_key("sglink connection-code auth key v1", code)
//! responder = keyed_hash(key, transcript("responder", challenge fields))
//! initiator = keyed_hash(key, transcript("initiator", challenge fields))
//! ```
//!
//! The transcript length-prefixes every field and binds the protocol version,
//! the nonce, both device ids and the handshake context. Distinct role labels
//! prevent reflecting the responder's proof into an initiator response.
//!
//! Replay: a [`ServerAuthState`] is single-use. Any response (valid or not)
//! consumes its challenge, and every fresh handshake gets a fresh random nonce,
//! so a response captured from an old handshake is rejected with
//! [`AuthError::NonceMismatch`]. The stateless [`verify_response`] helper only
//! performs the cryptographic check; use [`ServerAuthState`] when replay
//! protection is needed.
//!
//! Security note: 6 characters from the 32-character alphabet are about 30
//! bits of entropy. Offline guessing from a captured challenge or response is
//! inherently possible; rotate the code and rate-limit failed handshakes in
//! the serving application.

use std::fmt;

use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

/// Number of characters in a connection code.
pub const CONNECTION_CODE_LEN: usize = 6;

/// Character table for connection codes (32 unambiguous uppercase letters and
/// digits: no `0`, `O`, `1` or `I`).
///
/// Identical to `sglink-ui`'s `identity_store::CODE_ALPHABET`.
pub const CONNECTION_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Length of the random challenge nonce in bytes.
pub const NONCE_LEN: usize = 32;

/// Length of an authentication proof in bytes.
pub const PROOF_LEN: usize = 32;

/// Current connection-code authentication protocol version.
pub const AUTH_PROTOCOL_VERSION: u16 = 1;

/// Domain separation for connection-code key derivation.
const KEY_DERIVATION_CONTEXT: &str = "sglink connection-code auth key v1";

/// Domain separation for proof transcripts.
const TRANSCRIPT_DOMAIN: &[u8] = b"sglink/connection-code-auth/v1";

/// Errors from connection-code challenge-response authentication.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    /// The supplied string is not a valid 6-character connection code.
    #[error("invalid connection code")]
    InvalidConnectionCode,
    /// The challenge uses an authentication protocol version we do not support.
    #[error("unsupported connection-code auth version {0}")]
    UnsupportedVersion(u16),
    /// The responder's proof is invalid: wrong code or a tampered challenge.
    #[error("challenge proof is invalid")]
    InvalidChallengeProof,
    /// The initiator's response proof is invalid.
    #[error("response proof is invalid")]
    InvalidResponseProof,
    /// The response does not answer this challenge (for example a replayed old response).
    #[error("response nonce does not match the challenge")]
    NonceMismatch,
    /// This challenge has already been used; issue a fresh challenge.
    #[error("challenge already used")]
    ChallengeUsed,
}

/// Whether `code` is exactly 6 characters from [`CONNECTION_CODE_ALPHABET`].
pub fn is_valid_connection_code(code: &str) -> bool {
    code.len() == CONNECTION_CODE_LEN
        && code
            .bytes()
            .all(|byte| CONNECTION_CODE_ALPHABET.contains(&byte))
}

/// Normalize a user-entered code (trim whitespace, uppercase ASCII) and
/// validate it. The canonical connection code is always 6 uppercase characters
/// from [`CONNECTION_CODE_ALPHABET`].
pub fn normalize_connection_code(input: &str) -> Result<String, AuthError> {
    let normalized = input.trim().to_ascii_uppercase();
    if is_valid_connection_code(&normalized) {
        Ok(normalized)
    } else {
        Err(AuthError::InvalidConnectionCode)
    }
}

/// Generate a fresh random 6-character connection code.
pub fn random_connection_code() -> String {
    let mut rng = rand::rng();
    (0..CONNECTION_CODE_LEN)
        .map(|_| {
            let index = rng.random_range(0..CONNECTION_CODE_ALPHABET.len());
            CONNECTION_CODE_ALPHABET[index] as char
        })
        .collect()
}

/// Compare two byte strings without an early exit on the first differing byte.
///
/// The length check leaks only the lengths, which are public here (all proofs
/// are [`PROOF_LEN`] bytes). Callers should not use this for secret-dependent
/// control flow beyond a final accept/reject decision.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    // Keep the comparison opaque to the optimizer so the loop cannot be
    // short-circuited or folded into an early-exit memcmp.
    std::hint::black_box(difference) == 0
}

/// A challenge sent by the responder (the device holding/displaying the code).
///
/// It carries the responder's proof so the initiator can authenticate the
/// responder before revealing its own proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthChallenge {
    /// Authentication protocol version ([`AUTH_PROTOCOL_VERSION`]).
    pub version: u16,
    /// Random one-time nonce chosen by the responder.
    pub nonce: [u8; NONCE_LEN],
    /// Device id of the initiator, exactly as carried in its hello.
    pub initiator_device_id: String,
    /// Device id of the responder, exactly as carried in its hello.
    pub responder_device_id: String,
    /// Handshake context label (e.g. `"sglink.interconnect/1"`).
    pub context: String,
    /// Responder's proof that it knows the connection code.
    pub responder_proof: [u8; PROOF_LEN],
}

impl AuthChallenge {
    /// Whether this challenge is bound to the expected handshake participants
    /// and context.
    ///
    /// Proof verification only shows that the responder knows the code; callers
    /// should also check this so a challenge minted for another pair of devices
    /// or another transport cannot be accepted into this handshake.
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

/// The initiator's answer to an [`AuthChallenge`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResponse {
    /// Echo of the challenge nonce this response answers.
    pub nonce: [u8; NONCE_LEN],
    /// Initiator's proof that it knows the connection code.
    pub proof: [u8; PROOF_LEN],
}

/// Key derived from a connection code. Zeroized on drop and never printed.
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

/// Which side of the handshake a proof belongs to.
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

/// Append `name || value` with unambiguous 32-bit big-endian length prefixes.
fn push_field(out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    out.extend_from_slice(&(name.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value);
}

/// Canonical transcript bound into a proof. Covers the protocol version, nonce,
/// both device ids, context and the proof role.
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

/// Compute a keyed BLAKE3 proof for `role` over `challenge`.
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

/// Verify that a challenge was produced by a peer that knows `connection_code`.
///
/// The initiator must call this (directly or through [`ClientAuthState`])
/// before sending its response; it checks the version, then the responder's
/// proof in constant time.
pub fn verify_challenge(connection_code: &str, challenge: &AuthChallenge) -> Result<(), AuthError> {
    let key = AuthKey::from_code(connection_code)?;
    verify_challenge_with_key(&key, challenge)
}

/// Answer a challenge after verifying the responder's proof.
///
/// This is the stateless equivalent of [`ClientAuthState::new`] followed by
/// [`ClientAuthState::respond`].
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

/// Verify an initiator's response against the challenge it answers.
///
/// This checks the responder's own proof, the nonce echo, and the response
/// proof. It is **stateless** and therefore cannot remember that a challenge
/// was already answered; use [`ServerAuthState`] for single-use, replay-safe
/// verification.
pub fn verify_response(
    connection_code: &str,
    challenge: &AuthChallenge,
    response: &AuthResponse,
) -> Result<(), AuthError> {
    let key = AuthKey::from_code(connection_code)?;
    verify_challenge_with_key(&key, challenge)?;
    verify_response_with_key(&key, challenge, response)
}

/// Responder-side authentication state: one challenge, at most one response.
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
/// The connection code and derived key are never included in `Debug` output.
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
    /// Create a fresh challenge for a handshake.
    ///
    /// - `connection_code`: the 6-character code (trimmed and uppercased).
    /// - `initiator_device_id`: the initiator's device id (usually from its hello).
    /// - `responder_device_id`: this responder's device id.
    /// - `context`: binds the proof to the handshake context, e.g. one constant
    ///   per transport/protocol version.
    ///
    /// Every call draws a new random 32-byte nonce.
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

    /// The challenge to send to the initiator.
    pub fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    /// Whether a response has already been attempted (successfully or not).
    pub fn is_used(&self) -> bool {
        self.used
    }

    /// Verify the initiator's response.
    ///
    /// Single-use: the first call consumes the challenge even when the response
    /// is invalid, so a caller must create a fresh [`ServerAuthState`] (new
    /// nonce) before accepting another attempt. Subsequent calls return
    /// [`AuthError::ChallengeUsed`], which also rejects replaying a response
    /// that was accepted earlier.
    pub fn verify_response(&mut self, response: &AuthResponse) -> Result<(), AuthError> {
        if self.used {
            return Err(AuthError::ChallengeUsed);
        }
        self.used = true;
        verify_response_with_key(&self.key, &self.challenge, response)
    }
}

/// Initiator-side authentication state: verifies a challenge and answers it.
///
/// The connection code and derived key are never included in `Debug` output.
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
    /// Verify `challenge` using `connection_code`.
    ///
    /// Fails with [`AuthError::InvalidChallengeProof`] if the responder does
    /// not know the code or the challenge was tampered with, and with
    /// [`AuthError::UnsupportedVersion`] for a future protocol version.
    ///
    /// Callers should also use [`AuthChallenge::binds`] to check that the
    /// challenge names the expected device ids and handshake context.
    pub fn new(connection_code: &str, challenge: AuthChallenge) -> Result<Self, AuthError> {
        let key = AuthKey::from_code(connection_code)?;
        verify_challenge_with_key(&key, &challenge)?;
        Ok(Self { key, challenge })
    }

    /// The challenge this state verified.
    pub fn challenge(&self) -> &AuthChallenge {
        &self.challenge
    }

    /// Produce the response to send back to the responder.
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
        // Wrong code on the initiator: it cannot verify the responder's proof.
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

        // Wrong code on the responder: its challenge proof is not accepted by a
        // client holding the right code.
        let wrong_server = new_server(OTHER_CODE);
        let wrong_challenge = wrong_server.challenge().clone();
        assert_eq!(
            client(CODE, &wrong_challenge).unwrap_err(),
            AuthError::InvalidChallengeProof
        );

        // A response computed with the wrong key is rejected by the correct server.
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

        // Stateless verification rejects the wrong code early on the challenge.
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

        // Tampered response proof.
        let mut tampered_response = response.clone();
        tampered_response.proof[0] ^= 0x01;
        assert_eq!(
            server.verify_response(&tampered_response),
            Err(AuthError::InvalidResponseProof)
        );

        // Tampered nonce echo (a response for a different challenge).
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
        // First handshake succeeds.
        let mut first = new_server(CODE);
        let first_challenge = first.challenge().clone();
        let first_response = client(CODE, &first_challenge).expect("client").respond();
        first
            .verify_response(&first_response)
            .expect("first response accepted");

        // Reusing the same challenge/state is rejected.
        assert_eq!(
            first.verify_response(&first_response),
            Err(AuthError::ChallengeUsed)
        );

        // A fresh server state generates a new nonce and rejects the old response.
        let mut second = new_server(CODE);
        assert_ne!(second.challenge().nonce, first_challenge.nonce);
        assert_eq!(
            second.verify_response(&first_response),
            Err(AuthError::NonceMismatch)
        );

        // Replaying a captured old challenge to the client yields a proof for
        // the old nonce; a fresh server still rejects it.
        let replayed_response = client(CODE, &first_challenge).expect("client").respond();
        assert_eq!(replayed_response, first_response);
        let mut third = new_server(CODE);
        assert_eq!(
            third.verify_response(&replayed_response),
            Err(AuthError::NonceMismatch)
        );

        // A failed attempt burns the challenge: even the right response is then
        // rejected and the caller must issue a new challenge.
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

        // Same nonce and code, different bound fields. The re-signed challenge
        // verifies on its own, but the response for the original one does not.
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

        // Changing the version is rejected before any proof comparison.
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
