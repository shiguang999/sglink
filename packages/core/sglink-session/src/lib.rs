// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 会话层。
//!
//! 一次会话是一个经过认证与加密的通道，复用多条
//! 逻辑流（控制、输入、剪贴板、文件、通知、媒体）。
//! 线路分帧与消息信封来自 [`sglink_proto`]；
//! 具体传输（iroh/WebRTC/WS）抽象在 [`Transport`] 之后，因此
//! 本 crate 保持与平台无关、可测试。

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use sglink_authz::{AuthzError, GrantSource, Scope, SessionGrant, Ticket, TicketVerifier};
use sglink_identity::DeviceId;
use sglink_proto::{Envelope, PROTOCOL_VERSION, decode_frame, encode_frame, negotiate_version};
use thiserror::Error;

/// 会话内的一条逻辑流。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum StreamKind {
    /// 控制面：hello/auth/caps/会话命令。
    Ctrl = 0,
    /// 输入事件（低延迟、可靠）。
    Input = 1,
    /// 剪贴板同步。
    Clipboard = 2,
    /// 文件传输。
    Files = 3,
    /// 通知转发。
    Notify = 4,
    /// 音频流。
    Audio = 5,
    /// 屏幕/视频流（在真实传输中走数据报）。
    Screen = 6,
}

/// 一个复用帧。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFrame {
    /// 目标流。
    pub stream: StreamKind,
    /// 标志位（bit 0：流结束，bit 1：关键帧）。
    pub flags: u8,
    /// payload 字节。
    pub payload: Vec<u8>,
}

impl SessionFrame {
    /// 流结束标志。
    pub const FLAG_END: u8 = 0x01;
    /// 关键帧标志。
    pub const FLAG_KEY: u8 = 0x02;

    /// 构造一个帧。
    pub fn new(stream: StreamKind, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            stream,
            flags: 0,
            payload: payload.into(),
        }
    }

    /// 是否置位了流结束标志。
    pub fn is_end(&self) -> bool {
        self.flags & Self::FLAG_END != 0
    }
}

/// 握手 hello payload，放在 `t = "hello"` 的 proto 信封中。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloPayload {
    /// 发送方使用的协议版本。
    pub protocol: u32,
    /// 发送方接受的最旧协议版本。
    pub min_protocol: u32,
    /// 发送方的 Ed25519 公钥。
    pub device_key: [u8; 32],
    /// 能力字符串（host/controller/screen/files/...）。
    pub capabilities: Vec<String>,
    /// 人类可读的设备名称。
    pub device_name: String,
}

impl HelloPayload {
    /// 信封消息类型。
    pub const TYPE: &'static str = "hello";

    /// 当前实现使用的 hello。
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

    /// 是否声明了 `capability`。
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// 编码为 proto 信封。
    pub fn to_envelope(&self) -> Result<Envelope, SessionError> {
        Envelope::new(Self::TYPE, self).map_err(|_| SessionError::Protocol)
    }

    /// 从 proto 信封解码。
    pub fn from_envelope(envelope: &Envelope) -> Result<Self, SessionError> {
        if envelope.t != Self::TYPE {
            return Err(SessionError::Protocol);
        }
        envelope.body().map_err(|_| SessionError::Protocol)
    }
}

/// 认证信封主体（`t = "auth"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMessage {
    /// 控制端出示的宿主签名票据。
    pub ticket: Ticket,
}

impl AuthMessage {
    /// 信封消息类型。
    pub const TYPE: &'static str = "auth";

    /// 从 proto 信封解码。
    pub fn from_envelope(envelope: &Envelope) -> Result<Self, SessionError> {
        if envelope.t != Self::TYPE {
            return Err(SessionError::Protocol);
        }
        envelope.body().map_err(|_| SessionError::Protocol)
    }
}

/// 传输抽象（由 iroh / WebRTC / WS 适配器实现）。
pub trait Transport {
    /// 发送一个编码后的线路帧。
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError>;
    /// 接收下一个编码后的线路帧；对端关闭时返回 `None`。
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError>;
}

/// 传输层失败。
#[derive(Debug, Error)]
pub enum TransportError {
    /// 连接已不存在。
    #[error("transport closed")]
    Closed,
    /// 编码/解码失败。
    #[error("transport framing error")]
    Framing,
    /// 任意后端特有的失败。
    #[error("transport error: {0}")]
    Other(String),
}

/// 会话生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// 已创建，尚未开始握手。
    Init,
    /// 握手进行中。
    Handshaking,
    /// 可以交换流了。
    Active,
    /// 正在关闭/已关闭。
    Closed,
}

/// 会话错误。
#[derive(Debug, Error)]
pub enum SessionError {
    /// 在无效状态下使用了帧。
    #[error("invalid state transition: {0:?} -> {1:?}")]
    InvalidTransition(SessionState, SessionState),
    /// 对端发送了无法解析或意外的东西。
    #[error("protocol error")]
    Protocol,
    /// 对端说的协议版本不兼容。
    #[error("incompatible protocol version")]
    IncompatibleVersion,
    /// 底层传输失败。
    #[error(transparent)]
    Transport(#[from] TransportError),
}

/// 基于某个传输的多路复用会话。
#[derive(Debug)]
pub struct Session<T: Transport> {
    transport: T,
    state: SessionState,
    next_request_id: u64,
    negotiated_version: Option<u32>,
    pending: VecDeque<SessionFrame>,
}

impl<T: Transport> Session<T> {
    /// 创建处于 `Init` 状态的会话。
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            state: SessionState::Init,
            next_request_id: 1,
            negotiated_version: None,
            pending: VecDeque::new(),
        }
    }

    /// 当前状态。
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// 握手中商定的协议版本（若有）。
    pub fn negotiated_version(&self) -> Option<u32> {
        self.negotiated_version
    }

    /// 发送我们的 hello 并进入 `Handshaking`。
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

    /// 接受对端 hello，协商协议版本并进入 `Active`。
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
        // 认证（票据或交互批准）仍需进行。
        self.state = SessionState::Handshaking;
        Ok(version)
    }

    /// 出示宿主签名的票据（控制端一侧）。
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

    /// 校验来自控制端的票据并激活会话
    /// （宿主一侧）。`now` 为 Unix 秒。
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

    /// 控制端一侧：出示凭据（已发送票据或密码已接受）后把会话标记为
    /// 活跃。宿主仍会在自己一侧校验。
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

    /// 宿主用户交互批准控制端之后激活会话
    /// （宿主一侧）。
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

    /// 关闭会话。
    pub fn close(&mut self) -> Result<(), SessionError> {
        if self.state == SessionState::Closed {
            return Ok(());
        }
        self.state = SessionState::Closed;
        Ok(())
    }

    /// 发送一个信封（控制面）。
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

    /// 接收一个信封（控制面）。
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

    /// 发送一个复用帧。仅允许在 `Active` 状态。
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

    /// 接收一个复用帧（缓冲帧会优先返回）。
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

    /// 请求/响应类消息的下一个请求 ID。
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
