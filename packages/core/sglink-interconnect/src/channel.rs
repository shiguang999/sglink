// SPDX-License-Identifier: AGPL-3.0-or-later
//! 基于字节流传输的 interconnect 链路建立。
//!
//! 线路格式与 SgLink 协议一致：`uleb128(len) || CBOR payload`，
//! 其中 payload 要么是 interconnect 消息（hello / capabilities），
//! 要么是事件帧。保持传输无关：任何 `Read + Write` 都能用，因此
//! 同一套代码今天跑在 TCP 上，以后也能跑在 QUIC/iroh 流上。

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sglink_identity::{AuthChallenge, AuthResponse, ClientAuthState, ServerAuthState};

use crate::{
    CapabilityUpdate, DiscoveryAnnouncement, InterconnectEvent, InterconnectHello, LinkRole,
};

/// interconnect 链路接受的单帧最大 payload（256 KiB）。
pub const MAX_INTERCONNECT_FRAME: usize = 256 * 1024;

/// interconnect 链路连接码证明中绑定的握手上下文。
///
/// 如果认证握手的 transcript 或消息顺序发生不兼容变化，
/// 就提升版本后缀。
pub const AUTH_CONTEXT: &str = "sglink.interconnect/1";

/// 建立或使用链路时抛出的错误。
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// 底层 I/O 失败。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// 对端使用了不支持的版本，或发送了格式错误的帧。
    #[error("protocol error: {0}")]
    Protocol(String),
    /// 对端的能力协商不允许此事件。
    #[error("event not permitted by negotiated capabilities")]
    NotPermitted,
    /// 链路被对端关闭。
    #[error("peer closed the link")]
    Closed,
    /// 连接码挑战-响应认证失败。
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
    /// 滚轮（正 `delta_y` 向下、正 `delta_x` 向右；单位是刻度/notch）。
    Wheel { delta_x: i32, delta_y: i32 },
    /// 桌面键盘按键（`name` 为 DOM 风格的键名：`KeyA`/`Digit1`/`Enter`/`Escape`/`ArrowUp`/`ControlLeft`…）。
    KeyName { name: String, down: bool },
    /// 剪贴板文本（控制端 → 被控端：被控端把它写入本机剪贴板；不参与 `to_pixels`）。
    Clipboard { text: String },
    /// 画质设置（控制端 → 被控端）：`fps`/`bitrate_bps` 为 0 表示该项不变（P2-1）。
    VideoSettings { fps: u32, bitrate_bps: u32 },
    /// 相对鼠标移动（P1-6）：`dx`/`dy` 为相对远端屏幕宽高的归一化增量（如 0.01 = 屏幕宽的 1%）。
    MoveRel { dx: f32, dy: f32 },
    /// 切换被控端采集的显示器（P2-2）：`index` 为 `DisplayInfo.index`（`list_monitors()` 下标）。
    SelectDisplay { index: u32 },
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

/// 被控端显示器条目（P2-2 多显示器）：`index` 是 `ScreenCapture::new` 用的下标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// 显示器下标（0 起，顺序同 `list_monitors()`）。
    pub index: u32,
    /// 显示器名称。
    pub name: String,
    /// 宽度（像素）。
    pub width: u32,
    /// 高度（像素）。
    pub height: u32,
    /// 是否主显示器。
    pub is_primary: bool,
}

/// interconnect 链路上的一条消息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "b")]
pub enum LinkMessage {
    /// 握手：携带角色/身份/能力。
    Hello(InterconnectHello),
    /// 来自应答方的连接码挑战（双方 Hello 之后发送）。
    AuthChallenge(AuthChallenge),
    /// 来自发起方的连接码证明，用于应答 [`AuthChallenge`]。
    AuthResponse(AuthResponse),
    /// 配对后的能力变更。
    Capabilities(CapabilityUpdate),
    /// 一条 interconnect 事件（通知/剪贴板/文件/……）。
    Event(InterconnectEvent),
    /// 局域网发现公告（也可直接在发现 socket 上使用）。
    Discovery(DiscoveryAnnouncement),
    /// 带应答的保活。
    Pong(String),
    /// 镜像媒体帧（视频码流）。
    Media(MediaPacket),
    /// 聊天消息（纯文本）。
    Chat(ChatMessage),
    /// 反向控制输入事件（PC → 手机）。
    Input(InputEvent),
    /// 被控端显示器列表（P2-2；被控端 → 控制端，会话开始时发一次）。
    Displays(Vec<DisplayInfo>),
}

impl LinkMessage {
    /// 编码为 LEB128 长度前缀的 CBOR 帧。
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

    /// 从 LEB128 长度前缀的 CBOR 帧解码（必须是精确的一帧，不允许多余字节）。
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

/// 向 `writer` 写入一条消息。
pub fn write_message<W: Write>(writer: &mut W, message: &LinkMessage) -> Result<(), ChannelError> {
    writer.write_all(&message.to_frame()?)?;
    writer.flush()?;
    Ok(())
}

/// 从 `reader` 读取一条消息；正常 EOF 时返回 `Ok(None)`。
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

/// 协商完成的 interconnect 链路状态。
#[derive(Debug, Clone)]
pub struct Link {
    /// 本端角色。
    pub local: LinkRole,
    /// 对端角色。
    pub peer_role: LinkRole,
    /// 收到的对端 hello。
    pub peer: InterconnectHello,
}

impl Link {
    /// 在已连接的流上完成握手：先发送我们的 hello，
    /// 再读取对端的 hello。
    pub fn handshake<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
    ) -> Result<Self, ChannelError> {
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        Self::accept_hello(stream, local_hello)
    }

    /// 占位链路：供外壳在握手完成前保存链路句柄使用
    /// （`handshake` 完成后随即替换）。
    pub fn handshake_view_for_registry() -> Self {
        let hello = InterconnectHello::new(LinkRole::Pc, "pending", "pending");
        Self {
            local: LinkRole::Pc,
            peer_role: LinkRole::Pc,
            peer: hello,
        }
    }

    /// 应答方：先读取对端 hello，再发送我们的 hello。
    pub fn handshake_responder<S: Read + Write>(
        stream: &mut S,
        local_hello: &InterconnectHello,
    ) -> Result<Self, ChannelError> {
        let link = Self::accept_hello(stream, local_hello)?;
        write_message(stream, &LinkMessage::Hello(local_hello.clone()))?;
        Ok(link)
    }

    /// 连接码认证握手的发起方一侧。
    ///
    /// 发送我们的 hello，读取对端 hello，等待应答方的 [`AuthChallenge`]，
    /// 验证它绑定了本次握手的设备 ID 和 [`AUTH_CONTEXT`]，并证明了
    /// 它知道 `connection_code`，然后发送
    /// 我们的 [`AuthResponse`]。
    ///
    /// 连接码错误会导致挑战验证失败（应答方也无法证明自己
    /// 知道连接码），此时在发送任何响应之前就返回
    /// [`ChannelError::Auth`]。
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

    /// 连接码认证握手的应答方一侧。
    ///
    /// 读取发起方的 hello，发送我们的 hello，签发一个绑定双方 hello 设备 ID
    /// 与 [`AUTH_CONTEXT`] 的、一次性使用的新挑战，并以常量时间
    /// 校验发起方的 [`AuthResponse`]。
    ///
    /// 每次调用都会创建带新 nonce 的 [`ServerAuthState`]，因此
    /// 从早先握手重放来的响应会被拒绝。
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

    /// 在协商出的对端能力允许时发送一条事件。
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
        // 声明的长度大于缓冲区。
        assert!(LinkMessage::from_frame(&[10, 1, 2]).is_err());
    }

    #[test]
    fn handshake_and_capability_gating() {
        let mut phone = hello(LinkRole::Phone, PhoneCapabilities::safe_defaults());
        phone.phone.clipboard = true;
        phone.phone.files = false;
        let pc = hello(LinkRole::Pc, PhoneCapabilities::safe_defaults());

        // PC 发送自己的 hello，手机用自己的 hello 回复；测试时把手机 hello
        // 的字节喂给 PC 来模拟（写入端被丢弃）。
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
// 已建立链路上的文件传输辅助函数
// ---------------------------------------------------------------------------

/// FileChunk 事件使用的分块大小（能放进 256 KiB 的帧上限）。
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;

/// 不做能力检查地发送文件（调用方已经协商过访问权限）。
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

/// 按 FileStart + FileChunk* + FileEnd 的顺序发送文件。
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

/// 接收一个文件（直到 FileEnd）并写入 `save_dir`；返回路径与大小。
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

/// 从链路解码出的一条入站项。
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// 一条可直接交付的 interconnect 事件（通知/剪贴板/电量/……）。
    Event(crate::InterconnectEvent),
    /// 一帧媒体数据（镜像视频帧）。
    Media(MediaPacket),
    /// 一条聊天消息。
    Chat(ChatMessage),
    /// 一条反向控制输入事件。
    Input(InputEvent),
    /// 一个已接收并落盘的文件。
    File {
        /// 磁盘上的保存路径。
        path: std::path::PathBuf,
        /// 发送时的文件名。
        name: String,
        /// 文件大小（字节）。
        size: u64,
    },
}

/// 接收下一条可交付项，文件传输会在内部自动拼装。
///
/// 控制消息（hello/pong/discovery）会被跳过。对端关闭时
/// 返回 `Ok(None)`。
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
