// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink device identity, pairing records and trust store.
//!
//! A device is identified by an Ed25519 key pair. `DeviceId` is a short
//! display/index id derived from the public key (BLAKE3), not a security
//! boundary: authentication always uses the full public key.
//!
//! Key material lives only on the device (OS secure storage integration is
//! platform-specific; this crate defines the portable model).
//!
//! Connection-code challenge-response authentication lives in [`auth`] (also
//! re-exported at the crate root).

pub mod auth;

pub use auth::{
    AUTH_PROTOCOL_VERSION, AuthChallenge, AuthError, AuthResponse, CONNECTION_CODE_ALPHABET,
    CONNECTION_CODE_LEN, ClientAuthState, NONCE_LEN, PROOF_LEN, ServerAuthState, answer_challenge,
    constant_time_eq, is_valid_connection_code, normalize_connection_code, random_connection_code,
    verify_challenge, verify_response,
};

use std::collections::HashMap;
use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

/// Length of a short device id.
pub const DEVICE_ID_LEN: usize = 16;

/// Errors from identity operations.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// The encoded key material is invalid.
    #[error("invalid device key material")]
    InvalidKey,
    /// Signature verification failed.
    #[error("signature verification failed")]
    BadSignature,
    /// The peer was not found in the trust store.
    #[error("unknown peer device")]
    UnknownPeer,
}

/// Short device identifier shown to users (BLAKE3(public key)[..16]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceId([u8; DEVICE_ID_LEN]);

impl DeviceId {
    /// Derive the id from a public key.
    pub fn from_public_key(key: &VerifyingKey) -> Self {
        let digest = blake3::hash(key.as_bytes());
        let mut id = [0u8; DEVICE_ID_LEN];
        id.copy_from_slice(&digest.as_bytes()[..DEVICE_ID_LEN]);
        Self(id)
    }

    /// Derive the id from raw public key bytes.
    pub fn from_public_key_bytes(key: &[u8; 32]) -> Result<Self, IdentityError> {
        let vk = VerifyingKey::from_bytes(key).map_err(|_| IdentityError::InvalidKey)?;
        Ok(Self::from_public_key(&vk))
    }

    /// Raw bytes.
    pub fn as_bytes(&self) -> &[u8; DEVICE_ID_LEN] {
        &self.0
    }

    /// Lowercase hex form (for logs, address book, tickets).
    pub fn to_hex(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.0)
    }

    /// Parse a 32-character lowercase hex device id.
    pub fn from_hex(text: &str) -> Result<Self, IdentityError> {
        let bytes = data_encoding::HEXLOWER_PERMISSIVE
            .decode(text.as_bytes())
            .map_err(|_| IdentityError::InvalidKey)?;
        let id: [u8; DEVICE_ID_LEN] = bytes.try_into().map_err(|_| IdentityError::InvalidKey)?;
        Ok(Self(id))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.to_hex())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// A device's Ed25519 key pair. The seed is zeroized on drop.
pub struct DeviceKey {
    seed: [u8; 32],
    signing: SigningKey,
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("device_id", &self.device_id())
            .finish_non_exhaustive()
    }
}

impl Drop for DeviceKey {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

impl DeviceKey {
    /// Generate a new random device key.
    pub fn generate() -> Self {
        let mut seed = [0u8; 32];
        rand::rng().fill_bytes(&mut seed);
        Self::from_seed(seed)
    }

    /// Rebuild a key from a 32-byte seed (e.g. loaded from secure storage).
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        Self { seed, signing }
    }

    /// Current seed (for persisting into OS secure storage).
    ///
    /// Callers must not log or transmit it.
    pub fn seed(&self) -> [u8; 32] {
        self.seed
    }

    /// Public key bytes.
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// Short device id.
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.signing.verifying_key())
    }

    /// Sign a message.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }
}

/// Verify a signature made by `public_key` over `message`.
pub fn verify(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), IdentityError> {
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| IdentityError::InvalidKey)?;
    let sig = Signature::from_bytes(signature);
    key.verify_strict(message, &sig)
        .map_err(|_| IdentityError::BadSignature)
}

/// Per-capability permissions granted to a paired peer (default: conservative).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPermissions {
    /// Peer may start remote sessions (still needs session approval).
    pub allow_remote: bool,
    /// Peer may view the screen in remote sessions.
    pub allow_screen: bool,
    /// Peer may inject input in remote sessions.
    pub allow_input: bool,
    /// Peer may use interconnect file transfer.
    pub allow_files: bool,
    /// Peer may sync the clipboard.
    pub allow_clipboard: bool,
    /// Peer may forward notifications.
    pub allow_notifications: bool,
}

/// A paired device record, persisted in the trust store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRecord {
    /// Peer short id.
    pub peer: DeviceId,
    /// Peer long-term public key.
    pub public_key: [u8; 32],
    /// User-visible name (optional).
    pub display_name: String,
    /// Unix seconds when pairing was confirmed.
    pub paired_at: u64,
    /// Granted permissions.
    pub permissions: PeerPermissions,
}

impl PairingRecord {
    /// Create a record for a peer public key with conservative defaults.
    pub fn new(public_key: [u8; 32], display_name: impl Into<String>, paired_at: u64) -> Self {
        Self {
            peer: DeviceId::from_public_key(
                &VerifyingKey::from_bytes(&public_key).expect("valid public key"),
            ),
            public_key,
            display_name: display_name.into(),
            paired_at,
            permissions: PeerPermissions::default(),
        }
    }
}

/// Trust store abstraction (in-memory default; platform stores add persistence).
pub trait TrustStore {
    /// Insert or replace a pairing record.
    fn upsert(&mut self, record: PairingRecord);
    /// Remove a record.
    fn remove(&mut self, peer: &DeviceId) -> Option<PairingRecord>;
    /// Look up a peer.
    fn get(&self, peer: &DeviceId) -> Result<&PairingRecord, IdentityError>;
    /// All paired peers.
    fn list(&self) -> Vec<&PairingRecord>;
}

/// Simple in-memory trust store (tests, portable mode, first boot).
#[derive(Debug, Default)]
pub struct MemoryTrustStore {
    peers: HashMap<DeviceId, PairingRecord>,
}

impl TrustStore for MemoryTrustStore {
    fn upsert(&mut self, record: PairingRecord) {
        self.peers.insert(record.peer, record);
    }

    fn remove(&mut self, peer: &DeviceId) -> Option<PairingRecord> {
        self.peers.remove(peer)
    }

    fn get(&self, peer: &DeviceId) -> Result<&PairingRecord, IdentityError> {
        self.peers.get(peer).ok_or(IdentityError::UnknownPeer)
    }

    fn list(&self) -> Vec<&PairingRecord> {
        self.peers.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_and_key_dependent() {
        let a = DeviceKey::from_seed([7u8; 32]);
        let b = DeviceKey::from_seed([7u8; 32]);
        let c = DeviceKey::from_seed([8u8; 32]);
        assert_eq!(a.device_id(), b.device_id());
        assert_ne!(a.device_id(), c.device_id());
        assert_eq!(a.device_id().to_hex().len(), DEVICE_ID_LEN * 2);
    }

    #[test]
    fn signature_roundtrip_and_rejection() {
        let key = DeviceKey::generate();
        let msg = b"sg-link hello";
        let sig = key.sign(msg);
        verify(&key.public_key_bytes(), msg, &sig).expect("valid signature");
        assert!(verify(&key.public_key_bytes(), b"other", &sig).is_err());
        let other = DeviceKey::generate();
        assert!(verify(&other.public_key_bytes(), msg, &sig).is_err());
    }

    #[test]
    fn trust_store_roundtrip() {
        let peer = DeviceKey::generate();
        let mut store = MemoryTrustStore::default();
        let rec = PairingRecord {
            peer: peer.device_id(),
            public_key: peer.public_key_bytes(),
            display_name: "phone".into(),
            paired_at: 1,
            permissions: PeerPermissions::default(),
        };
        store.upsert(rec.clone());
        assert_eq!(store.get(&peer.device_id()).unwrap(), &rec);
        assert_eq!(store.list().len(), 1);
        store.remove(&peer.device_id()).expect("removed");
        assert!(store.get(&peer.device_id()).is_err());
    }
}
