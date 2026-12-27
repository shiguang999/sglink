// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink control plane (M1 skeleton).
//!
//! Responsibilities:
//! - device registration: a device proves its short id derives from its public key
//! - ticket records: hosts submit signed invite tickets; the control plane verifies
//!   them against the host public key, records them and can revoke them
//! - audit log: append-only session/authorization events (bounded, in memory)
//!
//! Persistence: a single JSON snapshot written atomically after mutations.
//! This crate stays transport-agnostic; `main.rs` exposes it over HTTP.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sglink_authz::{Scope, Ticket, TicketVerifier};
use sglink_identity::{DeviceId, verify};
use thiserror::Error;
use tokio::sync::RwLock;

/// (ticket_id, revoked_at) and (device_id, revoked_at) pairs.
pub type RevocationList = (Vec<(String, u64)>, Vec<(String, u64)>);

/// Embedded admin console (single page, no external assets).
const ADMIN_HTML: &str = include_str!("admin.html");

/// Maximum audit entries kept in memory/snapshot.
pub const MAX_AUDIT_ENTRIES: usize = 4096;

/// Control plane errors.
#[derive(Debug, Error)]
pub enum ControlError {
    /// Invalid hex/base64 input.
    #[error("invalid input: {0}")]
    Input(String),
    /// Device id does not derive from the supplied public key.
    #[error("device id does not match public key")]
    DeviceIdMismatch,
    /// Device unknown.
    #[error("unknown device")]
    UnknownDevice,
    /// Device revoked.
    #[error("device revoked")]
    DeviceRevoked,
    /// Ticket signature invalid or ticket expired.
    #[error("invalid ticket: {0}")]
    BadTicket(String),
    /// Ticket already recorded.
    #[error("ticket already recorded")]
    DuplicateTicket,
    /// Persistence failure.
    #[error("persistence error: {0}")]
    Persistence(String),
}

/// One registered device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Short device id (hex).
    pub device_id: String,
    /// Long-term Ed25519 public key (hex).
    pub public_key: String,
    /// Display name.
    pub name: String,
    /// Device kind: host / controller / both.
    pub kind: String,
    /// Unix seconds when registered.
    pub registered_at: u64,
    /// Unix seconds of the last heartbeat/registration.
    #[serde(default)]
    pub last_seen_at: u64,
    /// Whether the device is revoked.
    pub revoked: bool,
    /// Unix seconds when revoked (None while active).
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

/// One recorded invite ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketRecord {
    /// Ticket id (hex).
    pub ticket_id: String,
    /// Issuing host device id (hex).
    pub host: String,
    /// Target peer device id (hex).
    pub peer: String,
    /// Scope rendered as "view,control,...".
    pub scope: String,
    /// Unix seconds.
    pub expires_at: u64,
    /// Host key signature (hex) over the CBOR body, retained for audit.
    pub signature: String,
    /// Whether the ticket was revoked.
    pub revoked: bool,
    /// Unix seconds when revoked (None while active).
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

/// One audit entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Unix seconds.
    pub at: u64,
    /// Event kind (register/ticket/revoke/...).
    pub kind: String,
    /// Subject device or ticket id.
    pub subject: String,
    /// Free-form detail (no secrets).
    pub detail: String,
}

/// In-memory store with an optional snapshot file.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    /// Devices by device id hex.
    pub devices: BTreeMap<String, DeviceRecord>,
    /// Tickets by ticket id hex.
    pub tickets: BTreeMap<String, TicketRecord>,
    /// Newest-last audit log.
    pub audit: VecDeque<AuditEntry>,
}

impl Store {
    /// Persist the store to `path` atomically.
    pub fn save(&self, path: &Path) -> Result<(), ControlError> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| ControlError::Persistence(e.to_string()))?;
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        std::fs::write(&tmp, &json).map_err(|e| ControlError::Persistence(e.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|e| ControlError::Persistence(e.to_string()))?;
        Ok(())
    }

    /// Load a store from `path`, or an empty store when the file is absent.
    pub fn load(path: &Path) -> Result<Self, ControlError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| ControlError::Persistence(e.to_string()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(ControlError::Persistence(err.to_string())),
        }
    }

    fn push_audit(&mut self, kind: &str, subject: &str, detail: String) {
        self.audit.push_back(AuditEntry {
            at: now_unix(),
            kind: kind.to_string(),
            subject: subject.to_string(),
            detail,
        });
        while self.audit.len() > MAX_AUDIT_ENTRIES {
            self.audit.pop_front();
        }
    }

    /// Register (or update) a device. The device id must derive from the key.
    pub fn register(
        &mut self,
        device_id_hex: &str,
        public_key_hex: &str,
        name: &str,
        kind: &str,
    ) -> Result<DeviceRecord, ControlError> {
        let key = decode_32(public_key_hex)?;
        let expected = DeviceId::from_public_key_bytes(&key)
            .map_err(|_| ControlError::Input("invalid public key".into()))?;
        if expected.to_hex() != device_id_hex.to_lowercase() {
            return Err(ControlError::DeviceIdMismatch);
        }
        let record = DeviceRecord {
            device_id: expected.to_hex(),
            public_key: hex(&key),
            name: name.to_string(),
            kind: kind.to_string(),
            registered_at: now_unix(),
            last_seen_at: now_unix(),
            revoked: false,
            revoked_at: None,
        };
        if let Some(existing) = self.devices.get_mut(&record.device_id) {
            // Re-registration doubles as a heartbeat: refresh mutable fields.
            existing.last_seen_at = record.last_seen_at;
            existing.name = record.name.clone();
            existing.kind = record.kind.clone();
            existing.revoked = false;
            let updated = existing.clone();
            self.push_audit(
                "heartbeat",
                &record.device_id,
                "registration refreshed".into(),
            );
            return Ok(updated);
        }
        self.devices
            .insert(record.device_id.clone(), record.clone());
        self.push_audit(
            "register",
            &record.device_id,
            format!("name={name} kind={kind}"),
        );
        Ok(record)
    }

    /// Revoke a device (and its tickets).
    pub fn revoke_device(&mut self, device_id_hex: &str) -> Result<(), ControlError> {
        let Some(device) = self.devices.get_mut(&device_id_hex.to_lowercase()) else {
            return Err(ControlError::UnknownDevice);
        };
        device.revoked = true;
        device.revoked_at = Some(now_unix());
        let id = device.device_id.clone();
        for ticket in self.tickets.values_mut() {
            if ticket.host == id && !ticket.revoked {
                ticket.revoked = true;
                ticket.revoked_at = Some(now_unix());
            }
        }
        self.push_audit("revoke_device", &id, "device revoked".into());
        Ok(())
    }

    /// Verify and record a host-signed ticket submitted as CBOR bytes.
    pub fn submit_ticket(&mut self, cbor: &[u8]) -> Result<TicketRecord, ControlError> {
        let ticket: Ticket = ciborium_from_cbor(cbor)?;
        let id = hex(&ticket.body.ticket_id);
        if self.tickets.contains_key(&id) {
            return Err(ControlError::DuplicateTicket);
        }
        let host_id = ticket.body.host.to_hex();
        let host = self
            .devices
            .get(&host_id)
            .ok_or(ControlError::UnknownDevice)?;
        if host.revoked {
            return Err(ControlError::DeviceRevoked);
        }
        let key = decode_32(&host.public_key)?;
        let verifier = TicketVerifier::new(key);
        let grant = verifier
            .verify(&ticket, ticket.body.peer, now_unix())
            .map_err(|e| ControlError::BadTicket(e.to_string()))?;
        let record = TicketRecord {
            ticket_id: id.clone(),
            host: host_id.clone(),
            peer: ticket.body.peer.to_hex(),
            scope: scope_names(&grant.scope),
            expires_at: ticket.body.expires_at,
            signature: hex(&ticket.signature),
            revoked: false,
            revoked_at: None,
        };
        self.tickets.insert(id.clone(), record.clone());
        self.push_audit(
            "ticket",
            &id,
            format!("host={host_id} peer={}", record.peer),
        );
        Ok(record)
    }

    /// Revoke a recorded ticket.
    pub fn revoke_ticket(&mut self, ticket_id_hex: &str) -> Result<(), ControlError> {
        let Some(ticket) = self.tickets.get_mut(&ticket_id_hex.to_lowercase()) else {
            return Err(ControlError::Input("unknown ticket".into()));
        };
        ticket.revoked = true;
        ticket.revoked_at = Some(now_unix());
        let id = ticket.ticket_id.clone();
        self.push_audit("revoke_ticket", &id, "ticket revoked".into());
        Ok(())
    }

    /// Devices seen within `window_seconds` and not revoked.
    pub fn online_devices(&self, window_seconds: u64) -> Vec<DeviceRecord> {
        let now = now_unix();
        self.devices
            .values()
            .filter(|d| !d.revoked && now.saturating_sub(d.last_seen_at) <= window_seconds)
            .cloned()
            .collect()
    }

    /// Revoked tickets/devices since `since` (inclusive), with revoke timestamps.
    pub fn revocations(&self, since: u64) -> RevocationList {
        let tickets = self
            .tickets
            .values()
            .filter_map(|t| t.revoked_at.map(|at| (t.ticket_id.clone(), at)))
            .filter(|(_, at)| *at >= since)
            .collect();
        let devices = self
            .devices
            .values()
            .filter_map(|d| d.revoked_at.map(|at| (d.device_id.clone(), at)))
            .filter(|(_, at)| *at >= since)
            .collect();
        (tickets, devices)
    }

    /// Look up a ticket record by id.
    pub fn ticket(&self, ticket_id_hex: &str) -> Option<&TicketRecord> {
        self.tickets.get(&ticket_id_hex.to_lowercase())
    }

    /// Append an external audit event (session start/end reports).
    pub fn append_audit(&mut self, kind: &str, subject: &str, detail: &str) {
        self.push_audit(kind, subject, detail.to_string());
    }

    /// Audit entries, newest first.
    pub fn recent_audit(&self, limit: usize) -> Vec<AuditEntry> {
        self.audit
            .iter()
            .rev()
            .take(limit.min(MAX_AUDIT_ENTRIES))
            .cloned()
            .collect()
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

fn decode_32(text: &str) -> Result<[u8; 32], ControlError> {
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(text.trim().as_bytes())
        .map_err(|_| ControlError::Input("invalid hex".into()))?;
    bytes
        .try_into()
        .map_err(|_| ControlError::Input("expected 32 bytes".into()))
}

fn scope_names(scope: &Scope) -> String {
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

fn ciborium_from_cbor<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, ControlError> {
    // Local helper so the crate keeps ciborium out of its public API surface.
    let mut reader = std::io::Cursor::new(bytes);
    ciborium::from_reader(&mut reader).map_err(|e| ControlError::BadTicket(e.to_string()))
}

// Public helper for the CLI test path: allow verifying a signature directly.
/// Verify `signature_hex` over `message` with `public_key_hex`.
pub fn verify_signature(
    public_key_hex: &str,
    message: &[u8],
    signature_hex: &str,
) -> Result<(), ControlError> {
    let key = decode_32(public_key_hex)?;
    let sig_bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(signature_hex.as_bytes())
        .map_err(|_| ControlError::Input("invalid signature hex".into()))?;
    let sig: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| ControlError::Input("expected 64 bytes".into()))?;
    verify(&key, message, &sig).map_err(|_| ControlError::BadTicket("signature".into()))
}

// ---------------------------------------------------------------------------
// HTTP layer
// ---------------------------------------------------------------------------

/// Shared application state.
#[derive(Debug, Clone)]
pub struct AppState {
    /// Store guarded by a read/write lock.
    pub store: Arc<RwLock<Store>>,
    /// Optional snapshot path (persist after mutations when set).
    pub data_file: Option<PathBuf>,
}

impl AppState {
    /// Create state, loading an existing snapshot when `data_file` exists.
    pub fn new(data_file: Option<PathBuf>) -> Result<Self, ControlError> {
        let store = match &data_file {
            Some(path) => Store::load(path)?,
            None => Store::default(),
        };
        Ok(Self {
            store: Arc::new(RwLock::new(store)),
            data_file,
        })
    }

    async fn persist(&self) {
        if let Some(path) = &self.data_file {
            let store = self.store.read().await;
            if let Err(err) = store.save(path) {
                eprintln!("persist failed: {err}");
            }
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    device_id: String,
    public_key: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_kind")]
    kind: String,
}

fn default_kind() -> String {
    "both".to_string()
}

#[derive(Debug, Serialize)]
pub struct ErrorBody {
    error: String,
}

fn error(status: StatusCode, err: ControlError) -> (StatusCode, Json<ErrorBody>) {
    (
        status,
        Json(ErrorBody {
            error: err.to_string(),
        }),
    )
}

/// `GET /` — minimal admin console (devices, tickets, audit).
pub async fn admin_console() -> axum::response::Html<&'static str> {
    axum::response::Html(ADMIN_HTML)
}

/// `GET /health`
pub async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok", "service": "sglink-control"}))
}

/// `POST /v1/devices`
pub async fn register_device(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<DeviceRecord>), (StatusCode, Json<ErrorBody>)> {
    let mut store = state.store.write().await;
    match store.register(&req.device_id, &req.public_key, &req.name, &req.kind) {
        Ok(record) => {
            drop(store);
            state.persist().await;
            Ok((StatusCode::CREATED, Json(record)))
        }
        Err(err) => Err(match err {
            ControlError::DeviceIdMismatch => error(StatusCode::BAD_REQUEST, err),
            other => error(StatusCode::BAD_REQUEST, other),
        }),
    }
}

/// `GET /v1/devices`
pub async fn list_devices(State(state): State<AppState>) -> Json<Vec<DeviceRecord>> {
    let store = state.store.read().await;
    Json(store.devices.values().cloned().collect())
}

/// `POST /v1/devices/{id}/revoke`
pub async fn revoke_device(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorBody>)> {
    let mut store = state.store.write().await;
    match store.revoke_device(&id) {
        Ok(()) => {
            drop(store);
            state.persist().await;
            Ok(Json(serde_json::json!({"revoked": id})))
        }
        Err(err) => Err(error(StatusCode::NOT_FOUND, err)),
    }
}

#[derive(Debug, Deserialize)]
pub struct TicketRequest {
    /// Base64 ticket CBOR bytes.
    ticket: String,
}

/// `POST /v1/tickets`
pub async fn submit_ticket(
    State(state): State<AppState>,
    Json(req): Json<TicketRequest>,
) -> Result<(StatusCode, Json<TicketRecord>), (StatusCode, Json<ErrorBody>)> {
    let bytes = data_encoding::BASE64
        .decode(req.ticket.trim().as_bytes())
        .map_err(|_| {
            error(
                StatusCode::BAD_REQUEST,
                ControlError::Input("ticket must be base64".into()),
            )
        })?;
    let mut store = state.store.write().await;
    match store.submit_ticket(&bytes) {
        Ok(record) => {
            drop(store);
            state.persist().await;
            Ok((StatusCode::CREATED, Json(record)))
        }
        Err(err) => Err(match err {
            ControlError::DuplicateTicket => error(StatusCode::CONFLICT, err),
            ControlError::UnknownDevice => error(StatusCode::NOT_FOUND, err),
            other => error(StatusCode::BAD_REQUEST, other),
        }),
    }
}

/// `POST /v1/tickets/{id}/revoke`
pub async fn revoke_ticket(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorBody>)> {
    let mut store = state.store.write().await;
    match store.revoke_ticket(&id) {
        Ok(()) => {
            drop(store);
            state.persist().await;
            Ok(Json(serde_json::json!({"revoked": id})))
        }
        Err(err) => Err(error(StatusCode::NOT_FOUND, err)),
    }
}

/// `GET /v1/devices/online` — devices seen in the last 120 seconds.
pub async fn list_online_devices(State(state): State<AppState>) -> Json<Vec<DeviceRecord>> {
    let store = state.store.read().await;
    Json(store.online_devices(120))
}

#[derive(Debug, Deserialize)]
pub struct RevocationQuery {
    /// Only entries revoked at/after this unix second (default 0 = all).
    #[serde(default)]
    pub since: u64,
}

/// `GET /v1/revocations?since=...` — revocation downlink for clients.
pub async fn revocations(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<RevocationQuery>,
) -> Json<serde_json::Value> {
    let store = state.store.read().await;
    let (tickets, devices) = store.revocations(query.since);
    Json(serde_json::json!({
        "now": now_unix(),
        "tickets": tickets,
        "devices": devices,
    }))
}

/// `GET /v1/tickets` — all recorded tickets.
pub async fn list_tickets(State(state): State<AppState>) -> Json<Vec<TicketRecord>> {
    let store = state.store.read().await;
    Json(store.tickets.values().cloned().collect())
}

/// `GET /v1/tickets/{id}` — one ticket record (for revocation checks).
pub async fn get_ticket(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<TicketRecord>, (StatusCode, Json<ErrorBody>)> {
    let store = state.store.read().await;
    match store.ticket(&id) {
        Some(record) => Ok(Json(record.clone())),
        None => Err(error(
            StatusCode::NOT_FOUND,
            ControlError::Input("unknown ticket".into()),
        )),
    }
}

#[derive(Debug, Deserialize)]
pub struct AuditRequest {
    kind: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    detail: String,
}

/// `POST /v1/audit` — append a client-reported event (session start/end).
pub async fn append_audit(
    State(state): State<AppState>,
    Json(req): Json<AuditRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorBody>)> {
    if req.kind.is_empty() || req.kind.len() > 64 || req.detail.len() > 512 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            ControlError::Input("invalid audit entry".into()),
        ));
    }
    let mut store = state.store.write().await;
    store.append_audit(&req.kind, &req.subject, &req.detail);
    drop(store);
    state.persist().await;
    Ok(Json(serde_json::json!({"recorded": req.kind})))
}

/// `GET /v1/interconnect` — summary of PC <-> phone interconnect activity.
pub async fn interconnect_nodes(State(state): State<AppState>) -> Json<serde_json::Value> {
    let store = state.store.read().await;
    let mut notifications = 0u64;
    let mut scale: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for entry in store.audit.iter() {
        match entry.kind.as_str() {
            "phone_notification" => notifications += 1,
            "ticket_accepted" | "ticket_rejected" => {
                *scale.entry(entry.kind.clone()).or_insert(0) += 1;
            }
            _ => {}
        }
    }
    Json(serde_json::json!({
        "notifications": notifications,
        "tickets": scale,
        "recent": store.recent_audit(20).into_iter().filter(|e| e.kind.starts_with("phone_") || e.kind.starts_with("ticket_")).collect::<Vec<_>>(),
    }))
}

/// `GET /v1/audit?limit=100`
pub async fn audit(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<AuditQuery>,
) -> Json<Vec<AuditEntry>> {
    let store = state.store.read().await;
    Json(store.recent_audit(query.limit.unwrap_or(100)))
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    limit: Option<usize>,
}

/// Build the HTTP router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(admin_console))
        .route("/health", get(health))
        .route("/v1/devices", get(list_devices).post(register_device))
        .route("/v1/devices/online", get(list_online_devices))
        .route("/v1/devices/{id}/revoke", post(revoke_device))
        .route("/v1/tickets", get(list_tickets).post(submit_ticket))
        .route("/v1/tickets/{id}", get(get_ticket))
        .route("/v1/tickets/{id}/revoke", post(revoke_ticket))
        .route("/v1/audit", get(audit).post(append_audit))
        .route("/v1/revocations", get(revocations))
        .route("/v1/interconnect", get(interconnect_nodes))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_authz::{TicketSigner, TicketVerifier};
    use sglink_identity::DeviceKey;

    fn encode_ticket(ticket: &Ticket) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(ticket, &mut out).unwrap();
        out
    }

    #[test]
    fn register_rejects_mismatched_device_id() {
        let key = DeviceKey::from_seed([7u8; 32]);
        let mut store = Store::default();
        assert!(matches!(
            store.register("deadbeef", &hex(&key.public_key_bytes()), "pc", "host"),
            Err(ControlError::DeviceIdMismatch)
        ));
        let record = store
            .register(
                &key.device_id().to_hex(),
                &hex(&key.public_key_bytes()),
                "pc",
                "host",
            )
            .unwrap();
        assert_eq!(record.device_id, key.device_id().to_hex());
        assert_eq!(store.recent_audit(10).len(), 1);
    }

    #[test]
    fn ticket_submission_verifies_and_revokes() {
        let host = DeviceKey::from_seed([8u8; 32]);
        let peer = DeviceKey::from_seed([9u8; 32]);
        let mut store = Store::default();
        store
            .register(
                &host.device_id().to_hex(),
                &hex(&host.public_key_bytes()),
                "host",
                "host",
            )
            .unwrap();
        let signer = TicketSigner::new(DeviceKey::from_seed([8u8; 32]));
        let now = now_unix();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [1u8; 16],
                [2u8; 16],
                now - 10,
                now + 600,
                "invite",
            )
            .unwrap();
        let record = store.submit_ticket(&encode_ticket(&ticket)).unwrap();
        assert_eq!(record.scope, "view");
        assert!(!record.revoked);
        // Duplicate rejected.
        assert!(matches!(
            store.submit_ticket(&encode_ticket(&ticket)),
            Err(ControlError::DuplicateTicket)
        ));
        // Lookup by id.
        assert_eq!(store.ticket(&record.ticket_id).unwrap().scope, "view");
        // Revoke and verify state.
        store.revoke_ticket(&record.ticket_id).unwrap();
        assert!(store.tickets.get(&record.ticket_id).unwrap().revoked);
        // Revoking the host revokes its tickets.
        store.revoke_device(&host.device_id().to_hex()).unwrap();
        assert!(
            store
                .devices
                .get(&host.device_id().to_hex())
                .unwrap()
                .revoked
        );
    }

    #[test]
    fn heartbeat_updates_online_state() {
        let key = DeviceKey::from_seed([12u8; 32]);
        let mut store = Store::default();
        let id = key.device_id().to_hex();
        store
            .register(&id, &hex(&key.public_key_bytes()), "pc", "both")
            .unwrap();
        assert_eq!(store.online_devices(120).len(), 1);
        assert_eq!(store.online_devices(0).len(), 1); // same-second heartbeat still counts
        // Re-register is an upsert (heartbeat) and keeps one record.
        store
            .register(&id, &hex(&key.public_key_bytes()), "pc-renamed", "both")
            .unwrap();
        assert_eq!(store.devices.len(), 1);
        assert_eq!(store.devices[&id].name, "pc-renamed");
        assert!(store.recent_audit(10).iter().any(|e| e.kind == "heartbeat"));
        store.revoke_device(&id).unwrap();
        assert_eq!(store.online_devices(120).len(), 0);
    }

    #[test]
    fn revocations_are_listed_with_timestamps() {
        let host = DeviceKey::from_seed([61u8; 32]);
        let peer = DeviceKey::from_seed([62u8; 32]);
        let mut store = Store::default();
        store
            .register(
                &host.device_id().to_hex(),
                &hex(&host.public_key_bytes()),
                "host",
                "host",
            )
            .unwrap();
        let signer = TicketSigner::new(DeviceKey::from_seed([61u8; 32]));
        let now = now_unix();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [3u8; 16],
                [4u8; 16],
                now,
                now + 600,
                "revoke",
            )
            .unwrap();
        let record = store.submit_ticket(&encode_ticket(&ticket)).unwrap();
        store.revoke_ticket(&record.ticket_id).unwrap();
        let (tickets, devices) = store.revocations(0);
        assert_eq!(tickets.len(), 1);
        assert_eq!(tickets[0].0, record.ticket_id);
        assert!(devices.is_empty());
        // Revoking the host also appears in the device downlink.
        store.revoke_device(&host.device_id().to_hex()).unwrap();
        let (_, devices) = store.revocations(0);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].0, host.device_id().to_hex());
    }

    #[test]
    fn external_audit_entries_are_appended() {
        let mut store = Store::default();
        store.append_audit("session_start", "peer-1", "controller connected");
        store.append_audit("session_end", "peer-1", "controller disconnected");
        let recent = store.recent_audit(2);
        assert_eq!(recent[0].kind, "session_end");
        assert_eq!(recent[1].kind, "session_start");
    }

    #[test]
    fn ticket_from_unknown_host_is_rejected() {
        let host = DeviceKey::from_seed([10u8; 32]);
        let peer = DeviceKey::from_seed([11u8; 32]);
        let mut store = Store::default();
        let signer = TicketSigner::new(DeviceKey::from_seed([10u8; 32]));
        let now = now_unix();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [1u8; 16],
                [2u8; 16],
                now,
                now + 60,
                "x",
            )
            .unwrap();
        assert!(matches!(
            store.submit_ticket(&encode_ticket(&ticket)),
            Err(ControlError::UnknownDevice)
        ));
        // Sanity: the verifier accepts the ticket directly.
        TicketVerifier::new(host.public_key_bytes())
            .verify(&ticket, peer.device_id(), now)
            .unwrap();
    }
}
