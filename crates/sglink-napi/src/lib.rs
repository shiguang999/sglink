// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink NAPI module (ArkTS on HarmonyOS, Node.js on desktop).
//!
//! Exposes the portable Rust core as a native module:
//! `getVersion`, `createDevice`, `deviceFromSeed`, `sign`, `issueTicket`.
//! On HarmonyOS the same `.so` is loaded through the NAPI module system.

use napi::bindgen_prelude::*;
use napi_derive::napi;

use sglink_authz::{Scope, TicketSigner};
use sglink_identity::{DeviceId, DeviceKey};

/// Device identity payload returned to ArkTS/JS.
#[derive(Debug)]
#[napi(object)]
pub struct DeviceInfo {
    /// Short device id (hex).
    pub device_id_hex: String,
    /// Ed25519 public key (hex).
    pub public_key_hex: String,
    /// 32-byte seed (hex) for the shell's secure storage.
    pub seed_hex: String,
}

fn device_info(key: &DeviceKey) -> DeviceInfo {
    DeviceInfo {
        device_id_hex: key.device_id().to_hex(),
        public_key_hex: data_encoding::HEXLOWER.encode(&key.public_key_bytes()),
        seed_hex: data_encoding::HEXLOWER.encode(&key.seed()),
    }
}

fn parse_seed(seed_hex: &str) -> Result<[u8; 32]> {
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(seed_hex.trim().as_bytes())
        .map_err(|_| Error::from_reason("invalid seed hex"))?;
    bytes
        .try_into()
        .map_err(|_| Error::from_reason("seed must be 32 bytes"))
}

fn parse_scope(text: &str) -> Scope {
    let mut scope = Scope::default();
    for part in text.split(',').map(str::trim) {
        match part {
            "view" => scope.view = true,
            "control" => scope.control = true,
            "files" => scope.files = true,
            "clipboard" => scope.clipboard = true,
            "audio" => scope.audio = true,
            "full" => scope = Scope::FULL,
            _ => {}
        }
    }
    scope
}

/// FFI/core version.
#[napi]
pub fn get_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Generate a new device identity.
#[napi]
pub fn create_device() -> DeviceInfo {
    device_info(&DeviceKey::generate())
}

/// Restore a device identity from a persisted seed.
#[napi]
pub fn device_from_seed(seed_hex: String) -> Result<DeviceInfo> {
    let seed = parse_seed(&seed_hex)?;
    Ok(device_info(&DeviceKey::from_seed(seed)))
}

/// Sign `message_hex` with the device key; returns 128-char hex signature.
#[napi]
pub fn sign(seed_hex: String, message_hex: String) -> Result<String> {
    let seed = parse_seed(&seed_hex)?;
    let message = data_encoding::HEXLOWER_PERMISSIVE
        .decode(message_hex.as_bytes())
        .map_err(|_| Error::from_reason("invalid message hex"))?;
    let key = DeviceKey::from_seed(seed);
    Ok(data_encoding::HEXLOWER.encode(&key.sign(&message)))
}

/// Issue a host-signed invite ticket; returns CBOR base64 plus ticket id.
#[derive(Debug)]
#[napi(object)]
pub struct TicketInfo {
    /// Ticket id (hex).
    pub ticket_id_hex: String,
    /// CBOR ticket bytes, base64 encoded.
    pub ticket_cbor_base64: String,
    /// Unix seconds when the ticket expires (JS number; NAPI has no u64 field).
    pub expires_at: f64,
}

#[napi]
pub fn issue_ticket(
    seed_hex: String,
    peer_id_hex: String,
    scope_csv: String,
    ttl_seconds: u32,
    label: String,
) -> Result<TicketInfo> {
    let seed = parse_seed(&seed_hex)?;
    let peer = DeviceId::from_hex(peer_id_hex.trim())
        .map_err(|_| Error::from_reason("invalid peer device id"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut ticket_id = [0u8; 16];
    let mut nonce = [0u8; 16];
    {
        use rand::RngCore;
        let mut rng = rand::rng();
        rng.fill_bytes(&mut ticket_id);
        rng.fill_bytes(&mut nonce);
    }
    let signer = TicketSigner::new(DeviceKey::from_seed(seed));
    let ticket = signer
        .issue(
            peer,
            parse_scope(&scope_csv),
            ticket_id,
            nonce,
            now,
            now + u64::from(ttl_seconds.max(1)),
            label,
        )
        .map_err(|e| Error::from_reason(e.to_string()))?;
    let mut cbor = Vec::new();
    ciborium::into_writer(&ticket, &mut cbor).map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(TicketInfo {
        ticket_id_hex: data_encoding::HEXLOWER.encode(&ticket.body.ticket_id),
        ticket_cbor_base64: data_encoding::BASE64.encode(&cbor),
        expires_at: ticket.body.expires_at as f64,
    })
}
