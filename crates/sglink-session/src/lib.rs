// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink session layer.
//!
//! A session is one authenticated, encrypted channel that multiplexes several
//! logical streams (control, input, clipboard, files, notifications, media).
//! Wire framing and the message envelope come from [`sglink_proto`]; the
//! concrete transport (iroh/WebRTC/WS) is abstracted behind [`Transport`] so
//! this crate stays platform-free and testable.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use sglink_authz::{AuthzError, GrantSource, Scope, SessionGrant, Ticket, TicketVerifier};
use sglink_identity::DeviceId;
use sglink_proto::{Envelope, PROTOCOL_VERSION, decode_frame, encode_frame, negotiate_version};
use thiserror::Error;

/// Logical stream inside one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum StreamKind {
    /// Control plane: hello/auth/caps/session commands.
    Ctrl = 0,
    /// Input events (low latency, reliable).
    Input = 1,
    /// Clipboard sync.
    Clipboard = 2,
    /// File transfer.
    Files = 3,
    /// Notification forwarding.
    Notify = 4,
    /// Audio stream.
    Audio = 5,
    /// Screen/video stream (datagrams in the real transport).
    Screen = 6,
}

/// One multiplexed frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFrame {
    /// Target stream.
    pub stream: StreamKind,
    /// Flags (bit 0: end of stream, bit 1: keyframe).
    pub flags: u8,
    /// Payload bytes.
    pub payload: Vec<u8>,
}

impl SessionFrame {
    /// End-of-stream flag.
    pub const FLAG_END: u8 = 0x01;
    /// Keyframe flag.
    pub const FLAG_KEY: u8 = 0x02;

    /// Build a frame.
    pub fn new(stream: StreamKind, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            stream,
            flags: 0,
            payload: payload.into(),
        }
    }

    /// Whether the end-of-stream flag is set.
    pub fn is_end(&self) -> bool {
        self.flags & Self::FLAG_END != 0
    }
}

/// Handshake hello payload, carried in a proto envelope with `t = "hello"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    /// Protocol version spoken by the sender.
    pub protocol: u32,
    /// Oldest protocol version the sender accepts.
    pub min_protocol: u32,
    /// Sender Ed25519 public key.
    pub device_key: [u8; 32],
    /// Capability strings (host/controller/screen/files/...).
    pub capabilities: Vec<String>,
    /// Human-readable device name.
    pub device_name: String,
}

impl HelloPayload {
    /// Envelope message type.
    pub const TYPE: &'static str = "hello";

    /// Hello for the running implementation.
    pub fn local(
        device_key: [u8; 32],
        capabilities: Vec<String>,
        device_name: impl Into<String>,
    ) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            min_protocol: 0,
            device_key,
            capabilities,
            device_name: device_name.into(),
        }
    }

    /// Whether `capability` was advertised.
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// Encode as a proto envelope.
    pub fn to_envelope(&self) -> Result<Envelope, SessionError> {
        Envelope::new(Self::TYPE, self).map_err(|_| SessionError::Protocol)
    }

    /// Decode from a proto envelope.
    pub fn from_envelope(envelope: &Envelope) -> Result<Self, SessionError> {
        if envelope.t != Self::TYPE {
            return Err(SessionError::Protocol);
        }
        envelope.body().map_err(|_| SessionError::Protocol)
    }
}

/// Authentication envelope body (`t = "auth"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMessage {
    /// Host-signed ticket presented by the controller.
    pub ticket: Ticket,
}

impl AuthMessage {
    /// Envelope message type.
    pub const TYPE: &'static str = "auth";

    /// Decode from a proto envelope.
    pub fn from_envelope(envelope: &Envelope) -> Result<Self, SessionError> {
        if envelope.t != Self::TYPE {
            return Err(SessionError::Protocol);
        }
        envelope.body().map_err(|_| SessionError::Protocol)
    }
}

/// Transport abstraction (implemented by iroh / WebRTC / WS adapters).
pub trait Transport {
    /// Send one encoded wire frame.
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError>;
    /// Receive the next encoded wire frame, or `None` when the peer closed.
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError>;
}

/// Transport-level failures.
#[derive(Debug, Error)]
pub enum TransportError {
    /// The connection is gone.
    #[error("transport closed")]
    Closed,
    /// Encoding/decoding failed.
    #[error("transport framing error")]
    Framing,
    /// Any backend-specific failure.
    #[error("transport error: {0}")]
    Other(String),
}

/// Session lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Created, handshake not started.
    Init,
    /// Handshake in progress.
    Handshaking,
    /// Ready to exchange streams.
    Active,
    /// Closing/closed.
    Closed,
}

/// Session errors.
#[derive(Debug, Error)]
pub enum SessionError {
    /// Frames were used in an invalid state.
    #[error("invalid state transition: {0:?} -> {1:?}")]
    InvalidTransition(SessionState, SessionState),
    /// The peer sent something unparseable or unexpected.
    #[error("protocol error")]
    Protocol,
    /// The peer does not speak a compatible protocol version.
    #[error("incompatible protocol version")]
    IncompatibleVersion,
    /// Underlying transport failed.
    #[error(transparent)]
    Transport(#[from] TransportError),
}

/// A multiplexed session over a transport.
#[derive(Debug)]
pub struct Session<T: Transport> {
    transport: T,
    state: SessionState,
    next_request_id: u64,
    negotiated_version: Option<u32>,
    pending: VecDeque<SessionFrame>,
}

impl<T: Transport> Session<T> {
    /// Create a session in `Init` state.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            state: SessionState::Init,
            next_request_id: 1,
            negotiated_version: None,
            pending: VecDeque::new(),
        }
    }

    /// Current state.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// Protocol version agreed during the handshake, if any.
    pub fn negotiated_version(&self) -> Option<u32> {
        self.negotiated_version
    }

    /// Send our hello and move to `Handshaking`.
    pub fn send_hello(&mut self, hello: &HelloPayload) -> Result<(), SessionError> {
        if self.state != SessionState::Init {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Handshaking,
            ));
        }
        let envelope = hello.to_envelope()?;
        self.send_envelope(&envelope)?;
        self.state = SessionState::Handshaking;
        Ok(())
    }

    /// Accept the peer hello, negotiate the protocol version and go `Active`.
    pub fn accept_hello(&mut self, hello: &HelloPayload) -> Result<u32, SessionError> {
        if self.state != SessionState::Handshaking && self.state != SessionState::Init {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Active,
            ));
        }
        let version =
            negotiate_version((PROTOCOL_VERSION, 0), (hello.protocol, hello.min_protocol))
                .ok_or(SessionError::IncompatibleVersion)?;
        self.negotiated_version = Some(version);
        // Authentication (ticket or interactive approval) must still happen.
        self.state = SessionState::Handshaking;
        Ok(version)
    }

    /// Present a host-signed ticket (controller side).
    pub fn send_ticket(&mut self, ticket: &sglink_authz::Ticket) -> Result<(), SessionError> {
        if self.state != SessionState::Handshaking {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Handshaking,
            ));
        }
        let envelope = Envelope::new(
            "auth",
            &AuthMessage {
                ticket: ticket.clone(),
            },
        )
        .map_err(|_| SessionError::Protocol)?;
        self.send_envelope(&envelope)
    }

    /// Verify a ticket received from the controller and activate the session
    /// (host side). `now` is unix seconds.
    pub fn accept_ticket(
        &mut self,
        ticket: &sglink_authz::Ticket,
        verifier: &TicketVerifier,
        peer: DeviceId,
        now: u64,
    ) -> Result<SessionGrant, SessionError> {
        if self.state != SessionState::Handshaking {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Handshaking,
            ));
        }
        let grant = verifier.verify(ticket, peer, now).map_err(|e| match e {
            AuthzError::Expired | AuthzError::NotYetValid | AuthzError::WrongAudience => {
                SessionError::Protocol
            }
            _ => SessionError::Protocol,
        })?;
        self.state = SessionState::Active;
        Ok(grant)
    }

    /// Controller side: mark the session active after presenting credentials
    /// (ticket sent or password accepted). The host still verifies on its side.
    pub fn finish_auth(&mut self) -> Result<(), SessionError> {
        if self.state != SessionState::Handshaking {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Handshaking,
            ));
        }
        self.state = SessionState::Active;
        Ok(())
    }

    /// Activate the session after the host user approved the controller
    /// interactively (host side).
    pub fn accept_interactive(
        &mut self,
        peer: DeviceId,
        scope: Scope,
    ) -> Result<SessionGrant, SessionError> {
        if self.state != SessionState::Handshaking {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Handshaking,
            ));
        }
        self.state = SessionState::Active;
        Ok(SessionGrant {
            peer,
            scope,
            source: GrantSource::Interactive,
        })
    }

    /// Close the session.
    pub fn close(&mut self) -> Result<(), SessionError> {
        if self.state == SessionState::Closed {
            return Ok(());
        }
        self.state = SessionState::Closed;
        Ok(())
    }

    /// Send one envelope (control plane).
    pub fn send_envelope(&mut self, envelope: &Envelope) -> Result<(), SessionError> {
        if self.state == SessionState::Closed {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Active,
            ));
        }
        let mut body = Vec::new();
        ciborium::into_writer(envelope, &mut body).map_err(|_| SessionError::Protocol)?;
        let wire = encode_frame(&body).map_err(|_| SessionError::Protocol)?;
        self.transport.send(&wire)?;
        Ok(())
    }

    /// Receive one envelope (control plane).
    pub fn recv_envelope(&mut self) -> Result<Option<Envelope>, SessionError> {
        let Some(wire) = self.transport.recv()? else {
            return Ok(None);
        };
        let (body, _) = decode_frame(&wire)
            .map_err(|_| SessionError::Protocol)?
            .ok_or(SessionError::Protocol)?;
        let envelope = ciborium::from_reader(body).map_err(|_| SessionError::Protocol)?;
        Ok(Some(envelope))
    }

    /// Send one multiplexed frame. Only allowed in `Active`.
    pub fn send(&mut self, frame: SessionFrame) -> Result<(), SessionError> {
        if self.state != SessionState::Active {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Active,
            ));
        }
        let mut body = Vec::new();
        ciborium::into_writer(&frame, &mut body).map_err(|_| SessionError::Protocol)?;
        let wire = encode_frame(&body).map_err(|_| SessionError::Protocol)?;
        self.transport.send(&wire)?;
        Ok(())
    }

    /// Receive one multiplexed frame (buffered frames are returned first).
    pub fn recv(&mut self) -> Result<Option<SessionFrame>, SessionError> {
        if let Some(frame) = self.pending.pop_front() {
            return Ok(Some(frame));
        }
        let Some(wire) = self.transport.recv()? else {
            return Ok(None);
        };
        let (body, _) = decode_frame(&wire)
            .map_err(|_| SessionError::Protocol)?
            .ok_or(SessionError::Protocol)?;
        let frame = ciborium::from_reader(body).map_err(|_| SessionError::Protocol)?;
        Ok(Some(frame))
    }

    /// Next request id for request/response messages.
    pub fn next_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct MockTransport {
        queue: VecDeque<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    impl Transport for MockTransport {
        fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            self.sent.push(frame.to_vec());
            Ok(())
        }
        fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            Ok(self.queue.pop_front())
        }
    }

    fn hello(seed: u8, caps: &[&str]) -> HelloPayload {
        HelloPayload::local(
            [seed; 32],
            caps.iter().map(|s| (*s).to_string()).collect(),
            "test",
        )
    }

    #[test]
    fn hello_envelope_roundtrip() {
        let local = hello(1, &["host", "screen"]);
        let envelope = local.to_envelope().unwrap();
        assert_eq!(envelope.t, HelloPayload::TYPE);
        assert_eq!(HelloPayload::from_envelope(&envelope).unwrap(), local);
    }

    #[test]
    fn handshake_activates_and_negotiates_version() {
        let mut session = Session::new(MockTransport::default());
        session.send_hello(&hello(1, &["host"])).unwrap();
        assert_eq!(session.state(), SessionState::Handshaking);
        let version = session.accept_hello(&hello(2, &["controller"])).unwrap();
        assert_eq!(version, PROTOCOL_VERSION);
        // 握手后仍需认证（票据或交互确认）才进入 Active。
        assert_eq!(session.state(), SessionState::Handshaking);
        let peer = sglink_identity::DeviceKey::from_seed([2u8; 32]).device_id();
        let grant = session.accept_interactive(peer, Scope::VIEW_ONLY).unwrap();
        assert_eq!(grant.source, GrantSource::Interactive);
        assert_eq!(session.state(), SessionState::Active);
    }

    #[test]
    fn frames_roundtrip_through_transport() {
        let mut session = Session::new(MockTransport::default());
        session.send_hello(&hello(1, &["host"])).unwrap();
        session.accept_hello(&hello(2, &[])).unwrap();
        let peer = sglink_identity::DeviceKey::from_seed([2u8; 32]).device_id();
        session.accept_interactive(peer, Scope::VIEW_ONLY).unwrap();

        let wire = encode_frame(&{
            let mut body = Vec::new();
            ciborium::into_writer(
                &SessionFrame::new(StreamKind::Clipboard, b"text".to_vec()),
                &mut body,
            )
            .unwrap();
            body
        })
        .unwrap();
        session.transport.queue.push_back(wire);

        let got = session.recv().unwrap().expect("frame");
        assert_eq!(got.stream, StreamKind::Clipboard);
        assert_eq!(got.payload, b"text".to_vec());
    }

    #[test]
    fn send_requires_active_state() {
        let mut session = Session::new(MockTransport::default());
        let frame = SessionFrame::new(StreamKind::Ctrl, b"hello".to_vec());
        assert!(session.send(frame).is_err());
    }

    #[test]
    fn ticket_auth_activates_session() {
        use sglink_authz::{Scope, TicketSigner};
        use sglink_identity::DeviceKey;

        let host = DeviceKey::from_seed([11u8; 32]);
        let controller = DeviceKey::from_seed([12u8; 32]);
        let signer = TicketSigner::new(DeviceKey::from_seed([11u8; 32]));
        let verifier = TicketVerifier::new(host.public_key_bytes());
        let ticket = signer
            .issue(
                controller.device_id(),
                Scope::VIEW_ONLY,
                [1u8; 16],
                [2u8; 16],
                100,
                200,
                "test",
            )
            .unwrap();

        let mut session = Session::new(MockTransport::default());
        session.send_hello(&hello(1, &["host"])).unwrap();
        session.accept_hello(&hello(2, &[])).unwrap();
        let grant = session
            .accept_ticket(&ticket, &verifier, controller.device_id(), 150)
            .unwrap();
        assert_eq!(grant.scope, Scope::VIEW_ONLY);
        assert_eq!(session.state(), SessionState::Active);
    }

    #[test]
    fn incompatible_version_is_rejected() {
        let mut session = Session::new(MockTransport::default());
        session.send_hello(&hello(1, &[])).unwrap();
        let mut remote = hello(2, &[]);
        remote.min_protocol = PROTOCOL_VERSION + 5;
        assert!(matches!(
            session.accept_hello(&remote),
            Err(SessionError::IncompatibleVersion)
        ));
    }
}
