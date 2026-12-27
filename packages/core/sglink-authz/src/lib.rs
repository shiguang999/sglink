// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink authorization model.
//!
//! Remote sessions are authorized either interactively (host shows a prompt)
//! or by a **host-signed, time-limited ticket** that can be verified offline.
//! A ticket can never grant more than its `Scope`; the host still enforces
//! per-device policy on top of it.

use serde::{Deserialize, Serialize};
use sglink_identity::{DeviceId, DeviceKey};
use thiserror::Error;

/// Errors from ticket issuing/verification.
#[derive(Debug, Error)]
pub enum AuthzError {
    /// The ticket signature does not match the host key.
    #[error("invalid ticket signature")]
    BadSignature,
    /// The ticket has expired.
    #[error("ticket expired")]
    Expired,
    /// The ticket is not yet valid.
    #[error("ticket not yet valid")]
    NotYetValid,
    /// The ticket was issued for a different peer.
    #[error("ticket audience mismatch")]
    WrongAudience,
    /// The requested capability is outside the ticket scope.
    #[error("capability not granted by ticket")]
    ScopeViolation,
    /// The ticket encoding is invalid.
    #[error("malformed ticket")]
    Malformed,
}

/// Capabilities a ticket may grant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Can see the remote screen.
    pub view: bool,
    /// Can inject input (mouse/keyboard/touch).
    pub control: bool,
    /// Can use file transfer.
    pub files: bool,
    /// Can sync the clipboard.
    pub clipboard: bool,
    /// Can hear remote audio.
    pub audio: bool,
}

impl Scope {
    /// Read-only scope (view only).
    pub const VIEW_ONLY: Self = Self {
        view: true,
        control: false,
        files: false,
        clipboard: false,
        audio: false,
    };

    /// Full interactive scope.
    pub const FULL: Self = Self {
        view: true,
        control: true,
        files: true,
        clipboard: true,
        audio: true,
    };
}

/// Unsigned ticket body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketBody {
    /// Protocol version of the ticket format.
    pub version: u16,
    /// Unique ticket id (hex, 16 bytes).
    pub ticket_id: [u8; 16],
    /// Issuing host device.
    pub host: DeviceId,
    /// Controller device the ticket is meant for.
    pub peer: DeviceId,
    /// Granted scope.
    pub scope: Scope,
    /// Unix seconds, start of validity.
    pub not_before: u64,
    /// Unix seconds, end of validity.
    pub expires_at: u64,
    /// Random nonce for replay bookkeeping.
    pub nonce: [u8; 16],
    /// Human-readable purpose (e.g. "临时协助").
    pub label: String,
}

/// A ticket body plus the host's Ed25519 signature over its CBOR encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// Unsigned body.
    pub body: TicketBody,
    /// Ed25519 signature over CBOR(body), 64 bytes.
    pub signature: Vec<u8>,
}

/// A remote session grant derived from interactive approval or a verified ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGrant {
    /// Who may control this session.
    pub peer: DeviceId,
    /// What the peer may do.
    pub scope: Scope,
    /// Source of the authorization.
    pub source: GrantSource,
}

/// How a grant was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantSource {
    /// Host user approved interactively.
    Interactive,
    /// Verified host-signed ticket.
    Ticket,
}

/// One audit log line (append-only, local by default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Session identifier.
    pub session_id: [u8; 16],
    /// Controller device.
    pub peer: DeviceId,
    /// Host device.
    pub host: DeviceId,
    /// Path type: lan / direct / relay.
    pub path: String,
    /// Relay id when relayed.
    pub relay_id: Option<String>,
    /// Session start (unix seconds).
    pub started_at: u64,
    /// Session end (unix seconds), if finished.
    pub ended_at: Option<u64>,
    /// Bytes sent by the host.
    pub bytes_out: u64,
    /// Bytes received by the host.
    pub bytes_in: u64,
    /// Authorization source.
    pub grant: GrantSource,
    /// Whether the session ended cleanly.
    pub clean_end: bool,
}

/// Issue and verify tickets with a host key.
#[derive(Debug)]
pub struct TicketSigner {
    host: DeviceId,
    key: DeviceKey,
}

impl TicketSigner {
    /// Create a signer for the given host key.
    pub fn new(key: DeviceKey) -> Self {
        let host = key.device_id();
        Self { host, key }
    }

    /// Host device id.
    pub fn host(&self) -> DeviceId {
        self.host
    }

    /// Sign a ticket body (fills `host` and `version`).
    pub fn sign(&self, mut body: TicketBody) -> Result<Ticket, AuthzError> {
        body.version = 1;
        body.host = self.host;
        let encoded = encode(&body)?;
        Ok(Ticket {
            signature: self.key.sign(&encoded).to_vec(),
            body,
        })
    }

    /// Issue a ready-to-use ticket.
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        &self,
        peer: DeviceId,
        scope: Scope,
        ticket_id: [u8; 16],
        nonce: [u8; 16],
        not_before: u64,
        expires_at: u64,
        label: impl Into<String>,
    ) -> Result<Ticket, AuthzError> {
        self.sign(TicketBody {
            version: 1,
            ticket_id,
            host: self.host,
            peer,
            scope,
            not_before,
            expires_at,
            nonce,
            label: label.into(),
        })
    }
}

/// Verify tickets against the expected host public key.
#[derive(Debug, Clone)]
pub struct TicketVerifier {
    host_public_key: [u8; 32],
}

impl TicketVerifier {
    /// Create a verifier for a host public key.
    pub fn new(host_public_key: [u8; 32]) -> Self {
        Self { host_public_key }
    }

    /// Verify a ticket for `peer` at time `now` (unix seconds) and return the
    /// session grant it carries.
    pub fn verify(
        &self,
        ticket: &Ticket,
        peer: DeviceId,
        now: u64,
    ) -> Result<SessionGrant, AuthzError> {
        if ticket.body.host
            != DeviceId::from_public_key_bytes(&self.host_public_key)
                .map_err(|_| AuthzError::Malformed)?
        {
            return Err(AuthzError::Malformed);
        }
        if ticket.body.peer != peer {
            return Err(AuthzError::WrongAudience);
        }
        if now < ticket.body.not_before {
            return Err(AuthzError::NotYetValid);
        }
        if now > ticket.body.expires_at {
            return Err(AuthzError::Expired);
        }
        let encoded = encode(&ticket.body)?;
        let sig: [u8; 64] = ticket
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| AuthzError::Malformed)?;
        sglink_identity::verify(&self.host_public_key, &encoded, &sig)
            .map_err(|_| AuthzError::BadSignature)?;
        Ok(SessionGrant {
            peer,
            scope: ticket.body.scope,
            source: GrantSource::Ticket,
        })
    }
}

impl SessionGrant {
    /// Enforce the scope for a requested capability.
    pub fn require(&self, requested: Scope) -> Result<(), AuthzError> {
        let ok = (!requested.view || self.scope.view)
            && (!requested.control || self.scope.control)
            && (!requested.files || self.scope.files)
            && (!requested.clipboard || self.scope.clipboard)
            && (!requested.audio || self.scope.audio);
        if ok {
            Ok(())
        } else {
            Err(AuthzError::ScopeViolation)
        }
    }
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, AuthzError> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).map_err(|_| AuthzError::Malformed)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (DeviceKey, DeviceKey, TicketSigner, TicketVerifier) {
        let host = DeviceKey::from_seed([1u8; 32]);
        let peer = DeviceKey::from_seed([2u8; 32]);
        let verifier = TicketVerifier::new(host.public_key_bytes());
        let signer = TicketSigner::new(host);
        (DeviceKey::from_seed([1u8; 32]), peer, signer, verifier)
    }

    #[test]
    fn ticket_roundtrip_and_scope() {
        let (_host, peer, signer, verifier) = fixture();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        let grant = verifier.verify(&ticket, peer.device_id(), 150).unwrap();
        grant
            .require(Scope {
                view: true,
                ..Scope::default()
            })
            .unwrap();
        assert!(
            grant
                .require(Scope {
                    control: true,
                    ..Scope::default()
                })
                .is_err()
        );
    }

    #[test]
    fn expired_and_wrong_audience_are_rejected() {
        let (_host, peer, signer, verifier) = fixture();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::FULL,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        assert!(matches!(
            verifier.verify(&ticket, peer.device_id(), 201),
            Err(AuthzError::Expired)
        ));
        let stranger = DeviceKey::from_seed([9u8; 32]);
        assert!(matches!(
            verifier.verify(&ticket, stranger.device_id(), 150),
            Err(AuthzError::WrongAudience)
        ));
    }

    #[test]
    fn tampered_ticket_is_rejected() {
        let (_host, peer, signer, verifier) = fixture();
        let mut ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        ticket.body.scope.control = true;
        assert!(matches!(
            verifier.verify(&ticket, peer.device_id(), 150),
            Err(AuthzError::BadSignature)
        ));
    }
}
