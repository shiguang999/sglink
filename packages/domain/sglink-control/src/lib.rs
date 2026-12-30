// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 控制面（M1 骨架）。
//!
//! 职责：
//! - 设备注册：设备证明其短 id 由其公钥派生
//! - 票据记录：主机提交已签名的邀请票据；控制面用主机公钥
//!   校验它们，记录下来并可以撤销
//! - 审计日志：只追加的会话/授权事件（有界，保存在内存）
//!
//! 持久化：每次修改后原子写入单个 JSON 快照。
//! 本 crate 保持传输无关；`main.rs` 通过 HTTP 暴露它。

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

/// (ticket_id, revoked_at) 与 (device_id, revoked_at) 对。
pub type RevocationList = (Vec<(String, u64)>, Vec<(String, u64)>);

/// 内嵌管理控制台（单页，无外部资源）。
const ADMIN_HTML: &str = include_str!("admin.html");

/// 内存/快照中保留的最多审计条目数。
pub const MAX_AUDIT_ENTRIES: usize = 4096;

/// 控制面错误。
#[derive(Debug, Error)]
pub enum ControlError {
    /// 无效的 hex/base64 输入。
    #[error("invalid input: {0}")]
    Input(String),
    /// 设备 id 不是由提供的公钥派生的。
    #[error("device id does not match public key")]
    DeviceIdMismatch,
    /// 设备未知。
    #[error("unknown device")]
    UnknownDevice,
    /// 设备已撤销。
    #[error("device revoked")]
    DeviceRevoked,
    /// 票据签名无效或票据已过期。
    #[error("invalid ticket: {0}")]
    BadTicket(String),
    /// 票据已被记录。
    #[error("ticket already recorded")]
    DuplicateTicket,
    /// 持久化失败。
    #[error("persistence error: {0}")]
    Persistence(String),
}

/// 一台已注册设备。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// 短设备 id（十六进制）。
    pub device_id: String,
    /// 长期 Ed25519 公钥（十六进制）。
    pub public_key: String,
    /// 显示名称。
    pub name: String,
    /// 设备类型：host / controller / both。
    pub kind: String,
    /// 注册时的 Unix 秒时间戳。
    pub registered_at: u64,
    /// 最近一次心跳/注册的 Unix 秒时间戳。
    #[serde(default)]
    pub last_seen_at: u64,
    /// 设备是否已撤销。
    pub revoked: bool,
    /// 撤销时的 Unix 秒时间戳（有效时为 None）。
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

/// 一张已记录的邀请票据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketRecord {
    /// 票据 id（十六进制）。
    pub ticket_id: String,
    /// 签发主机的设备 id（十六进制）。
    pub host: String,
    /// 目标对端设备 id（十六进制）。
    pub peer: String,
    /// 范围为 "view,control,..." 形式的字符串。
    pub scope: String,
    /// Unix 秒时间戳。
    pub expires_at: u64,
    /// 对 CBOR 主体的主机密钥签名（十六进制），保留用于审计。
    pub signature: String,
    /// 票据是否已撤销。
    pub revoked: bool,
    /// 撤销时的 Unix 秒时间戳（有效时为 None）。
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

/// 一条审计记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Unix 秒时间戳。
    pub at: u64,
    /// 事件类型（register/ticket/revoke/...）。
    pub kind: String,
    /// 主体设备或票据 id。
    pub subject: String,
    /// 自由格式详情（不含机密）。
    pub detail: String,
}

/// 带可选快照文件的内存存储。
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    /// 以设备 id 十六进制为键的设备表。
    pub devices: BTreeMap<String, DeviceRecord>,
    /// 以票据 id 十六进制为键的票据表。
    pub tickets: BTreeMap<String, TicketRecord>,
    /// 新记录在后的审计日志。
    pub audit: VecDeque<AuditEntry>,
}

impl Store {
    /// 将存储原子地持久化到 `path`。
    pub fn save(&self, path: &Path) -> Result<(), ControlError> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| ControlError::Persistence(e.to_string()))?;
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        std::fs::write(&tmp, &json).map_err(|e| ControlError::Persistence(e.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|e| ControlError::Persistence(e.to_string()))?;
        Ok(())
    }

    /// 从 `path` 加载存储；文件不存在时返回空存储。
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

    /// 注册（或更新）设备。设备 id 必须由该密钥派生。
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
            // 重新注册同时也是心跳：刷新可变字段。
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

    /// 撤销设备（及其票据）。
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

    /// 校验并记录以 CBOR 字节提交的、由主机签名的票据。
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

    /// 撤销一张已记录的票据。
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

    /// 在 `window_seconds` 内出现且未撤销的设备。
    pub fn online_devices(&self, window_seconds: u64) -> Vec<DeviceRecord> {
        let now = now_unix();
        self.devices
            .values()
            .filter(|d| !d.revoked && now.saturating_sub(d.last_seen_at) <= window_seconds)
            .cloned()
            .collect()
    }

    /// 自 `since`（含）起被撤销的票据/设备，附带撤销时间戳。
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

    /// 按 id 查找票据记录。
    pub fn ticket(&self, ticket_id_hex: &str) -> Option<&TicketRecord> {
        self.tickets.get(&ticket_id_hex.to_lowercase())
    }

    /// 追加一条外部审计事件（会话开始/结束报告）。
    pub fn append_audit(&mut self, kind: &str, subject: &str, detail: &str) {
        self.push_audit(kind, subject, detail.to_string());
    }

    /// 审计记录，最新在前。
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
    // 本地辅助函数，避免 ciborium 出现在本 crate 的公共 API 中。
    let mut reader = std::io::Cursor::new(bytes);
    ciborium::from_reader(&mut reader).map_err(|e| ControlError::BadTicket(e.to_string()))
}

// 供 CLI 测试路径使用的公共辅助函数：可直接校验签名。
/// 用 `public_key_hex` 校验 `message` 上的 `signature_hex`。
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
// HTTP 层
// ---------------------------------------------------------------------------

/// 共享的应用状态。
#[derive(Debug, Clone)]
pub struct AppState {
    /// 受读写锁保护的存储。
    pub store: Arc<RwLock<Store>>,
    /// 可选的快照路径（设置后每次修改后持久化）。
    pub data_file: Option<PathBuf>,
}

impl AppState {
    /// 创建状态；`data_file` 存在时加载已有快照。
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

/// `GET /` —— 最小管理控制台（设备、票据、审计）。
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
    /// Base64 编码的票据 CBOR 字节。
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

/// `GET /v1/devices/online` —— 最近 120 秒内出现过的设备。
pub async fn list_online_devices(State(state): State<AppState>) -> Json<Vec<DeviceRecord>> {
    let store = state.store.read().await;
    Json(store.online_devices(120))
}

#[derive(Debug, Deserialize)]
pub struct RevocationQuery {
    /// 仅返回在此 Unix 秒及之后被撤销的条目（默认 0 = 全部）。
    #[serde(default)]
    pub since: u64,
}

/// `GET /v1/revocations?since=...` —— 面向客户端的撤销下行。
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

/// `GET /v1/tickets` —— 所有已记录的票据。
pub async fn list_tickets(State(state): State<AppState>) -> Json<Vec<TicketRecord>> {
    let store = state.store.read().await;
    Json(store.tickets.values().cloned().collect())
}

/// `GET /v1/tickets/{id}` —— 单条票据记录（用于撤销检查）。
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

/// `POST /v1/audit` —— 追加客户端上报的事件（会话开始/结束）。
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

/// `GET /v1/interconnect` —— PC <-> 手机互联活动摘要。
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

/// 构建 HTTP 路由。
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
        // 重复项被拒绝。
        assert!(matches!(
            store.submit_ticket(&encode_ticket(&ticket)),
            Err(ControlError::DuplicateTicket)
        ));
        // 按 id 查找。
        assert_eq!(store.ticket(&record.ticket_id).unwrap().scope, "view");
        // 撤销并校验状态。
        store.revoke_ticket(&record.ticket_id).unwrap();
        assert!(store.tickets.get(&record.ticket_id).unwrap().revoked);
        // 撤销主机会撤销其票据。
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
        assert_eq!(store.online_devices(0).len(), 1); // 同一秒内的心跳仍然计数
        // 重新注册是 upsert（心跳），只保留一条记录。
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
        // 撤销主机也会出现在设备下行中。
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
        // 基本检查：校验器直接接受该票据。
        TicketVerifier::new(host.public_key_bytes())
            .verify(&ticket, peer.device_id(), now)
            .unwrap();
    }
}
