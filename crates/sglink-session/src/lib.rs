// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink session layer.
//!
//! A session is one authenticated, encrypted channel that multiplexes several
//! logical streams (control, input, clipboard, files, notifications, media).
//! The transport (iroh/WebRTC/WS) is abstracted behind [`Transport`] so this
//! crate stays platform-free and testable.
//!
//! This is the M1 skeleton: framing/multiplexing and the state machine are
//! defined here; concrete transports are wired in later milestones.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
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

/// Transport abstraction (implemented by iroh / WebRTC / WS adapters).
pub trait Transport {
    /// Send one encoded frame.
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError>;
    /// Receive the next encoded frame, or `None` when the peer closed.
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
    /// The peer sent something unparseable.
    #[error("protocol error")]
    Protocol,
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
    pending: VecDeque<SessionFrame>,
}

impl<T: Transport> Session<T> {
    /// Create a session in `Init` state.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            state: SessionState::Init,
            next_request_id: 1,
            pending: VecDeque::new(),
        }
    }

    /// Current state.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// Transition to `Active` (called after a successful handshake).
    pub fn mark_active(&mut self) -> Result<(), SessionError> {
        self.transition(SessionState::Active)
    }

    /// Close the session.
    pub fn close(&mut self) -> Result<(), SessionError> {
        self.transition(SessionState::Closed)
    }

    /// Send one frame. Only allowed in `Active`.
    pub fn send(&mut self, frame: SessionFrame) -> Result<(), SessionError> {
        if self.state != SessionState::Active {
            return Err(SessionError::InvalidTransition(
                self.state,
                SessionState::Active,
            ));
        }
        let out = cbor_encode(&frame)?;
        self.transport.send(&out)?;
        Ok(())
    }

    /// Receive one frame (buffered frames are returned first).
    pub fn recv(&mut self) -> Result<Option<SessionFrame>, SessionError> {
        if let Some(frame) = self.pending.pop_front() {
            return Ok(Some(frame));
        }
        match self.transport.recv()? {
            None => Ok(None),
            Some(bytes) => {
                let frame: SessionFrame = cbor_decode(&bytes).ok_or(SessionError::Protocol)?;
                Ok(Some(frame))
            }
        }
    }

    /// Next request id for request/response messages.
    pub fn next_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        id
    }

    fn transition(&mut self, next: SessionState) -> Result<(), SessionError> {
        let allowed = matches!(
            (self.state, next),
            (SessionState::Init, SessionState::Handshaking)
                | (SessionState::Init, SessionState::Closed)
                | (SessionState::Handshaking, SessionState::Active)
                | (SessionState::Handshaking, SessionState::Closed)
                | (SessionState::Active, SessionState::Closed)
        );
        if !allowed {
            return Err(SessionError::InvalidTransition(self.state, next));
        }
        self.state = next;
        Ok(())
    }
}

fn cbor_encode<T: Serialize>(value: &T) -> Result<Vec<u8>, SessionError> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).map_err(|_| SessionError::Protocol)?;
    Ok(out)
}

fn cbor_decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Option<T> {
    ciborium::from_reader(bytes).ok()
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

    #[test]
    fn send_requires_active_state() {
        let mut session = Session::new(MockTransport::default());
        let frame = SessionFrame::new(StreamKind::Ctrl, b"hello".to_vec());
        assert!(session.send(frame.clone()).is_err());
        session.transition(SessionState::Handshaking).unwrap();
        session.mark_active().unwrap();
        session.send(frame).unwrap();
    }

    #[test]
    fn frames_roundtrip_through_transport() {
        let mut session = Session::new(MockTransport::default());
        session.transition(SessionState::Handshaking).unwrap();
        session.mark_active().unwrap();

        let incoming =
            cbor_encode(&SessionFrame::new(StreamKind::Clipboard, b"text".to_vec())).unwrap();
        session.transport.queue.push_back(incoming);
        let got = session.recv().unwrap().expect("frame");
        assert_eq!(got.stream, StreamKind::Clipboard);
        assert_eq!(got.payload, b"text".to_vec());
    }

    #[test]
    fn invalid_transition_is_rejected() {
        let mut session = Session::new(MockTransport::default());
        assert!(session.mark_active().is_err());
        session.close().unwrap();
    }
}
