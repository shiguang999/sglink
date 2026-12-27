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

// --- Interconnect link over TCP (ArkTS / Node) ---------------------------
//
// Links are addressed by a small integer id (not an OS fd) so the JS side never
// owns a raw file descriptor; streams live in a process-wide registry.

use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};

use sglink_interconnect::channel::{
    Inbound, Link, LinkMessage, receive_inbound, send_file_raw, write_message,
};
use sglink_interconnect::{
    InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent, PhoneCapabilities,
};

fn links() -> &'static Mutex<HashMap<u32, TcpStream>> {
    static LINKS: LazyLock<Mutex<HashMap<u32, TcpStream>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    &LINKS
}

fn next_link_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Open a TCP interconnect link; returns a link id (positive) or negative on error.
#[napi]
pub fn link_open(host: String, port: u16) -> i32 {
    match TcpStream::connect((host.as_str(), port)) {
        Ok(stream) => {
            // Poll must not block forever: 100 ms read timeout maps to "idle".
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(100)));
            let id = next_link_id();
            links().lock().expect("link registry").insert(id, stream);
            id as i32
        }
        Err(_) => -1,
    }
}

/// Close a link id.
#[napi]
pub fn link_close(id: i32) -> i32 {
    if id <= 0 {
        return -1;
    }
    links().lock().expect("link registry").remove(&(id as u32));
    0
}

fn with_stream<R>(id: i32, action: impl FnOnce(&mut TcpStream) -> R, fallback: R) -> R {
    if id <= 0 {
        return fallback;
    }
    let mut guard = links().lock().expect("link registry");
    match guard.get_mut(&(id as u32)) {
        Some(stream) => action(stream),
        None => fallback,
    }
}

/// Perform the handshake (role 0=PC, 1=phone); returns 0 on success.
#[napi]
pub fn link_handshake(id: i32, role: u32, device_id_hex: String, name: String) -> i32 {
    let role = if role == 0 {
        LinkRole::Pc
    } else {
        LinkRole::Phone
    };
    let mut hello = InterconnectHello::new(role, device_id_hex, name);
    hello.phone = PhoneCapabilities::android();
    with_stream(
        id,
        |stream| match Link::handshake(stream, &hello) {
            Ok(_) => 0,
            Err(_) => -2,
        },
        -1,
    )
}

fn send_event(id: i32, event: InterconnectEvent) -> i32 {
    with_stream(
        id,
        |stream| match write_message(stream, &LinkMessage::Event(event)) {
            Ok(()) => 0,
            Err(_) => -2,
        },
        -1,
    )
}

/// Send clipboard text.
#[napi]
pub fn link_send_clipboard(id: i32, text: String) -> i32 {
    send_event(id, InterconnectEvent::ClipboardText(text))
}

/// Send a notification event.
#[napi]
pub fn link_send_notification(id: i32, app: String, title: String, body: String) -> i32 {
    send_event(
        id,
        InterconnectEvent::Notification(NotificationEvent {
            app,
            title,
            body,
            posted_at_ms: 0,
        }),
    )
}

/// Send battery state.
#[napi]
pub fn link_send_battery(id: i32, level_percent: u32, charging: bool) -> i32 {
    send_event(
        id,
        InterconnectEvent::Battery {
            level_percent: level_percent.min(100) as u8,
            charging,
        },
    )
}

/// Send a local file.
#[napi]
pub fn link_send_file(id: i32, path: String) -> i32 {
    with_stream(
        id,
        |stream| match send_file_raw(stream, std::path::Path::new(&path), 21) {
            Ok(_) => 0,
            Err(_) => -2,
        },
        -1,
    )
}

/// Poll one inbound item: "event:<debug>" / "file:<path>:<size>", or null when idle.
#[napi]
pub fn link_poll(id: i32, save_dir: String) -> Option<String> {
    with_stream(
        id,
        |stream| match receive_inbound(stream, Some(std::path::Path::new(&save_dir))) {
            Ok(Some(Inbound::Event(event))) => Some(format!("event:{event:?}")),
            Ok(Some(Inbound::Input(event))) => Some(format!("input:{event:?}")),
            Ok(Some(Inbound::Chat(message))) => {
                Some(format!("chat:{}:{}", message.sender, message.body))
            }
            Ok(Some(Inbound::Media(packet))) => Some(format!(
                "media:{}:{}x{}:{}",
                packet.codec,
                packet.width,
                packet.height,
                packet.payload.len()
            )),
            Ok(Some(Inbound::File { path, size, .. })) => {
                Some(format!("file:{}:{size}", path.display()))
            }
            Ok(None) => None,
            Err(sglink_interconnect::channel::ChannelError::Io(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(_) => None,
        },
        None,
    )
}

/// Platform detection helper for the ArkTS shell (HarmonyOS vs desktop Node).
#[napi]
pub fn show_platform() -> String {
    if cfg!(target_env = "ohos") {
        "ohos".to_string()
    } else if cfg!(target_os = "android") {
        "android".to_string()
    } else if cfg!(target_os = "ios") {
        "ios".to_string()
    } else {
        "desktop".to_string()
    }
}
