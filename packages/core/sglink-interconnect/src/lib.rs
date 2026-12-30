// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink interconnect 模式（长连接、低打扰的对端链路）。
//!
//! 与远程控制模式不同，interconnect 模式不会接管对端：它在已配对的
//! 设备之间转发通知、消息、剪贴板内容、文件和媒体。
//! 每项能力都需显式开启，敏感项
//! 默认关闭。

use serde::{Deserialize, Serialize};
pub mod channel;

use sglink_identity::DeviceId;
use thiserror::Error;

/// 每个对端的能力开关（默认值刻意保守）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterconnectSettings {
    /// 剪贴板文本/图片同步。
    pub clipboard: bool,
    /// 文件传输。
    pub files: bool,
    /// 通知转发。
    pub notifications: bool,
    /// 短信/消息同步。
    pub messages: bool,
    /// 通话状态转发。
    pub calls: bool,
    /// 相册访问。
    pub photos: bool,
    /// 摄像头共享。
    pub camera: bool,
}

impl Default for InterconnectSettings {
    fn default() -> Self {
        // 默认只开启敏感度最低的能力。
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

/// 对端提供的文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    /// 文件名（发送方已做净化处理）。
    pub name: String,
    /// 大小（字节）。
    pub size: u64,
    /// 内容的 BLAKE3 哈希，十六进制编码，已知时给出。
    pub blake3: Option<String>,
}

/// 转发给对端的通知 payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvent {
    /// 应用包名/名称。
    pub app: String,
    /// 标题文本。
    pub title: String,
    /// 正文文本。
    pub body: String,
    /// Unix 毫秒时间戳。
    pub posted_at_ms: u64,
}

/// interconnect 模式中交换的事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterconnectEvent {
    /// 剪贴板文本。
    ClipboardText(String),
    /// 有文件待提供。
    FileOffer(FileOffer),
    /// 从手机转发的通知。
    Notification(NotificationEvent),
    /// 从手机转发的短消息（短信/聊天）。
    Message {
        sender: String,
        body: String,
        received_at_ms: u64,
    },
    /// 通话状态变化。
    Call { number: String, state: CallState },
    /// 对端切换了某项能力。
    Capabilities(InterconnectSettings),
    /// 来自手机的电量报告。
    Battery { level_percent: u8, charging: bool },
    /// 来自手机的网络连接报告。
    Connectivity {
        online: bool,
        network: Option<String>,
    },
    /// 媒体控制请求（PC -> 手机）。
    MediaControl(MediaAction),
    /// 让手机响铃。
    FindPhone,
    /// 从 PC 向手机分享 URL/文件链接。
    ShareUrl(String),
    /// 请求手机关闭一条已镜像的通知。
    DismissNotification { id: String },
    /// 简单的可达性 ping（双向）。
    Ping { message: String },
    /// 文件传输开始：名称/大小/哈希。
    FileStart {
        /// 发送方指定的传输 ID。
        transfer_id: u32,
        /// 经过净化的文件名。
        name: String,
        /// 总大小（字节）。
        size: u64,
        /// 整个文件的 BLAKE3 哈希，十六进制（小流可省略）。
        blake3: Option<String>,
    },
    /// 文件传输的一个分块。
    FileChunk {
        /// 来自 FileStart 的传输 ID。
        transfer_id: u32,
        /// 本分块的字节偏移。
        offset: u64,
        /// 分块 payload（实际不超过 64 KiB）。
        data: Vec<u8>,
    },
    /// 文件传输结束。
    FileEnd {
        /// 来自 FileStart 的传输 ID。
        transfer_id: u32,
    },
    /// 取消传输。
    FileCancel {
        /// 要取消的传输 ID。
        transfer_id: u32,
    },
}

/// 单个入站传输的增量 BLAKE3 哈希状态。
#[derive(Debug)]
pub struct FileReceiver {
    name: String,
    expected_size: u64,
    expected_hash: Option<String>,
    received: u64,
    hasher: blake3::Hasher,
    bytes: Vec<u8>,
}

/// 接收文件时的错误。
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    /// 分块乱序到达，或属于错误的传输。
    #[error("unexpected file chunk")]
    UnexpectedChunk,
    /// 最终大小与 FileStart 不一致。
    #[error("size mismatch: expected {expected}, got {received}")]
    SizeMismatch {
        /// 声明的大小。
        expected: u64,
        /// 已接收的字节数。
        received: u64,
    },
    /// 哈希与 FileStart 不一致。
    #[error("hash mismatch")]
    HashMismatch,
}

impl FileReceiver {
    /// 开始接收一个传输。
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

    /// 喂入一个分块；分块必须按偏移递增的顺序到达。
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

    /// 完成并校验；返回完整的文件字节。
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

    /// 目前已接收的字节数。
    pub fn received(&self) -> u64 {
        self.received
    }
}

/// 本设备在 PC <-> 手机 interconnect 链路中属于哪一侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkRole {
    /// 桌面/笔记本（Windows、Linux、macOS）。
    Pc,
    /// 手机/平板（Android、iOS、HarmonyOS）。
    Phone,
}

/// 手机链路可以暴露给 PC 侧的能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneCapabilities {
    /// 通知镜像（手机 -> PC）。
    pub notifications: bool,
    /// 剪贴板文本/图片同步（双向）。
    pub clipboard: bool,
    /// 文件传输（双向）。
    pub files: bool,
    /// 短信读取/发送（Android）。
    pub sms: bool,
    /// 通话状态镜像（Android）。
    pub calls: bool,
    /// 联系人搜索（Android）。
    pub contacts: bool,
    /// 相册浏览。
    pub photos: bool,
    /// 摄像头共享。
    pub camera: bool,
    /// 媒体播放控制（类 MPRIS）。
    pub media_control: bool,
    /// 远程输入（PC 键盘/鼠标 -> 手机）。
    pub remote_input: bool,
    /// 让我的手机响铃。
    pub find_phone: bool,
    /// 电量上报。
    pub battery: bool,
    /// 网络连接状态上报。
    pub connectivity: bool,
}

impl PhoneCapabilities {
    /// 新手机链路的保守默认值（敏感通道关闭）。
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

    /// Android 暴露最完整的能力集（短信/通话/联系人/摄像头需
    /// 运行时权限）。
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

    /// iOS 限制后台通道；通知和文件是核心。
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

    /// HarmonyOS NAPI 外壳：通知、文件、剪贴板、媒体、电量。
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

/// 把发现到的手机的能力列表渲染成 PC 消费的事件流。
impl PhoneCapabilities {
    /// 转换为对外通告的事件（配对后发送一次）。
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

/// 从 PC 发往手机的媒体控制动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaAction {
    /// 切换播放/暂停。
    PlayPause,
    /// 下一曲。
    Next,
    /// 上一曲。
    Previous,
    /// 音量加。
    VolumeUp,
    /// 音量减。
    VolumeDown,
}

/// interconnect 链路的握手 payload（`t = "interconnect.hello"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterconnectHello {
    /// interconnect 通道的协议版本。
    pub version: u16,
    /// 本设备是哪一侧。
    pub role: LinkRole,
    /// 短设备 ID（字符串形式 32 个十六进制字符，便于阅读）。
    pub device_id: String,
    /// 显示名称。
    pub name: String,
    /// 基础链路开关。
    pub settings: InterconnectSettings,
    /// 手机特有的能力（PC 侧可使用默认值）。
    pub phone: PhoneCapabilities,
}

impl InterconnectHello {
    /// 信封消息类型。
    pub const TYPE: &'static str = "interconnect.hello";

    /// 当前协议版本。
    pub const VERSION: u16 = 1;

    /// 为本设备构造 hello。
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

    /// 是否通过 settings/phone 模型声明了 `capability`。
    pub fn supports_notifications(&self) -> bool {
        self.settings.notifications
    }
}

/// 能力更新（`t = "interconnect.capabilities"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityUpdate {
    /// 基础链路开关。
    pub settings: InterconnectSettings,
    /// 手机特有的能力。
    pub phone: PhoneCapabilities,
}

impl CapabilityUpdate {
    /// 信封消息类型。
    pub const TYPE: &'static str = "interconnect.capabilities";
}

/// 局域网发现公告（`t = "interconnect.discovery"`）。
///
/// 通过 UDP 广播/组播发送（以及 `_sglink._udp` 的 mDNS TXT）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryAnnouncement {
    /// 发现格式版本。
    pub version: u16,
    /// 短设备 ID（十六进制）。
    pub device_id: String,
    /// 显示名称。
    pub name: String,
    /// 本设备是哪一侧。
    pub role: LinkRole,
    /// interconnect 传输的 TCP/QUIC 监听端口（0 = 未知）。
    pub port: u16,
    /// 对外声明的基础链路开关。
    pub settings: InterconnectSettings,
    /// 对外声明的手机特有的能力。
    pub phone: PhoneCapabilities,
}

impl DiscoveryAnnouncement {
    /// 当前发现格式版本。
    pub const VERSION: u16 = 1;
    /// 用于广播发现的 UDP 端口（KDE-Connect 兼容风格）。
    pub const UDP_PORT: u16 = 1716;
    /// mDNS 服务类型。
    pub const MDNS_SERVICE: &'static str = "_sglink._udp";

    /// 为本设备构造一条公告。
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

    /// 这条公告使用的版本是否为我们理解的版本。
    pub fn is_compatible(&self) -> bool {
        self.version == Self::VERSION
    }
}

/// 最小的 UDP 发现 socket（同步 std；PC 外壳与 Android 可经 FFI 使用）。
///
/// 策略由调用方负责（广播间隔、组播组）；本类型
/// 只负责编码/解码 `DiscoveryAnnouncement` 帧。
#[derive(Debug)]
pub struct DiscoverySocket {
    socket: std::net::UdpSocket,
}

impl DiscoverySocket {
    /// 绑定 `0.0.0.0:port`（port 0 = 临时端口），并启用广播。
    pub fn bind(port: u16) -> std::io::Result<Self> {
        let socket = std::net::UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    /// 实际绑定的本地端口。
    pub fn local_port(&self) -> std::io::Result<u16> {
        Ok(self.socket.local_addr()?.port())
    }

    /// 向 `target` 发送一条公告（如 `255.255.255.255:1716`）。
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

    /// 非阻塞地接收一条公告。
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

/// 暴露给对端的通话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallState {
    /// 来电响铃。
    Ringing,
    /// 通话已接听。
    Active,
    /// 通话已结束。
    Ended,
    /// 未接来电。
    Missed,
}

/// interconnect 错误。
#[derive(Debug, Error)]
pub enum InterconnectError {
    /// 该能力被对端或本地禁用。
    #[error("capability disabled: {0}")]
    Disabled(&'static str),
    /// 对端未配对。
    #[error("peer not paired")]
    UnknownPeer,
    /// 编码失败。
    #[error("encoding failed")]
    Encode,
}

/// 一条通往已配对对端的 interconnect 链路。
#[derive(Debug)]
pub struct InterconnectLink {
    peer: DeviceId,
    settings: InterconnectSettings,
}

impl InterconnectLink {
    /// 用给定设置创建链路。
    pub fn new(peer: DeviceId, settings: InterconnectSettings) -> Self {
        Self { peer, settings }
    }

    /// 此链路所属的对端。
    pub fn peer(&self) -> DeviceId {
        self.peer
    }

    /// 当前设置。
    pub fn settings(&self) -> InterconnectSettings {
        self.settings
    }

    /// 更新设置（宿主策略之后可能覆盖）。
    pub fn set_settings(&mut self, settings: InterconnectSettings) {
        self.settings = settings;
    }

    /// 检查 `event` 所需的能力是否已启用。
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
