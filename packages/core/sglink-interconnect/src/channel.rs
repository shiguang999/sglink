// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interconnect link establishment over a byte-stream transport.
//!
//! Wire layout matches the SgLink protocol: `uleb128(len) || CBOR payload`,
//! where the payload is either an interconnect message (hello / capabilities)
//! or an event frame. Kept transport-agnostic: any `Read + Write` works, so the
//! same code runs over TCP today and QUIC/iroh streams later.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sglink_identity::{AuthChallenge, AuthResponse, ClientAuthState, ServerAuthState};

use crate::{
    CapabilityUpdate, DiscoveryAnnouncement, InterconnectEvent, InterconnectHello, LinkRole,
};

/// Maximum frame payload accepted on an interconnect link (256 KiB).
pub const MAX_INTERCONNECT_FRAME: usize = 256 * 1024;

/// Handshake context bound into connection-code proofs for interconnect links.
///
/// Bump the version suffix if the authenticated handshake transcript or message
/// order changes incompatibly.
pub const AUTH_CONTEXT: &str = "sglink.interconnect/1";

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
    /// Connection-code challenge-response authentication failed.
    #[error("authentication failed: {0}")]
    Auth(#[from] sglink_identity::AuthError),
}

/// 一条反向控制输入事件（PC → 手机）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum InputEvent {
    /// 点击（归一化坐标 0.0–1.0）。
    Tap { x: f32, y: f32 },
    /// 滑动（起点/终点归一化坐标 + 时长毫秒）。
    Swipe {
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
        duration_ms: u32,
    },
    /// 按键（Android keycode）。
    Key { code: u32, down: bool },
    /// 文本输入。
    Text { text: String },
    /// 鼠标移动到（归一化坐标 0.0–1.0；桌面被控端用于拖动/悬停）。
    Move { x: f32, y: f32 },
    /// 鼠标按键按下/抬起（`button`：0 = 左键，1 = 右键，2 = 中键）。
    Button { button: u8, down: bool },
}

impl InputEvent {
    /// 归一化坐标转像素坐标。
    pub fn to_pixels(&self, width: u32, height: u32) -> Self {
        let scale = |value: f32, limit: u32| value.clamp(0.0, 1.0) * limit as f32;
        match self {
            Self::Tap { x, y } => Self::Tap {
                x: scale(*x, width),
                y: scale(*y, height),
            },
            Self::Move { x, y } => Self::Move {
                x: scale(*x, width),
                y: scale(*y, height),
            },
            Self::Swipe {
                from_x,
                from_y,
                to_x,
                to_y,
                duration_ms,
            } => Self::Swipe {
                from_x: scale(*from_x, width),
                from_y: scale(*from_y, height),
                to_x: scale(*to_x, width),
                to_y: scale(*to_y, height),
                duration_ms: *duration_ms,
            },
            other => other.clone(),
        }
    }
}

/// 一条聊天消息（纯文本；与远程连接会话绑定）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// 发送方显示名（设备名或用户名）。
    pub sender: String,
    /// 文本正文。
    pub body: String,
    /// 发送时间（Unix 毫秒）。
    pub sent_at_ms: u64,
}

impl ChatMessage {
    /// 构造一条消息。
    pub fn new(sender: impl Into<String>, body: impl Into<String>, sent_at_ms: u64) -> Self {
        Self {
            sender: sender.into(),
            body: body.into(),
            sent_at_ms,
        }
    }
}

/// 一帧媒体数据（镜像用的视频帧；当前 codec 1 = H.264 Annex-B）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPacket {
    /// 编码格式：1 = H.264 Annex-B。
    pub codec: u8,
    /// 标志位：bit0 = 关键帧。
    pub flags: u8,
    /// 宽（像素）。
    pub width: u16,
    /// 高（像素）。
    pub height: u16,
    /// 时间戳（毫秒）。
    pub pts_ms: u64,
    /// 编码后的码流。
    #[serde(with = "serde_bytes")]
    pub payload: Vec<u8>,
}

impl MediaPacket {
    /// 是否关键帧。
    pub fn is_keyframe(&self) -> bool {
        self.flags & 0b1 != 0
    }
}

/// One message on an interconnect link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "b")]
pub enum LinkMessage {
    /// Handshake with role/identity/capabilities.
    Hello(InterconnectHello),
    /// Connection-code challenge from the responder (sent after both Hellos).
    AuthChallenge(AuthChallenge),
    /// Connection-code proof from the initiator, answering [`AuthChallenge`].
    AuthResponse(AuthResponse),
    /// Capability change after pairing.
    Capabilities(CapabilityUpdate),
    /// An interconnect event (notification/clipboard/file/...).
    Event(InterconnectEvent),
    /// LAN discovery announcement (usable on a discovery socket too).
    Discovery(DiscoveryAnnouncement),
    /// Acknowledged keepalive.
    Pong(String),
    /// 镜像媒体帧（视频码流）。
    Media(MediaPacket),
    /// 聊天消息（纯文本）。
    Chat(ChatMessage),
    /// 反向控制输入事件（PC → 手机）。
    Input(InputEvent),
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

    /// Placeholder link used by shells that store a link handle before the
    /// handshake completes (replaced right after `handshake`).
    pub fn handshake_view_for_registry() -> Self {
        let hello = InterconnectHello::new(LinkRole::Pc, "pending", "pending");
        Self {
            local: LinkRole::Pc,
            peer_role: LinkRole::Pc,
            peer: hello,
        }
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

    /// Initiator side of the connection-code-authenticated handshake.
    ///
    /// Sends our hello, reads the peer hello, waits for the responder's
    /// [`AuthChallenge`], verifies that it binds this handshake's device ids and
    /// [`AUTH_CONTEXT`] and proves knowledge of `connection_code`, then sends
    /// our [`AuthResponse`].
    ///
    /// A wrong code makes challenge verification fail (the responder cannot
    /// prove knowledge of the code either), returning [`ChannelError::Auth`]
    /// before any response is sent.
    pub fn handshake_with_code<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
        connection_code: &str,
    ) -> Result<Self, ChannelError> {
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        let link = Self::accept_hello(stream, local_hello)?;
        let challenge = read_auth_challenge(stream)?;
        if !challenge.binds(
            local_hello.device_id.as_str(),
            link.peer.device_id.as_str(),
            AUTH_CONTEXT,
        ) {
            return Err(ChannelError::Protocol(
                "auth challenge does not match the handshake".into(),
            ));
        }
        let client = ClientAuthState::new(connection_code, challenge)?;
        write_message(stream, &LinkMessage::AuthResponse(client.respond()))?;
        Ok(link)
    }

    /// Responder side of the connection-code-authenticated handshake.
    ///
    /// Reads the initiator's hello, sends ours, issues a fresh single-use
    /// challenge bound to both hello device ids and [`AUTH_CONTEXT`], and
    /// verifies the initiator's [`AuthResponse`] in constant time.
    ///
    /// Each call creates a new [`ServerAuthState`] with a fresh nonce, so a
    /// response replayed from an earlier handshake is rejected.
    pub fn handshake_responder_with_code<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
        connection_code: &str,
    ) -> Result<Self, ChannelError> {
        let link = Self::accept_hello(stream, local_hello)?;
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        let mut server = ServerAuthState::new(
            connection_code,
            link.peer.device_id.as_str(),
            local_hello.device_id.as_str(),
            AUTH_CONTEXT,
        )?;
        write_message(
            stream,
            &LinkMessage::AuthChallenge(server.challenge().clone()),
        )?;
        let response = read_auth_response(stream)?;
        server.verify_response(&response)?;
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
            InterconnectEvent::FileStart { .. }
            | InterconnectEvent::FileChunk { .. }
            | InterconnectEvent::FileEnd { .. }
            | InterconnectEvent::FileCancel { .. } => self.peer.phone.files,
        };
        if !allowed {
            return Err(ChannelError::NotPermitted);
        }
        write_message(stream, &LinkMessage::Event(event.clone()))
    }
}

fn read_auth_message<S: Read>(stream: &mut S, what: &str) -> Result<LinkMessage, ChannelError> {
    read_message(stream)?
        .ok_or_else(|| ChannelError::Protocol(format!("peer closed before {what}")))
}

fn read_auth_challenge<S: Read>(stream: &mut S) -> Result<AuthChallenge, ChannelError> {
    match read_auth_message(stream, "auth challenge")? {
        LinkMessage::AuthChallenge(challenge) => Ok(challenge),
        _ => Err(ChannelError::Protocol("expected auth challenge".into())),
    }
}

fn read_auth_response<S: Read>(stream: &mut S) -> Result<AuthResponse, ChannelError> {
    match read_auth_message(stream, "auth response")? {
        LinkMessage::AuthResponse(response) => Ok(response),
        _ => Err(ChannelError::Protocol("expected auth response".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InterconnectSettings, PhoneCapabilities};
    use sglink_identity::AUTH_PROTOCOL_VERSION;

    fn hello(role: LinkRole, phone: PhoneCapabilities) -> InterconnectHello {
        let mut hello = InterconnectHello::new(role, "00112233445566778899aabbccddeeff", "dev");
        hello.phone = phone;
        hello.settings = InterconnectSettings::default();
        hello
    }

    #[test]
    fn frame_roundtrip_all_messages() {
        let challenge = AuthChallenge {
            version: AUTH_PROTOCOL_VERSION,
            nonce: [0x11; sglink_identity::NONCE_LEN],
            initiator_device_id: "00112233445566778899aabbccddeeff".into(),
            responder_device_id: "ffeeddccbbaa99887766554433221100".into(),
            context: AUTH_CONTEXT.into(),
            responder_proof: [0x22; sglink_identity::PROOF_LEN],
        };
        let response = AuthResponse {
            nonce: challenge.nonce,
            proof: [0x33; sglink_identity::PROOF_LEN],
        };
        let messages = [
            LinkMessage::Hello(hello(LinkRole::Pc, PhoneCapabilities::safe_defaults())),
            LinkMessage::AuthChallenge(challenge),
            LinkMessage::AuthResponse(response),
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

// ---------------------------------------------------------------------------
// File transfer helpers over an established link
// ---------------------------------------------------------------------------

/// Chunk size used for FileChunk events (fits the 256 KiB frame limit).
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;

/// Send a file without capability checking (caller already negotiated access).
/// 发送一条反向控制输入事件。
pub fn send_input<S: Write>(stream: &mut S, event: &InputEvent) -> Result<(), ChannelError> {
    write_message(stream, &LinkMessage::Input(event.clone()))
}

/// 发送一条聊天消息（纯文本）。
pub fn send_chat<S: Write>(stream: &mut S, message: &ChatMessage) -> Result<(), ChannelError> {
    write_message(stream, &LinkMessage::Chat(message.clone()))
}

/// 发送一帧媒体数据（镜像视频）。
pub fn send_media<S: Write>(stream: &mut S, packet: &MediaPacket) -> Result<(), ChannelError> {
    write_message(stream, &LinkMessage::Media(packet.clone()))
}

pub fn send_file_raw<S: Write>(
    stream: &mut S,
    path: &std::path::Path,
    transfer_id: u32,
) -> Result<u64, ChannelError> {
    let data = std::fs::read(path)?;
    let hash = data_encoding::HEXLOWER.encode(blake3::hash(&data).as_bytes());
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin")
        .to_string();
    write_message(
        stream,
        &LinkMessage::Event(InterconnectEvent::FileStart {
            transfer_id,
            name,
            size: data.len() as u64,
            blake3: Some(hash),
        }),
    )?;
    for (index, chunk) in data.chunks(FILE_CHUNK_SIZE).enumerate() {
        write_message(
            stream,
            &LinkMessage::Event(InterconnectEvent::FileChunk {
                transfer_id,
                offset: (index * FILE_CHUNK_SIZE) as u64,
                data: chunk.to_vec(),
            }),
        )?;
    }
    write_message(
        stream,
        &LinkMessage::Event(InterconnectEvent::FileEnd { transfer_id }),
    )?;
    Ok(data.len() as u64)
}

/// Send a file as FileStart + FileChunk* + FileEnd.
pub fn send_file<S: Write>(
    link: &Link,
    stream: &mut S,
    path: &std::path::Path,
    transfer_id: u32,
) -> Result<u64, ChannelError> {
    if !link.peer.phone.files {
        return Err(ChannelError::NotPermitted);
    }
    send_file_raw(stream, path, transfer_id)
}

/// Receive one file (until FileEnd) and write it into `save_dir`; returns the path and size.
pub fn receive_file<S: Read>(
    stream: &mut S,
    save_dir: &std::path::Path,
) -> Result<(std::path::PathBuf, u64), ChannelError> {
    let mut receiver: Option<crate::FileReceiver> = None;
    let mut transfer_id: Option<u32> = None;
    loop {
        let Some(message) = read_message(stream)? else {
            return Err(ChannelError::Closed);
        };
        match message {
            LinkMessage::Event(InterconnectEvent::FileStart {
                transfer_id: id,
                name,
                size,
                blake3,
            }) => {
                receiver = Some(crate::FileReceiver::new(name, size, blake3));
                transfer_id = Some(id);
            }
            LinkMessage::Event(InterconnectEvent::FileChunk {
                transfer_id: id,
                offset,
                data,
            }) => {
                if transfer_id != Some(id) {
                    return Err(ChannelError::Protocol("chunk for unknown transfer".into()));
                }
                if let Some(active) = receiver.as_mut() {
                    active
                        .push(id, offset, &data)
                        .map_err(|e| ChannelError::Protocol(e.to_string()))?;
                }
            }
            LinkMessage::Event(InterconnectEvent::FileEnd { transfer_id: id }) => {
                if transfer_id != Some(id) {
                    return Err(ChannelError::Protocol("end for unknown transfer".into()));
                }
                let (name, bytes) = receiver
                    .take()
                    .ok_or_else(|| ChannelError::Protocol("end without start".into()))?
                    .finish()
                    .map_err(|e| ChannelError::Protocol(e.to_string()))?;
                std::fs::create_dir_all(save_dir)?;
                let safe_name = std::path::Path::new(&name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("received.bin");
                let target = save_dir.join(safe_name);
                std::fs::write(&target, &bytes)?;
                return Ok((target, bytes.len() as u64));
            }
            LinkMessage::Event(InterconnectEvent::FileCancel { .. }) => {
                return Err(ChannelError::Protocol("transfer cancelled".into()));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod file_tests {
    use crate::{InterconnectHello, LinkRole, PhoneCapabilities};

    #[test]
    fn file_receiver_verifies_size_and_hash() {
        let data = vec![7u8; 1000];
        let hash = data_encoding::HEXLOWER.encode(blake3::hash(&data).as_bytes());
        let mut receiver = crate::FileReceiver::new("a.bin".into(), data.len() as u64, Some(hash));
        receiver.push(1, 0, &data[..500]).unwrap();
        receiver.push(1, 500, &data[500..]).unwrap();
        let (name, bytes) = receiver.finish().unwrap();
        assert_eq!(name, "a.bin");
        assert_eq!(bytes, data);

        let mut bad = crate::FileReceiver::new("b.bin".into(), 4, Some("00".into()));
        bad.push(1, 0, b"abcd").unwrap();
        assert!(bad.finish().is_err());
    }

    #[test]
    fn hello_carries_file_capability() {
        let hello = InterconnectHello::new(LinkRole::Phone, "aa", "p");
        assert_eq!(hello.phone, PhoneCapabilities::safe_defaults());
        assert!(hello.phone.files);
    }
}

/// One decoded inbound item from a link.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// A ready-to-deliver interconnect event (notification/clipboard/battery/...).
    Event(crate::InterconnectEvent),
    /// 一帧媒体数据（镜像视频帧）。
    Media(MediaPacket),
    /// 一条聊天消息。
    Chat(ChatMessage),
    /// 一条反向控制输入事件。
    Input(InputEvent),
    /// A whole file that was received and persisted.
    File {
        /// Saved path on disk.
        path: std::path::PathBuf,
        /// File name as sent.
        name: String,
        /// Size in bytes.
        size: u64,
    },
}

/// Receive the next deliverable item, assembling file transfers internally.
///
/// Control messages (hello/pong/discovery) are skipped. Returns `Ok(None)` when
/// the peer closed.
pub fn receive_inbound<S: Read>(
    stream: &mut S,
    save_dir: Option<&std::path::Path>,
) -> Result<Option<Inbound>, ChannelError> {
    let mut active: Option<(crate::FileReceiver, String, std::path::PathBuf)> = None;
    loop {
        let Some(message) = read_message(stream)? else {
            return Ok(None);
        };
        match message {
            LinkMessage::Media(packet) => return Ok(Some(Inbound::Media(packet))),
            LinkMessage::Chat(message) => return Ok(Some(Inbound::Chat(message))),
            LinkMessage::Input(event) => return Ok(Some(Inbound::Input(event))),
            LinkMessage::Event(crate::InterconnectEvent::FileStart {
                name, size, blake3, ..
            }) => {
                let dir = save_dir
                    .map(|d| d.to_path_buf())
                    .unwrap_or_else(|| std::env::temp_dir().join("sglink-files"));
                active = Some((
                    crate::FileReceiver::new(name.clone(), size, blake3),
                    name,
                    dir,
                ));
            }
            LinkMessage::Event(crate::InterconnectEvent::FileChunk {
                transfer_id,
                offset,
                data,
            }) => {
                if let Some((receiver, _, _)) = active.as_mut() {
                    receiver
                        .push(transfer_id, offset, &data)
                        .map_err(|e| ChannelError::Protocol(e.to_string()))?;
                }
            }
            LinkMessage::Event(crate::InterconnectEvent::FileEnd { .. }) => {
                let Some((receiver, name, dir)) = active.take() else {
                    return Err(ChannelError::Protocol("file end without start".into()));
                };
                let (file_name, bytes) = receiver
                    .finish()
                    .map_err(|e| ChannelError::Protocol(e.to_string()))?;
                std::fs::create_dir_all(&dir)?;
                let safe_name = std::path::Path::new(&file_name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&name);
                let path = dir.join(safe_name);
                std::fs::write(&path, &bytes)?;
                let size = bytes.len() as u64;
                return Ok(Some(Inbound::File {
                    path,
                    name: file_name,
                    size,
                }));
            }
            LinkMessage::Event(crate::InterconnectEvent::FileCancel { .. }) => {
                active = None;
            }
            LinkMessage::Event(event) => return Ok(Some(Inbound::Event(event))),
            _ => {}
        }
    }
}

#[cfg(test)]
mod inbound_tests {
    use super::*;
    use crate::InterconnectEvent;

    #[test]
    fn inbound_assembles_file_and_skips_control() {
        let data = vec![9u8; 150_000];
        let hash = data_encoding::HEXLOWER.encode(blake3::hash(&data).as_bytes());
        let mut wire = Vec::new();
        write_message(&mut wire, &LinkMessage::Pong("keepalive".into())).unwrap();
        write_message(
            &mut wire,
            &LinkMessage::Event(InterconnectEvent::FileStart {
                transfer_id: 3,
                name: "big.bin".into(),
                size: data.len() as u64,
                blake3: Some(hash),
            }),
        )
        .unwrap();
        for (index, chunk) in data.chunks(FILE_CHUNK_SIZE).enumerate() {
            write_message(
                &mut wire,
                &LinkMessage::Event(InterconnectEvent::FileChunk {
                    transfer_id: 3,
                    offset: (index * FILE_CHUNK_SIZE) as u64,
                    data: chunk.to_vec(),
                }),
            )
            .unwrap();
        }
        write_message(
            &mut wire,
            &LinkMessage::Event(InterconnectEvent::FileEnd { transfer_id: 3 }),
        )
        .unwrap();
        write_message(
            &mut wire,
            &LinkMessage::Event(InterconnectEvent::ClipboardText("after file".into())),
        )
        .unwrap();

        let dir = std::env::temp_dir().join(format!("sglink-inbound-test-{}", std::process::id()));
        let mut cursor = std::io::Cursor::new(wire);
        let first = receive_inbound(&mut cursor, Some(&dir)).unwrap().unwrap();
        match first {
            Inbound::File { path, name, size } => {
                assert_eq!(name, "big.bin");
                assert_eq!(size, data.len() as u64);
                assert_eq!(std::fs::read(&path).unwrap(), data);
                std::fs::remove_file(path).ok();
            }
            other => panic!("expected file, got {other:?}"),
        }
        let second = receive_inbound(&mut cursor, Some(&dir)).unwrap().unwrap();
        assert_eq!(
            second,
            Inbound::Event(InterconnectEvent::ClipboardText("after file".into()))
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
