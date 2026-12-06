// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink CLI core: identity files, invite ticket issue/verify helpers.

use std::fs;
use std::path::Path;

use sglink_authz::{Scope, SessionGrant, Ticket, TicketSigner, TicketVerifier};
use sglink_identity::{DeviceId, DeviceKey};
use thiserror::Error;

/// CLI errors.
#[derive(Debug, Error)]
pub enum CliError {
    /// I/O failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Bad hex/base64/argument.
    #[error("invalid input: {0}")]
    Input(String),
    /// Identity file has the wrong length.
    #[error("identity file must contain 32 raw bytes or 64 hex characters")]
    BadSeed,
    /// Ticket operations failed.
    #[error("ticket error: {0}")]
    Ticket(String),
}

/// Load a device key from `path`, creating and persisting a new one if missing.
///
/// File format: 64 hex characters (portable) or 32 raw bytes.
pub fn load_or_create_key(path: &Path) -> Result<DeviceKey, CliError> {
    if path.exists() {
        let bytes = fs::read(path)?;
        let seed = parse_seed(&bytes)?;
        return Ok(DeviceKey::from_seed(seed));
    }
    let key = DeviceKey::generate();
    let hex = data_encoding::HEXLOWER.encode(&key.seed());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, hex.as_bytes())?;
    Ok(key)
}

/// Parse a seed from either 64 hex chars or 32 raw bytes.
pub fn parse_seed(bytes: &[u8]) -> Result<[u8; 32], CliError> {
    if bytes.len() == 32 {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(bytes);
        return Ok(seed);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| CliError::BadSeed)?
        .trim();
    let decoded = data_encoding::HEXLOWER_PERMISSIVE
        .decode(text.as_bytes())
        .map_err(|_| CliError::BadSeed)?;
    decoded.try_into().map_err(|_| CliError::BadSeed)
}

/// Scope parsed from a comma list like `view,control,files`.
pub fn parse_scope(text: &str) -> Scope {
    let mut scope = Scope::default();
    for part in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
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

/// Human readable scope list.
pub fn scope_names(scope: &Scope) -> String {
    let mut names = Vec::new();
    if scope.view {
        names.push("view");
    }
    if scope.control {
        names.push("control");
    }
    if scope.files {
        names.push("files");
    }
    if scope.clipboard {
        names.push("clipboard");
    }
    if scope.audio {
        names.push("audio");
    }
    names.join(",")
}

/// Issue a ticket for `peer` valid for `ttl_seconds`, returning its CBOR bytes.
pub fn issue_ticket(
    key: &DeviceKey,
    peer: DeviceId,
    scope: Scope,
    ttl_seconds: u64,
    label: &str,
    now: u64,
) -> Result<Ticket, CliError> {
    let signer = TicketSigner::new(DeviceKey::from_seed(key.seed()));
    let mut ticket_id = [0u8; 16];
    let mut nonce = [0u8; 16];
    use rand::RngCore;
    let mut rng = rand::rng();
    rng.fill_bytes(&mut ticket_id);
    rng.fill_bytes(&mut nonce);
    signer
        .issue(
            peer,
            scope,
            ticket_id,
            nonce,
            now,
            now + ttl_seconds.max(1),
            label,
        )
        .map_err(|e| CliError::Ticket(e.to_string()))
}

/// Verify a ticket for `peer` at `now`.
pub fn verify_ticket(
    host_public_key: [u8; 32],
    peer: DeviceId,
    ticket: &Ticket,
    now: u64,
) -> Result<SessionGrant, CliError> {
    TicketVerifier::new(host_public_key)
        .verify(ticket, peer, now)
        .map_err(|e| CliError::Ticket(e.to_string()))
}

/// Encode a ticket as CBOR bytes.
pub fn encode_ticket(ticket: &Ticket) -> Result<Vec<u8>, CliError> {
    let mut out = Vec::new();
    ciborium::into_writer(ticket, &mut out).map_err(|e| CliError::Ticket(e.to_string()))?;
    Ok(out)
}

/// Decode a ticket from CBOR bytes.
pub fn decode_ticket(bytes: &[u8]) -> Result<Ticket, CliError> {
    ciborium::from_reader(bytes).map_err(|e| CliError::Ticket(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_roundtrip_hex_and_raw() {
        let key = DeviceKey::from_seed([3u8; 32]);
        let hex = data_encoding::HEXLOWER.encode(&key.seed());
        assert_eq!(parse_seed(hex.as_bytes()).unwrap(), key.seed());
        assert_eq!(parse_seed(&[3u8; 32]).unwrap(), key.seed());
    }

    #[test]
    fn ticket_issue_verify_roundtrip() {
        let host = DeviceKey::from_seed([4u8; 32]);
        let peer = DeviceKey::from_seed([5u8; 32]).device_id();
        let scope = parse_scope("view,control");
        let now = 1_000;
        let ticket = issue_ticket(&host, peer, scope, 600, "test", now).unwrap();
        let cbor = encode_ticket(&ticket).unwrap();
        let decoded = decode_ticket(&cbor).unwrap();
        let grant = verify_ticket(host.public_key_bytes(), peer, &decoded, now + 10).unwrap();
        assert!(grant.scope.view && grant.scope.control && !grant.scope.files);
        assert!(verify_ticket(host.public_key_bytes(), peer, &decoded, now + 601).is_err());
    }

    #[test]
    fn load_or_create_is_stable() {
        let dir = std::env::temp_dir().join(format!("sglink-cli-test-{}", std::process::id()));
        let path = dir.join("identity");
        let a = load_or_create_key(&path).unwrap();
        let b = load_or_create_key(&path).unwrap();
        assert_eq!(a.device_id(), b.device_id());
        std::fs::remove_dir_all(dir).ok();
    }
}

// ---------------------------------------------------------------------------
// Control plane client (M1: connect CLI to sglink-control over HTTP/JSON)
// ---------------------------------------------------------------------------

/// Register this device with a control plane; returns the JSON response body.
pub fn register_device(
    control_url: &str,
    key: &DeviceKey,
    name: &str,
) -> Result<serde_json::Value, CliError> {
    let payload = serde_json::json!({
        "device_id": key.device_id().to_hex(),
        "public_key": data_encoding::HEXLOWER.encode(&key.public_key_bytes()),
        "name": name,
        "kind": "both",
    });
    let url = format!("{}/v1/devices", control_url.trim_end_matches('/'));
    let response = ureq::post(&url)
        .send_json(payload)
        .map_err(|e| CliError::Input(format!("control plane: {e}")))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|e| CliError::Input(format!("bad control plane response: {e}")))
}

/// Submit a CBOR ticket (base64 over JSON) to the control plane.
pub fn submit_ticket_to_control(
    control_url: &str,
    cbor: &[u8],
) -> Result<serde_json::Value, CliError> {
    let payload = serde_json::json!({ "ticket": data_encoding::BASE64.encode(cbor) });
    let url = format!("{}/v1/tickets", control_url.trim_end_matches('/'));
    let response = ureq::post(&url)
        .send_json(payload)
        .map_err(|e| CliError::Input(format!("control plane: {e}")))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|e| CliError::Input(format!("bad control plane response: {e}")))
}

/// Revoke a ticket on the control plane.
pub fn revoke_ticket_on_control(
    control_url: &str,
    ticket_id: &str,
) -> Result<serde_json::Value, CliError> {
    let url = format!(
        "{}/v1/tickets/{}/revoke",
        control_url.trim_end_matches('/'),
        ticket_id
    );
    let response = ureq::post(&url)
        .call()
        .map_err(|e| CliError::Input(format!("control plane: {e}")))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|e| CliError::Input(format!("bad control plane response: {e}")))
}

/// Fetch recent audit entries.
pub fn fetch_audit(control_url: &str, limit: usize) -> Result<serde_json::Value, CliError> {
    let url = format!(
        "{}/v1/audit?limit={}",
        control_url.trim_end_matches('/'),
        limit
    );
    let response = ureq::get(&url)
        .call()
        .map_err(|e| CliError::Input(format!("control plane: {e}")))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|e| CliError::Input(format!("bad control plane response: {e}")))
}

/// Fetch one ticket record from the control plane.
pub fn fetch_ticket(control_url: &str, ticket_id: &str) -> Result<serde_json::Value, CliError> {
    let url = format!(
        "{}/v1/tickets/{}",
        control_url.trim_end_matches('/'),
        ticket_id
    );
    let response = ureq::get(&url)
        .call()
        .map_err(|e| CliError::Input(format!("control plane: {e}")))?;
    response
        .into_json::<serde_json::Value>()
        .map_err(|e| CliError::Input(format!("bad control plane response: {e}")))
}
