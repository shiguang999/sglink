// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink interconnect mode (long-lived, low-disturbance peer link).
//!
//! Unlike remote mode, interconnect mode does not take over the peer: it
//! forwards notifications, messages, clipboard content, files and media
//! between paired devices. Every capability is opt-in and defaults to off
//! for sensitive items.

use serde::{Deserialize, Serialize};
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
