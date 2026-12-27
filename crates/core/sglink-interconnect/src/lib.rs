// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink interconnect mode (long-lived, low-disturbance peer link).
//!
//! Unlike remote mode, interconnect mode does not take over the peer: it
//! forwards notifications, messages, clipboard content, files and media
//! between paired devices. Every capability is opt-in and defaults to off
//! for sensitive items.

use serde::{Deserialize, Serialize};
pub mod channel;

use sglink_identity::DeviceId;
use thiserror::Error;

/// Per-peer capability switches (defaults are deliberately conservative).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterconnectSettings {
    /// Clipboard text/image sync.
    pub clipboard: bool,
    /// File transfer.
    pub files: bool,
    /// Notification forwarding.
    pub notifications: bool,
    /// SMS/message sync.
    pub messages: bool,
    /// Call state forwarding.
    pub calls: bool,
    /// Photo gallery access.
    pub photos: bool,
    /// Camera sharing.
    pub camera: bool,
}

impl Default for InterconnectSettings {
    fn default() -> Self {
        // Only the least sensitive capabilities are on by default.
        Self {
            clipboard: true,
            files: true,
            notifications: true,
            messages: false,
            calls: false,
            photos: false,
            camera: false,
        }
    }
}

/// A file offered by the peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    /// File name (already sanitized by the sender).
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// BLAKE3 hash of the content, hex encoded, when known.
    pub blake3: Option<String>,
}

/// Notification payload forwarded to the peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvent {
    /// Application package/name.
    pub app: String,
    /// Title text.
    pub title: String,
    /// Body text.
    pub body: String,
    /// Unix milliseconds.
    pub posted_at_ms: u64,
}

/// Events exchanged in interconnect mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterconnectEvent {
    /// Clipboard text.
    ClipboardText(String),
    /// A file is being offered.
    FileOffer(FileOffer),
    /// Notification forwarded from the phone.
    Notification(NotificationEvent),
    /// A short message (SMS/chat) forwarded from the phone.
    Message {
        sender: String,
        body: String,
        received_at_ms: u64,
    },
    /// Call state changed.
    Call { number: String, state: CallState },
    /// The peer toggled one of its capabilities.
    Capabilities(InterconnectSettings),
    /// Battery level report from the phone.
    Battery { level_percent: u8, charging: bool },
    /// Connectivity report from the phone.
    Connectivity {
        online: bool,
        network: Option<String>,
    },
    /// Media control request (PC -> phone).
    MediaControl(MediaAction),
    /// Ring the phone.
    FindPhone,
    /// Share a URL/file link from PC to phone.
    ShareUrl(String),
    /// Ask the phone to dismiss a mirrored notification.
    DismissNotification { id: String },
    /// Simple reachability ping (both directions).
    Ping { message: String },
    /// Start of a file transfer: name/size/hash.
    FileStart {
        /// Sender-assigned transfer id.
        transfer_id: u32,
        /// Sanitized file name.
        name: String,
        /// Total size in bytes.
        size: u64,
        /// BLAKE3 hash of the whole file, hex (optional for small streams).
        blake3: Option<String>,
    },
    /// One chunk of a file transfer.
    FileChunk {
        /// Transfer id from FileStart.
        transfer_id: u32,
        /// Byte offset of this chunk.
        offset: u64,
        /// Chunk payload (<= 64 KiB in practice).
        data: Vec<u8>,
    },
    /// End of a file transfer.
    FileEnd {
        /// Transfer id from FileStart.
        transfer_id: u32,
    },
    /// Cancel a transfer.
    FileCancel {
        /// Transfer id to cancel.
        transfer_id: u32,
    },
}

/// Incremental BLAKE3 hasher state for a single incoming transfer.
#[derive(Debug)]
pub struct FileReceiver {
    name: String,
    expected_size: u64,
    expected_hash: Option<String>,
    received: u64,
    hasher: blake3::Hasher,
    bytes: Vec<u8>,
}

/// Errors while receiving a file.
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    /// A chunk arrived out of order or for the wrong transfer.
    #[error("unexpected file chunk")]
    UnexpectedChunk,
    /// Final size does not match FileStart.
    #[error("size mismatch: expected {expected}, got {received}")]
    SizeMismatch {
        /// Declared size.
        expected: u64,
        /// Received bytes.
        received: u64,
    },
    /// Hash does not match FileStart.
    #[error("hash mismatch")]
    HashMismatch,
}

impl FileReceiver {
    /// Start receiving a transfer.
    pub fn new(name: String, size: u64, blake3: Option<String>) -> Self {
        Self {
            name,
            expected_size: size,
            expected_hash: blake3,
            received: 0,
            hasher: blake3::Hasher::new(),
            bytes: Vec::new(),
        }
    }

    /// Feed one chunk; chunks must arrive in increasing offset order.
    pub fn push(&mut self, transfer_id: u32, offset: u64, data: &[u8]) -> Result<(), FileError> {
        let _ = transfer_id;
        if offset != self.received {
            return Err(FileError::UnexpectedChunk);
        }
        self.hasher.update(data);
        self.received += data.len() as u64;
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    /// Finish and verify; returns the complete file bytes.
    pub fn finish(mut self) -> Result<(String, Vec<u8>), FileError> {
        if self.received != self.expected_size {
            return Err(FileError::SizeMismatch {
                expected: self.expected_size,
                received: self.received,
            });
        }
        let actual = self.hasher.finalize();
        let actual_hex = data_encoding::HEXLOWER.encode(actual.as_bytes());
        if let Some(expected) = &self.expected_hash
            && !expected.eq_ignore_ascii_case(&actual_hex)
        {
            return Err(FileError::HashMismatch);
        }
        let bytes = std::mem::take(&mut self.bytes);
        let name = std::mem::take(&mut self.name);
        Ok((name, bytes))
    }

    /// Bytes received so far.
    pub fn received(&self) -> u64 {
        self.received
    }
}

/// Which side of a PC <-> phone interconnect link this device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkRole {
    /// Desktop/laptop (Windows, Linux, macOS).
    Pc,
    /// Phone/tablet (Android, iOS, HarmonyOS).
    Phone,
}

/// Capabilities a phone link may expose to the PC side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneCapabilities {
    /// Notification mirroring (phone -> PC).
    pub notifications: bool,
    /// Clipboard text/image sync (both ways).
    pub clipboard: bool,
    /// File transfer (both ways).
    pub files: bool,
    /// SMS read/send (Android).
    pub sms: bool,
    /// Call state mirroring (Android).
    pub calls: bool,
    /// Contacts search (Android).
    pub contacts: bool,
    /// Photo gallery browsing.
    pub photos: bool,
    /// Camera sharing.
    pub camera: bool,
    /// Media playback control (MPRIS-like).
    pub media_control: bool,
    /// Remote input (PC keyboard/mouse -> phone).
    pub remote_input: bool,
    /// Ring my phone.
    pub find_phone: bool,
    /// Battery level reporting.
    pub battery: bool,
    /// Network connectivity reporting.
    pub connectivity: bool,
}

impl PhoneCapabilities {
    /// Conservative defaults for a fresh phone link (sensitive channels off).
    pub fn safe_defaults() -> Self {
        Self {
            notifications: true,
            clipboard: true,
            files: true,
            sms: false,
            calls: false,
            contacts: false,
            photos: false,
            camera: false,
            media_control: true,
            remote_input: false,
            find_phone: true,
            battery: true,
            connectivity: true,
        }
    }

    /// Android exposes the richest set (SMS/calls/contacts/camera subject to
    /// runtime permissions).
    pub fn android() -> Self {
        Self {
            sms: true,
            calls: true,
            contacts: true,
            photos: true,
            camera: true,
            remote_input: true,
            ..Self::safe_defaults()
        }
    }

    /// iOS limits background channels; notifications and files are the core.
    pub fn ios() -> Self {
        Self {
            sms: false,
            calls: false,
            contacts: false,
            photos: true,
            camera: false,
            remote_input: false,
            ..Self::safe_defaults()
        }
    }

    /// HarmonyOS NAPI shell: notifications, files, clipboard, media, battery.
    pub fn harmony() -> Self {
        Self {
            sms: false,
            calls: false,
            contacts: false,
            photos: true,
            camera: false,
            remote_input: false,
            ..Self::safe_defaults()
        }
    }
}

/// Render the capability list for a discovered phone as the event stream PCs consume.
impl PhoneCapabilities {
    /// Convert to the advertised event (sent once after pairing).
    pub fn to_event(self) -> InterconnectEvent {
        InterconnectEvent::Capabilities(InterconnectSettings {
            clipboard: self.clipboard,
            files: self.files,
            notifications: self.notifications,
            messages: self.sms,
            calls: self.calls,
            photos: self.photos,
            camera: self.camera,
        })
    }
}

/// Media control actions sent from the PC to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaAction {
    /// Toggle play/pause.
    PlayPause,
    /// Next track.
    Next,
    /// Previous track.
    Previous,
    /// Volume up.
    VolumeUp,
    /// Volume down.
    VolumeDown,
}

/// Handshake payload for an interconnect link (`t = "interconnect.hello"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterconnectHello {
    /// Protocol version of the interconnect channel.
    pub version: u16,
    /// Which side this device is.
    pub role: LinkRole,
    /// Short device id (32 hex chars in string form for readability).
    pub device_id: String,
    /// Display name.
    pub name: String,
    /// Basic link switches.
    pub settings: InterconnectSettings,
    /// Phone-specific capabilities (PC side may use defaults).
    pub phone: PhoneCapabilities,
}

impl InterconnectHello {
    /// Envelope message type.
    pub const TYPE: &'static str = "interconnect.hello";

    /// Current protocol version.
    pub const VERSION: u16 = 1;

    /// Build a hello for this device.
    pub fn new(role: LinkRole, device_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            version: Self::VERSION,
            role,
            device_id: device_id.into(),
            name: name.into(),
            settings: InterconnectSettings::default(),
            phone: PhoneCapabilities::safe_defaults(),
        }
    }

    /// Whether the advertises `capability` via the settings/phone model.
    pub fn supports_notifications(&self) -> bool {
        self.settings.notifications
    }
}

/// Capability update (`t = "interconnect.capabilities"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityUpdate {
    /// Basic link switches.
    pub settings: InterconnectSettings,
    /// Phone-specific capabilities.
    pub phone: PhoneCapabilities,
}

impl CapabilityUpdate {
    /// Envelope message type.
    pub const TYPE: &'static str = "interconnect.capabilities";
}

/// LAN discovery announcement (`t = "interconnect.discovery"`).
///
/// Sent over UDP broadcast/multicast (and mDNS TXT for `_sglink._udp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryAnnouncement {
    /// Discovery format version.
    pub version: u16,
    /// Short device id (hex).
    pub device_id: String,
    /// Display name.
    pub name: String,
    /// Which side this device is.
    pub role: LinkRole,
    /// TCP/QUIC listening port for the interconnect transport (0 = unknown).
    pub port: u16,
    /// Basic link switches advertised.
    pub settings: InterconnectSettings,
    /// Phone-specific capabilities advertised.
    pub phone: PhoneCapabilities,
}

impl DiscoveryAnnouncement {
    /// Current discovery format version.
    pub const VERSION: u16 = 1;
    /// UDP port used for broadcast discovery (KDE-Connect compatible style).
    pub const UDP_PORT: u16 = 1716;
    /// mDNS service type.
    pub const MDNS_SERVICE: &'static str = "_sglink._udp";

    /// Build an announcement for this device.
    pub fn new(
        role: LinkRole,
        device_id: impl Into<String>,
        name: impl Into<String>,
        port: u16,
    ) -> Self {
        Self {
            version: Self::VERSION,
            device_id: device_id.into(),
            name: name.into(),
            role,
            port,
            settings: InterconnectSettings::default(),
            phone: PhoneCapabilities::safe_defaults(),
        }
    }

    /// Whether this announcement speaks a version we understand.
    pub fn is_compatible(&self) -> bool {
        self.version == Self::VERSION
    }
}

/// Minimal UDP discovery socket (sync std; usable from PC shell and Android via FFI).
///
/// The caller owns the policy (broadcast interval, multicast group); this type
/// only encodes/decodes `DiscoveryAnnouncement` frames.
#[derive(Debug)]
pub struct DiscoverySocket {
    socket: std::net::UdpSocket,
}

impl DiscoverySocket {
    /// Bind on `0.0.0.0:port` (port 0 = ephemeral) with broadcast enabled.
    pub fn bind(port: u16) -> std::io::Result<Self> {
        let socket = std::net::UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    /// Local port actually bound.
    pub fn local_port(&self) -> std::io::Result<u16> {
        Ok(self.socket.local_addr()?.port())
    }

    /// Send an announcement to `target` (e.g. `255.255.255.255:1716`).
    pub fn announce(
        &self,
        announcement: &DiscoveryAnnouncement,
        target: std::net::SocketAddr,
    ) -> std::io::Result<usize> {
        let mut cbor = Vec::new();
        ciborium::into_writer(announcement, &mut cbor)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        self.socket.send_to(&cbor, target)
    }

    /// Non-blocking receive of one announcement.
    pub fn poll(&self) -> std::io::Result<Option<(DiscoveryAnnouncement, std::net::SocketAddr)>> {
        let mut buf = [0u8; 2048];
        match self.socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                let announcement = ciborium::from_reader(&buf[..len]).map_err(|e| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
                })?;
                Ok(Some((announcement, from)))
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err),
        }
    }
}

/// Call state exposed to the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallState {
    /// Incoming call ringing.
    Ringing,
    /// Call answered.
    Active,
    /// Call ended.
    Ended,
    /// Call missed.
    Missed,
}

/// Interconnect errors.
#[derive(Debug, Error)]
pub enum InterconnectError {
    /// The capability is disabled by the peer or locally.
    #[error("capability disabled: {0}")]
    Disabled(&'static str),
    /// The peer is not paired.
    #[error("peer not paired")]
    UnknownPeer,
    /// Encoding failed.
    #[error("encoding failed")]
    Encode,
}

/// One interconnect link to a paired peer.
#[derive(Debug)]
pub struct InterconnectLink {
    peer: DeviceId,
    settings: InterconnectSettings,
}

impl InterconnectLink {
    /// Create a link with the given settings.
    pub fn new(peer: DeviceId, settings: InterconnectSettings) -> Self {
        Self { peer, settings }
    }

    /// The peer this link belongs to.
    pub fn peer(&self) -> DeviceId {
        self.peer
    }

    /// Current settings.
    pub fn settings(&self) -> InterconnectSettings {
        self.settings
    }

    /// Update settings (host policy may override later).
    pub fn set_settings(&mut self, settings: InterconnectSettings) {
        self.settings = settings;
    }

    /// Check that the capability required by `event` is enabled.
    pub fn check(&self, event: &InterconnectEvent) -> Result<(), InterconnectError> {
        let ok = match event {
            InterconnectEvent::ClipboardText(_) => self.settings.clipboard,
            InterconnectEvent::FileOffer(_) => self.settings.files,
            InterconnectEvent::Notification(_) => self.settings.notifications,
            InterconnectEvent::Message { .. } => self.settings.messages,
            InterconnectEvent::Call { .. } => self.settings.calls,
            InterconnectEvent::Capabilities(_) => true,
            InterconnectEvent::Battery { .. } => self.settings.notifications,
            InterconnectEvent::Connectivity { .. } => self.settings.notifications,
            InterconnectEvent::MediaControl(_) => true,
            InterconnectEvent::FindPhone => true,
            InterconnectEvent::ShareUrl(_) => self.settings.files,
            InterconnectEvent::DismissNotification { .. } => self.settings.notifications,
            InterconnectEvent::Ping { .. } => true,
            InterconnectEvent::FileStart { .. }
            | InterconnectEvent::FileChunk { .. }
            | InterconnectEvent::FileEnd { .. }
            | InterconnectEvent::FileCancel { .. } => self.settings.files,
        };
        if ok {
            Ok(())
        } else {
            Err(InterconnectError::Disabled("event capability"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_identity::DeviceKey;

    fn peer() -> DeviceId {
        DeviceKey::from_seed([5u8; 32]).device_id()
    }

    #[test]
    fn sensitive_capabilities_are_off_by_default() {
        let s = InterconnectSettings::default();
        assert!(!s.messages);
        assert!(!s.calls);
        assert!(s.clipboard);
    }

    #[test]
    fn phone_profiles_differ() {
        assert!(PhoneCapabilities::android().sms);
        assert!(!PhoneCapabilities::ios().sms);
        assert!(PhoneCapabilities::harmony().photos);
        assert!(PhoneCapabilities::safe_defaults().files);
    }

    #[test]
    fn discovery_socket_loopback() {
        let a = DiscoverySocket::bind(0).expect("bind a");
        let b = DiscoverySocket::bind(0).expect("bind b");
        let target = std::net::SocketAddr::from(([127, 0, 0, 1], b.local_port().unwrap()));
        let announce = DiscoveryAnnouncement::new(
            LinkRole::Phone,
            "00112233445566778899aabbccddeeff",
            "pixel",
            19176,
        );
        a.announce(&announce, target).expect("announce");
        let mut received = None;
        for _ in 0..50 {
            if let Some(pair) = b.poll().expect("poll") {
                received = Some(pair);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (decoded, from) = received.expect("announcement received");
        assert_eq!(decoded, announce);
        assert_eq!(from.ip(), std::net::Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn discovery_roundtrip() {
        let announce = DiscoveryAnnouncement::new(
            LinkRole::Pc,
            "00112233445566778899aabbccddeeff",
            "desk",
            19176,
        );
        let mut cbor = Vec::new();
        ciborium::into_writer(&announce, &mut cbor).unwrap();
        let decoded: DiscoveryAnnouncement = ciborium::from_reader(&cbor[..]).unwrap();
        assert_eq!(decoded, announce);
        assert!(decoded.is_compatible());
        assert_eq!(DiscoveryAnnouncement::UDP_PORT, 1716);
    }

    #[test]
    fn hello_roundtrip() {
        let hello =
            InterconnectHello::new(LinkRole::Phone, "00112233445566778899aabbccddeeff", "pixel");
        let mut cbor = Vec::new();
        ciborium::into_writer(&hello, &mut cbor).unwrap();
        let decoded: InterconnectHello = ciborium::from_reader(&cbor[..]).unwrap();
        assert_eq!(decoded, hello);
        assert_eq!(decoded.version, InterconnectHello::VERSION);
        assert_eq!(decoded.role, LinkRole::Phone);
    }

    #[test]
    fn new_events_roundtrip() {
        let events = [
            InterconnectEvent::Battery {
                level_percent: 87,
                charging: true,
            },
            InterconnectEvent::Connectivity {
                online: true,
                network: Some("wifi".into()),
            },
            InterconnectEvent::MediaControl(MediaAction::PlayPause),
            InterconnectEvent::FindPhone,
            InterconnectEvent::ShareUrl("https://example.com".into()),
            InterconnectEvent::DismissNotification { id: "n1".into() },
            InterconnectEvent::Ping {
                message: "hi".into(),
            },
        ];
        for event in events {
            let mut cbor = Vec::new();
            ciborium::into_writer(&event, &mut cbor).unwrap();
            let decoded: InterconnectEvent = ciborium::from_reader(&cbor[..]).unwrap();
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn disabled_capability_is_rejected() {
        let link = InterconnectLink::new(peer(), InterconnectSettings::default());
        let msg = InterconnectEvent::Message {
            sender: "a".into(),
            body: "b".into(),
            received_at_ms: 1,
        };
        assert!(matches!(
            link.check(&msg),
            Err(InterconnectError::Disabled(_))
        ));
        let clip = InterconnectEvent::ClipboardText("hello".into());
        link.check(&clip).unwrap();
    }
}
