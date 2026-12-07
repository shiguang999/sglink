// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interconnect link establishment over a byte-stream transport.
//!
//! Wire layout matches the SgLink protocol: `uleb128(len) || CBOR payload`,
//! where the payload is either an interconnect message (hello / capabilities)
//! or an event frame. Kept transport-agnostic: any `Read + Write` works, so the
//! same code runs over TCP today and QUIC/iroh streams later.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use crate::{
    CapabilityUpdate, DiscoveryAnnouncement, InterconnectEvent, InterconnectHello, LinkRole,
};

/// Maximum frame payload accepted on an interconnect link (256 KiB).
pub const MAX_INTERCONNECT_FRAME: usize = 256 * 1024;

/// Errors raised while establishing or using a link.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// Underlying I/O failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Peer spoke an unsupported version or malformed frame.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The peer's capabilities do not allow this event.
    #[error("event not permitted by negotiated capabilities")]
    NotPermitted,
    /// Link closed by the peer.
    #[error("peer closed the link")]
    Closed,
}

/// One message on an interconnect link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", content = "b")]
pub enum LinkMessage {
    /// Handshake with role/identity/capabilities.
    Hello(InterconnectHello),
    /// Capability change after pairing.
    Capabilities(CapabilityUpdate),
    /// An interconnect event (notification/clipboard/file/...).
    Event(InterconnectEvent),
    /// LAN discovery announcement (usable on a discovery socket too).
    Discovery(DiscoveryAnnouncement),
    /// Acknowledged keepalive.
    Pong(String),
}

impl LinkMessage {
    /// Encode as a LEB128-length-prefixed CBOR frame.
    pub fn to_frame(&self) -> Result<Vec<u8>, ChannelError> {
        let mut body = Vec::new();
        ciborium::into_writer(self, &mut body)
            .map_err(|e| ChannelError::Protocol(e.to_string()))?;
        if body.len() > MAX_INTERCONNECT_FRAME {
            return Err(ChannelError::Protocol("frame too large".into()));
        }
        let mut out = Vec::with_capacity(body.len() + 4);
        let mut len = body.len();
        loop {
            let byte = (len & 0x7f) as u8;
            len >>= 7;
            if len == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decode from a LEB128-length-prefixed CBOR frame (exact frame, no extra bytes).
    pub fn from_frame(frame: &[u8]) -> Result<Self, ChannelError> {
        let mut cursor = 0usize;
        let mut len: usize = 0;
        let mut shift = 0u32;
        loop {
            if cursor >= frame.len() || shift > 28 {
                return Err(ChannelError::Protocol("bad frame prefix".into()));
            }
            let byte = frame[cursor];
            cursor += 1;
            len |= ((byte & 0x7f) as usize) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        if len > MAX_INTERCONNECT_FRAME || cursor + len != frame.len() {
            return Err(ChannelError::Protocol("bad frame length".into()));
        }
        ciborium::from_reader(&frame[cursor..]).map_err(|e| ChannelError::Protocol(e.to_string()))
    }
}

/// Write one message to `writer`.
pub fn write_message<W: Write>(writer: &mut W, message: &LinkMessage) -> Result<(), ChannelError> {
    writer.write_all(&message.to_frame()?)?;
    writer.flush()?;
    Ok(())
}

/// Read one message from `reader`; `Ok(None)` on clean EOF.
pub fn read_message<R: Read>(reader: &mut R) -> Result<Option<LinkMessage>, ChannelError> {
    let mut len: usize = 0;
    let mut shift = 0u32;
    let mut first = true;
    loop {
        let mut byte = [0u8; 1];
        match reader.read(&mut byte) {
            Ok(0) if first => return Ok(None),
            Ok(0) => return Err(ChannelError::Closed),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ChannelError::Io(err)),
        }
        first = false;
        len |= ((byte[0] & 0x7f) as usize) << shift;
        if byte[0] & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return Err(ChannelError::Protocol("frame prefix too long".into()));
        }
    }
    if len > MAX_INTERCONNECT_FRAME {
        return Err(ChannelError::Protocol("frame too large".into()));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    ciborium::from_reader(&body[..]).map_err(|e| ChannelError::Protocol(e.to_string()))
}

/// Negotiated interconnect link state.
#[derive(Debug, Clone)]
pub struct Link {
    /// Local role.
    pub local: LinkRole,
    /// Peer role.
    pub peer_role: LinkRole,
    /// Peer hello as received.
    pub peer: InterconnectHello,
}

impl Link {
    /// Complete the handshake over an already-connected stream: send our hello
    /// first, then read the peer's hello.
    pub fn handshake<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
    ) -> Result<Self, ChannelError> {
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        Self::accept_hello(stream, local_hello)
    }

    /// Responder side: read the peer hello first, then send ours.
    pub fn handshake_responder<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
    ) -> Result<Self, ChannelError> {
        let link = Self::accept_hello(stream, local_hello)?;
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        Ok(link)
    }

    fn accept_hello<S: Read>(
        stream: &mut S,
        local_hello: &InterconnectHello,
    ) -> Result<Self, ChannelError> {
        let message = read_message(stream)?
            .ok_or_else(|| ChannelError::Protocol("peer closed during handshake".into()))?;
        let LinkMessage::Hello(peer) = message else {
            return Err(ChannelError::Protocol("expected hello".into()));
        };
        if peer.version != InterconnectHello::VERSION {
            return Err(ChannelError::Protocol(format!(
                "unsupported interconnect version {}",
                peer.version
            )));
        }
        Ok(Self {
            local: local_hello.role,
            peer_role: peer.role,
            peer,
        })
    }

    /// Send an event when the negotiated peer capabilities allow it.
    pub fn send_event<S: Write>(
        &self,
        stream: &mut S,
        event: &InterconnectEvent,
    ) -> Result<(), ChannelError> {
        let allowed = match event {
            InterconnectEvent::ClipboardText(_) => self.peer.phone.clipboard,
            InterconnectEvent::FileOffer(_) => self.peer.phone.files,
            InterconnectEvent::Notification(_) => self.peer.phone.notifications,
            InterconnectEvent::Message { .. } => self.peer.phone.sms,
            InterconnectEvent::Call { .. } => self.peer.phone.calls,
            InterconnectEvent::MediaControl(_) => self.peer.phone.media_control,
            InterconnectEvent::FindPhone => self.peer.phone.find_phone,
            InterconnectEvent::Battery { .. } => true,
            InterconnectEvent::Connectivity { .. } => true,
            InterconnectEvent::Capabilities(_) => true,
            InterconnectEvent::ShareUrl(_) => self.peer.phone.files,
            InterconnectEvent::DismissNotification { .. } => self.peer.phone.notifications,
            InterconnectEvent::Ping { .. } => true,
        };
        if !allowed {
            return Err(ChannelError::NotPermitted);
        }
        write_message(stream, &LinkMessage::Event(event.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InterconnectSettings, PhoneCapabilities};

    fn hello(role: LinkRole, phone: PhoneCapabilities) -> InterconnectHello {
        let mut hello = InterconnectHello::new(role, "00112233445566778899aabbccddeeff", "dev");
        hello.phone = phone;
        hello.settings = InterconnectSettings::default();
        hello
    }

    #[test]
    fn frame_roundtrip_all_messages() {
        let messages = [
            LinkMessage::Hello(hello(LinkRole::Pc, PhoneCapabilities::safe_defaults())),
            LinkMessage::Event(InterconnectEvent::ClipboardText("hello".into())),
            LinkMessage::Event(InterconnectEvent::Battery {
                level_percent: 42,
                charging: false,
            }),
            LinkMessage::Pong("keepalive".into()),
            LinkMessage::Discovery(DiscoveryAnnouncement::new(LinkRole::Phone, "aa", "p", 1)),
        ];
        for message in messages {
            let frame = message.to_frame().unwrap();
            assert_eq!(LinkMessage::from_frame(&frame).unwrap(), message);
        }
    }

    #[test]
    fn bad_frames_are_rejected() {
        assert!(LinkMessage::from_frame(&[]).is_err());
        assert!(LinkMessage::from_frame(&[0x7f]).is_err());
        // Declared length larger than the buffer.
        assert!(LinkMessage::from_frame(&[10, 1, 2]).is_err());
    }

    #[test]
    fn handshake_and_capability_gating() {
        let mut phone = hello(LinkRole::Phone, PhoneCapabilities::safe_defaults());
        phone.phone.clipboard = true;
        phone.phone.files = false;
        let pc = hello(LinkRole::Pc, PhoneCapabilities::safe_defaults());

        // PC sends its hello, phone replies with its own; simulate by feeding the
        // PC the phone hello bytes from a stream (write side is discarded).
        let mut wire = Vec::new();
        write_message(&mut wire, &LinkMessage::Hello(phone.clone())).unwrap();
        struct ReadOnly<'a>(&'a [u8]);
        impl std::io::Read for ReadOnly<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.len().min(buf.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        impl std::io::Write for ReadOnly<'_> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let link = Link::handshake(&mut ReadOnly(&wire), &pc).unwrap();
        assert_eq!(link.peer_role, LinkRole::Phone);

        let mut sink = Vec::new();
        link.send_event(&mut sink, &InterconnectEvent::ClipboardText("x".into()))
            .unwrap();
        assert!(matches!(
            link.send_event(
                &mut sink,
                &InterconnectEvent::FileOffer(crate::FileOffer {
                    name: "a".into(),
                    size: 1,
                    blake3: None
                })
            ),
            Err(ChannelError::NotPermitted)
        ));
    }
}
