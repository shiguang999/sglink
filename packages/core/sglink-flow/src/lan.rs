// SPDX-License-Identifier: AGPL-3.0-or-later
//! L1 局域网直连（v7 四级回落的第一级）：被控端监听 `9587/TCP`，发起方直连。
//!
//! 流程：
//! 1. TCP 建连（`lan_connect` 连 `target`；`LanListener` 接受入站）；
//! 2. 复用 `sglink-interconnect` 的 **连接码握手**（`Link::handshake_with_code` /
//!    `handshake_responder_with_code`，6 位连接码 + BLAKE3 challenge-response，
//!    绑定双方 device_id 与 [`AUTH_CONTEXT`]）；
//! 3. 握手完成后的应用帧为 `tag(1) || len(u32 BE) || payload`：
//!    - `0x01` = UTF-8 文本（对应 [`Message::Text`]）
//!    - `0x02` = 二进制（对应 [`Message::Bytes`]；`sglink-stream` 的 `LinkMessage`
//!      帧就是作为二进制负载原样放进来）
//!
//! 与 L3 `/relay` 的「1 字节 tag」思路对齐；TCP 流没有消息边界，所以多了 4 字节
//! 长度前缀。`sglink-stream` / `ControllerSession` / `HostSession` 只通过
//! [`Connection`] 的 `send_text/send_bytes/recv` 使用，无需感知 LAN 细节。
//!
//! 握手是同步 `Read + Write` API（`std::io`）：这里把 tokio `TcpStream` 临时转成
//! std 流，在 `spawn_blocking` 里做完握手再转回 tokio；握手有超时（防恶意连接
//! 卡住 `accept` 循环）。`LanListener::accept` 在一次握手失败（错码等）后会继续
//! 等待下一个入站连接，而不是返回错误。

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use sglink_interconnect::channel::{ChannelError, Link};
use sglink_interconnect::{InterconnectHello, LinkRole};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use crate::config::DEFAULT_LAN_PORT;
use crate::connection::{Connection, Message};
use crate::error::FlowError;

/// 文本帧 tag（`0x01 || UTF-8`）。
pub const LAN_TEXT_TAG: u8 = 0x01;
/// 二进制帧 tag（`0x02 || bytes`）。
pub const LAN_BYTES_TAG: u8 = 0x02;
/// 单帧最大负载（16 MiB）；超过按协议错误处理，避免恶意长度导致巨量分配。
pub const LAN_MAX_FRAME: usize = 16 * 1024 * 1024;
/// LAN 握手超时（连接码 challenge-response 往返）。
pub const LAN_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// `lan_connect` 的 TCP 建连超时。
pub const LAN_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// L1 信令：控制端请求对端通告局域网候选的 `signal.data.type`。
///
/// 载荷只有 `{"type":"lan_candidate_request"}`；对端用 [`LAN_CANDIDATE_TYPE`] 回复。
pub const LAN_CANDIDATE_REQUEST_TYPE: &str = "lan_candidate_request";
/// L1 信令：被控端回复的局域网候选 `signal.data.type`（见 [`LanCandidate`]）。
pub const LAN_CANDIDATE_TYPE: &str = "lan_candidate";
/// `lan_candidate.ips` 最多接受的候选数（防止异常 / 恶意信令触发大量拨号）。
pub const LAN_MAX_CANDIDATES: usize = 16;

/// `lan_candidate` 信令的载荷：对端的本机 LAN IPv4 列表 + `LanListener` 监听端口。
///
/// JSON 形状（`signal.data`）：
///
/// ```json
/// {"type":"lan_candidate","device_id":"bob","ips":["192.168.1.20","10.0.0.8"],"port":9587}
/// ```
///
/// - `device_id` 可缺省（信令本身的 `from` 就是发送方）；存在时应与 `from` 一致。
/// - `ips` 必须存在（可为空数组：对端没有可用的 LAN IPv4，控制端应立即失败回落）。
/// - `port` 可缺省（默认 [`DEFAULT_LAN_PORT`] = 9587）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanCandidate {
    /// 发送方的 device_id（可选；若存在应与信令 `from` 一致）。
    pub device_id: Option<String>,
    /// 本机 LAN IPv4 候选（按优先级排序；空 = 对端没有可用 LAN 地址）。
    pub ips: Vec<IpAddr>,
    /// 对端 `LanListener` 的监听端口（默认 9587）。
    pub port: u16,
}

impl LanCandidate {
    /// 构造一条候选通告。
    pub fn new(device_id: Option<String>, ips: Vec<IpAddr>, port: u16) -> Self {
        Self {
            device_id,
            ips,
            port,
        }
    }

    /// 序列化为 `signal.data`（`{"type":"lan_candidate","device_id":…,"ips":[…],"port":…}`）。
    pub fn to_json(&self) -> Value {
        let mut data = json!({
            "type": LAN_CANDIDATE_TYPE,
            "ips": self.ips.iter().map(IpAddr::to_string).collect::<Vec<_>>(),
            "port": self.port,
        });
        if let Some(device_id) = &self.device_id {
            data["device_id"] = json!(device_id);
        }
        data
    }

    /// 从 `signal.data` 解析候选。
    ///
    /// `None` = 不是 `lan_candidate` / 缺 `ips` 数组 / 端口不是合法 `u16`（0 也非法）。
    /// 单条 IP 不合法（非 IPv4 字符串）会被跳过；最多保留 [`LAN_MAX_CANDIDATES`] 条并去重。
    pub fn parse(data: &Value) -> Option<Self> {
        let object = data.as_object()?;
        if object.get("type").and_then(Value::as_str) != Some(LAN_CANDIDATE_TYPE) {
            return None;
        }
        let raw_ips = object.get("ips")?.as_array()?;
        let mut ips = Vec::new();
        for raw in raw_ips {
            if ips.len() >= LAN_MAX_CANDIDATES {
                break;
            }
            let Some(text) = raw.as_str() else {
                continue;
            };
            let Ok(ipv4) = text.trim().parse::<Ipv4Addr>() else {
                continue;
            };
            let ip = IpAddr::V4(ipv4);
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        let port = match object.get("port") {
            None | Some(Value::Null) => DEFAULT_LAN_PORT,
            Some(value) => {
                let port = value.as_u64()?;
                if port == 0 || port > u64::from(u16::MAX) {
                    return None;
                }
                port as u16
            }
        };
        let device_id = match object.get("device_id") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str()?.to_string()),
        };
        Some(Self {
            device_id,
            ips,
            port,
        })
    }

    /// 候选的可拨号 `ip:port` 列表（最多 [`LAN_MAX_CANDIDATES`] 条）。
    pub fn socket_addrs(&self) -> Vec<SocketAddr> {
        self.ips
            .iter()
            .take(LAN_MAX_CANDIDATES)
            .map(|ip| SocketAddr::new(*ip, self.port))
            .collect()
    }
}

/// `signal.data` 是否为控制端发来的 `lan_candidate_request`。
pub fn is_lan_candidate_request(data: &Value) -> bool {
    data.get("type").and_then(Value::as_str) == Some(LAN_CANDIDATE_REQUEST_TYPE)
}

/// 枚举本机可作 L1 候选的 **LAN IPv4** 地址。
///
/// 通过 `getifaddrs(3)` 读取所有 UP、非 loopback 接口的 `AF_INET` 地址；过滤
/// loopback / link-local（169.254/16）/ 未指定 / 广播 / 组播，去重，私网
/// （10/8、172.16/12、192.168/16）优先排序。非 Unix 平台返回空列表。
///
/// 注意：可能包含 VPN / TUN 等虚拟接口的私网地址（macOS 的 `utun` 常带 IPv4）。
/// 控制端会对所有候选**并行**拨号，只有真正完成 6 位连接码握手的那个会成功；
/// 不可达的候选由 TCP 失败或 L1 总超时兜底，不影响随后回落 L2。
pub fn lan_local_ipv4_addresses() -> Vec<IpAddr> {
    #[cfg(unix)]
    {
        let mut addresses = collect_unix_ipv4_addresses();
        if addresses.is_empty()
            && let Some(primary) = udp_route_local_ipv4()
        {
            addresses.push(primary);
        }
        normalize_lan_ipv4(addresses)
    }
    #[cfg(windows)]
    {
        normalize_lan_ipv4(collect_windows_ipv4_addresses())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Vec::new()
    }
}

/// Windows：枚举本机 IPv4 候选。
///
/// 1. UDP 路由探测（`connect` 到 TEST-NET 地址不实际发包，只让内核选默认出口源地址）；
/// 2. `ipconfig` 输出里**所有 IPv4 形态的 token**（不依赖本地化标签），排除 `255.x`
///    子网掩码；`normalize_lan_ipv4` 再做过滤 / 去重 / 私网优先排序。
///
/// 之前 Windows 走 `#[cfg(not(unix))]` 直接返回空列表 → 被控端 `lan_candidate.ips`
/// 为空 → 控制端拿不到候选，L1 永远失败回落 L3（v0.2.0 的实测现象）。
#[cfg(windows)]
fn collect_windows_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if let Some(primary) = udp_route_local_ipv4() {
        out.push(primary);
    }
    if let Ok(output) = std::process::Command::new("ipconfig").output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        out.extend(parse_ipv4_tokens(&text));
    }
    out
}

/// 不发送任何包：UDP `connect` 只让内核选路并绑定源地址。
fn udp_route_local_ipv4() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

/// 从任意文本（如 `ipconfig` 输出）里抽取所有 IPv4 形态的 token。
///
/// 与系统语言无关：只认 `数字.数字.数字.数字`；排除 `255.x` 开头的子网掩码
/// （255.255.255.0 等）。是否可用（回环 / 链路本地 / 0.x …）交给 `normalize_lan_ipv4`。
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_ipv4_tokens(text: &str) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for token in text.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
        let token = token.trim_matches('.');
        if token.is_empty() || !token.contains('.') {
            continue;
        }
        let Ok(ip) = token.parse::<Ipv4Addr>() else {
            continue;
        };
        if ip.octets()[0] == 255 {
            continue;
        }
        out.push(ip);
    }
    out
}

/// 纯函数：过滤不可作 LAN 候选的 IPv4，去重，私网优先，组内按数值升序。
pub(crate) fn normalize_lan_ipv4(addresses: impl IntoIterator<Item = Ipv4Addr>) -> Vec<IpAddr> {
    let mut seen = HashSet::new();
    let mut private = Vec::new();
    let mut other = Vec::new();
    for ip in addresses {
        if !is_usable_lan_ipv4(ip) || !seen.insert(ip) {
            continue;
        }
        if ip.is_private() {
            private.push(ip);
        } else {
            other.push(ip);
        }
    }
    private.sort_unstable();
    other.sort_unstable();
    private.into_iter().chain(other).map(IpAddr::V4).collect()
}

/// 去掉重复地址（保持原有顺序；不过滤 loopback，供测试 / 手动覆盖使用）。
pub(crate) fn dedup_ip_addrs(addresses: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut seen = HashSet::new();
    addresses
        .into_iter()
        .filter(|ip| seen.insert(*ip))
        .collect()
}

fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !(ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast())
}

/// `getifaddrs(3)`：收集 UP、非 loopback 接口的 IPv4 地址。
#[cfg(unix)]
#[allow(unsafe_code)]
fn collect_unix_ipv4_addresses() -> Vec<Ipv4Addr> {
    use std::ptr;

    let mut head: *mut libc::ifaddrs = ptr::null_mut();
    // SAFETY: `getifaddrs` 成功时会把链表头写入 `head`；失败时 `head`
    // 未定义，因此只在返回值为 0 时读取。
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return Vec::new();
    }

    let mut addresses = Vec::new();
    let mut current = head;
    while !current.is_null() {
        // SAFETY: `current` 是 `getifaddrs` 返回链表中的节点，在调用
        // `freeifaddrs` 前一直有效；`ifa_next` 要么为 null，要么也是这样的节点。
        let interface = unsafe { &*current };
        let flags = interface.ifa_flags as u32;
        let is_up = flags & (libc::IFF_UP as u32) != 0;
        let is_loopback = flags & (libc::IFF_LOOPBACK as u32) != 0;
        // SAFETY: `ifa_addr` 为 null，或指向本条目有效的 `sockaddr`。
        if is_up && !is_loopback && !interface.ifa_addr.is_null() {
            // SAFETY: 非空的 `ifa_addr` 指向有效的 `sockaddr`。
            let address = unsafe { &*interface.ifa_addr };
            if i32::from(address.sa_family) == libc::AF_INET {
                // SAFETY: 地址族为 `AF_INET`，因此该指针是 `sockaddr_in`。
                let socket_address = unsafe { &*(interface.ifa_addr as *const libc::sockaddr_in) };
                let octets = socket_address.sin_addr.s_addr.to_ne_bytes();
                addresses.push(Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]));
            }
        }
        current = interface.ifa_next;
    }
    // SAFETY: `head` 是成功调用 `getifaddrs` 返回的链表。
    unsafe { libc::freeifaddrs(head) };
    addresses
}

/// LAN 读端：TCP 读半部 + 未解析字节缓冲。
///
/// **取消安全**：`recv` 只通过 `AsyncReadExt::read`（tokio TcpStream 的 `read` 取消安全：
/// 超时丢弃 future 时不会吞掉已读字节）往 `buf` 追加数据、从 `buf` 解析完整帧；
/// 被 `tokio::time::timeout` 打断后，已读到但还没凑成整帧的字节仍留在 `buf` 里。
///
/// 旧实现用 `read_exact` 逐字段读，`Connection::recv_timeout`（被控端读输入、
/// 控制端 500ms 轮询都走它）超时打断时会丢掉半个帧头 → 后续字节错位 →
/// `LAN frame length … exceeds max`（实机日志里见过 27 MB 的假长度）。
#[derive(Debug)]
struct LanReader {
    stream: OwnedReadHalf,
    buf: Vec<u8>,
}

/// 每次从 socket 读的块大小（LAN 单帧可达几百 KB；64 KiB 的块避免太多小读）。
const LAN_READ_CHUNK: usize = 64 * 1024;

/// 一条已认证的 L1 局域网直连（`Connection::Lan` 的载荷）。
#[derive(Debug)]
pub struct LanConnection {
    reader: Mutex<LanReader>,
    writer: Mutex<OwnedWriteHalf>,
    peer_id: String,
    peer_name: String,
    closed: AtomicBool,
}

impl LanConnection {
    fn from_handshake(stream: TcpStream, link: Link) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader: Mutex::new(LanReader {
                stream: reader,
                buf: Vec::new(),
            }),
            writer: Mutex::new(writer),
            peer_id: link.peer.device_id,
            peer_name: link.peer.name,
            closed: AtomicBool::new(false),
        }
    }

    /// 对端 device_id（握手 `Hello` 里带的）。
    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    /// 对端显示名。
    pub fn peer_name(&self) -> &str {
        &self.peer_name
    }

    /// 是否已关闭（本地 `close()` 或对端 EOF 后由读端发现）。
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// 发送文本帧。
    pub async fn send_text(&self, text: &str) -> Result<(), FlowError> {
        self.send_frame(LAN_TEXT_TAG, text.as_bytes()).await
    }

    /// 发送二进制帧。
    pub async fn send_bytes(&self, data: &[u8]) -> Result<(), FlowError> {
        self.send_frame(LAN_BYTES_TAG, data).await
    }

    async fn send_frame(&self, tag: u8, data: &[u8]) -> Result<(), FlowError> {
        if self.is_closed() {
            return Err(FlowError::ConnectionFailed(
                "LAN connection is closed".to_string(),
            ));
        }
        if data.len() > LAN_MAX_FRAME {
            return Err(FlowError::Protocol(format!(
                "LAN frame too large: {} bytes (max {LAN_MAX_FRAME})",
                data.len()
            )));
        }
        let mut header = [0u8; 5];
        header[0] = tag;
        header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        let mut writer = self.writer.lock().await;
        let result = async {
            writer.write_all(&header).await?;
            writer.write_all(data).await?;
            writer.flush().await
        }
        .await;
        match result {
            Ok(()) => Ok(()),
            Err(error) => Err(FlowError::Io(error)),
        }
    }

    /// 读取下一条消息；`Ok(None)` = 对端正常关闭（EOF）。
    ///
    /// 单消费者语义：内部用 `Mutex` 串行化读取；多任务不应并发调用。
    ///
    /// **取消安全**：可以安全地包在 `tokio::time::timeout` 里（超时不会丢半帧，见 [`LanReader`]）。
    pub async fn recv(&self) -> Result<Option<Message>, FlowError> {
        let mut reader = self.reader.lock().await;
        loop {
            // 1) 缓冲里是否已有完整帧：tag(1) + len(4 BE) + payload。
            if reader.buf.len() >= 5 {
                let tag = reader.buf[0];
                let len = u32::from_be_bytes([
                    reader.buf[1],
                    reader.buf[2],
                    reader.buf[3],
                    reader.buf[4],
                ]) as usize;
                if len > LAN_MAX_FRAME {
                    return Err(FlowError::Protocol(format!(
                        "LAN frame length {len} exceeds max {LAN_MAX_FRAME}"
                    )));
                }
                if reader.buf.len() >= 5 + len {
                    let payload = reader.buf[5..5 + len].to_vec();
                    reader.buf.drain(..5 + len);
                    return match tag {
                        LAN_TEXT_TAG => {
                            let text = String::from_utf8(payload).map_err(|error| {
                                FlowError::Protocol(format!(
                                    "LAN text frame is not valid UTF-8: {error}"
                                ))
                            })?;
                            Ok(Some(Message::Text(text)))
                        }
                        LAN_BYTES_TAG => Ok(Some(Message::Bytes(payload))),
                        other => Err(FlowError::Protocol(format!(
                            "unknown LAN frame tag 0x{other:02x}"
                        ))),
                    };
                }
            }
            // 2) 需要更多数据：read 到临时块、成功后才追加到缓冲。
            //    **取消安全**：被 timeout 打断时 `buf` 完全没动过（不能先 resize 再 read ——
            //    那样被打断会在 buf 里留下 0 填充字节 → 后续解析读到 tag 0x00 → 流错位）。
            let LanReader { stream, buf } = &mut *reader;
            let mut chunk = vec![0u8; LAN_READ_CHUNK];
            match stream.read(&mut chunk).await {
                Ok(0) => {
                    self.closed.store(true, Ordering::SeqCst);
                    return Ok(None);
                }
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(error) => return Err(FlowError::Io(error)),
            }
        }
    }

    /// 关闭连接（幂等）：关闭写半部，通知对端 EOF。
    pub async fn close(&self) -> Result<(), FlowError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let mut writer = self.writer.lock().await;
        writer.shutdown().await.map_err(FlowError::Io)
    }
}

/// `LanListener::accept` 返回的一条入站 LAN 连接。
#[derive(Debug)]
pub struct LanAccept {
    /// 对端 device_id（握手 `Hello` 里带的）。
    pub peer_id: String,
    /// 对端显示名。
    pub peer_name: String,
    /// 已认证的 L1 连接（`Connection::Lan`）。
    pub connection: Connection,
}

/// 被控端的 **L1 局域网直连监听器**（默认建议绑定 `0.0.0.0:9587`）。
///
/// 监听 TCP；对每个入站连接做连接码握手，成功后返回 [`LanAccept`]。
/// 握手失败（错码 / 超时 / 非本协议）不会结束 `accept`：继续等下一个。
#[derive(Debug)]
pub struct LanListener {
    listener: TcpListener,
    code: String,
    device_id: String,
    name: String,
}

impl LanListener {
    /// 绑定 `addr`（例如 `0.0.0.0:9587` 或测试用 `127.0.0.1:0`）。
    ///
    /// `code` 是本机 6 位连接码；`device_id`/`name` 会写进握手的 `Hello`。
    pub async fn bind(
        addr: impl AsRef<str>,
        code: impl Into<String>,
        device_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<Self, FlowError> {
        let listener = TcpListener::bind(addr.as_ref())
            .await
            .map_err(FlowError::Io)?;
        Ok(Self {
            listener,
            code: code.into(),
            device_id: device_id.into(),
            name: name.into(),
        })
    }

    /// 实际绑定的地址（`bind("127.0.0.1:0")` 后用它可以拿到随机端口）。
    pub fn local_addr(&self) -> Result<SocketAddr, FlowError> {
        self.listener.local_addr().map_err(FlowError::Io)
    }

    /// 接受下一条（通过连接码握手的）入站连接。
    ///
    /// 握手失败不返回错误——继续等下一个连接；监听器自身出错（被关闭等）才返回
    /// `Err`。完成一次 `accept` 后可以直接再次调用（顺序多个连接）。
    pub async fn accept(&self) -> Result<LanAccept, FlowError> {
        loop {
            let (stream, _peer_addr) = self.listener.accept().await.map_err(FlowError::Io)?;
            let _ = stream.set_nodelay(true);
            let hello =
                InterconnectHello::new(LinkRole::Pc, self.device_id.clone(), self.name.clone());
            match handshake(stream, hello, self.code.clone(), true).await {
                Ok((stream, link)) => {
                    let connection = LanConnection::from_handshake(stream, link);
                    let peer_id = connection.peer_id().to_string();
                    let peer_name = connection.peer_name().to_string();
                    return Ok(LanAccept {
                        peer_id,
                        peer_name,
                        connection: Connection::Lan(connection),
                    });
                }
                // 错码 / 超时 / 非本协议：忽略这条连接，继续等下一个。
                Err(_) => continue,
            }
        }
    }
}

/// 发起 **L1 局域网直连**：连 `target`（`ip:port`，默认端口 9587）并完成连接码握手。
///
/// 成功返回 [`Connection::Lan`]（`level() == Level::LanDirect`），可像其它
/// `Connection` 一样 `send_text` / `send_bytes` / `recv` / `close`。连接码不对返回
/// [`FlowError::LanHandshake`]（不会回落到 L2/L3/L4——需要回落请用 `connect_peer`
/// 的 `with_lan_target` 配置）。
pub async fn lan_connect(
    target: &str,
    code: &str,
    device_id: &str,
    name: &str,
) -> Result<Connection, FlowError> {
    let stream = match tokio::time::timeout(LAN_CONNECT_TIMEOUT, TcpStream::connect(target)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(FlowError::Io(error)),
        Err(_) => {
            return Err(FlowError::Timeout {
                operation: "LAN connect",
                elapsed: LAN_CONNECT_TIMEOUT,
            });
        }
    };
    let _ = stream.set_nodelay(true);
    let hello = InterconnectHello::new(LinkRole::Pc, device_id, name);
    let (stream, link) = handshake(stream, hello, code.to_string(), false).await?;
    Ok(Connection::Lan(LanConnection::from_handshake(stream, link)))
}

/// 在 tokio `TcpStream` 上完成同步的 `sglink-interconnect` 连接码握手。
async fn handshake(
    stream: TcpStream,
    hello: InterconnectHello,
    code: String,
    responder: bool,
) -> Result<(TcpStream, Link), FlowError> {
    let std_stream = stream.into_std().map_err(FlowError::Io)?;
    std_stream.set_nonblocking(false).map_err(FlowError::Io)?;
    let join = tokio::task::spawn_blocking(move || {
        let mut std_stream = std_stream;
        // 即使外层 future 被 L1 整级预算取消（JoinHandle 被 drop），阻塞握手本身也要在
        // `LAN_HANDSHAKE_TIMEOUT` 内结束，否则该 blocking 线程会一直卡在 read 上。
        let _ = std_stream.set_read_timeout(Some(LAN_HANDSHAKE_TIMEOUT));
        let _ = std_stream.set_write_timeout(Some(LAN_HANDSHAKE_TIMEOUT));
        let result = if responder {
            Link::handshake_responder_with_code(&mut std_stream, &hello, &code)
        } else {
            Link::handshake_with_code(&mut std_stream, &hello, &code)
        };
        (std_stream, result)
    });
    let (std_stream, result) = match tokio::time::timeout(LAN_HANDSHAKE_TIMEOUT, join).await {
        Ok(Ok(pair)) => pair,
        Ok(Err(join_error)) => {
            return Err(FlowError::ConnectionFailed(format!(
                "LAN handshake task failed: {join_error}"
            )));
        }
        Err(_) => {
            return Err(FlowError::Timeout {
                operation: "LAN handshake",
                elapsed: LAN_HANDSHAKE_TIMEOUT,
            });
        }
    };
    std_stream.set_nonblocking(true).map_err(FlowError::Io)?;
    let stream = TcpStream::from_std(std_stream).map_err(FlowError::Io)?;
    match result {
        Ok(link) => Ok((stream, link)),
        Err(error) => Err(map_channel_error(error)),
    }
}

fn map_channel_error(error: ChannelError) -> FlowError {
    match error {
        ChannelError::Auth(_) => FlowError::LanHandshake(
            "连接码校验失败（6 位连接码不对，或对端设备 ID 不匹配）".to_string(),
        ),
        other => FlowError::LanHandshake(other.to_string()),
    }
}

/// 供 `accept`/`lan_connect` 复用的 `Arc` 包装（不常用；忽略）。
#[allow(dead_code)]
fn _assert_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<LanListener>();
    assert_send_sync::<LanConnection>();
    let _ = Arc::new(());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_ipconfig_tokens_are_extracted_without_localized_labels() {
        // 英文 ipconfig 输出
        let en = "Windows IP Configuration\n\nEthernet adapter Ethernet:\n\n   Connection-specific DNS Suffix  . : localdomain\n   IPv4 Address. . . . . . . . . . . : 10.211.55.15\n   Subnet Mask . . . . . . . . . . . : 255.255.255.0\n   Default Gateway . . . . . . . . . : 10.211.55.1\n";
        let parsed = normalize_lan_ipv4(parse_ipv4_tokens(en));
        assert_eq!(
            parsed,
            vec![
                IpAddr::V4(Ipv4Addr::new(10, 211, 55, 1)),
                IpAddr::V4(Ipv4Addr::new(10, 211, 55, 15)),
            ],
            "取到 IP 与网关；255.255.255.0 掩码被排除"
        );
        // 中文 ipconfig 输出 + 多条网卡 + 回环
        let zh = "Windows IP 配置\n\n以太网适配器 以太网:\n\n   连接特定的 DNS 后缀 . . . . . . . : localdomain\n   IPv4 地址 . . . . . . . . . . . . : 192.168.1.50(首选)\n   子网掩码  . . . . . . . . . . . . : 255.255.255.0\n\n无线局域网适配器 WLAN:\n   IPv4 地址 . . . . . . . . . . . . : 192.168.1.77\n   子网掩码  . . . . . . . . . . . . : 255.255.255.0\n";
        let parsed = normalize_lan_ipv4(parse_ipv4_tokens(zh));
        assert_eq!(
            parsed,
            vec![
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
            ],
            "带 (首选) 后缀的 IP 也能取出，且不依赖文案"
        );
        // 掩码 / 非 IPv4 token 被忽略
        assert!(parse_ipv4_tokens("255.255.0.0 999.1.2.3 abc 1.2.3").is_empty());
    }

    #[test]
    fn normalize_lan_ipv4_filters_loopback_link_local_and_dedups() {
        let addresses = [
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(169, 254, 1, 1),
            Ipv4Addr::new(0, 0, 0, 0),
            Ipv4Addr::new(255, 255, 255, 255),
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(192, 168, 1, 20),
            Ipv4Addr::new(10, 0, 0, 8),
            Ipv4Addr::new(172, 16, 0, 3),
            Ipv4Addr::new(192, 168, 1, 20),
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(172, 15, 0, 1),
            Ipv4Addr::new(203, 0, 113, 7),
        ];
        let normalized = normalize_lan_ipv4(addresses);
        assert_eq!(
            normalized,
            vec![
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 8)),
                IpAddr::V4(Ipv4Addr::new(172, 16, 0, 3)),
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
                IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
                IpAddr::V4(Ipv4Addr::new(172, 15, 0, 1)),
                IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
            ],
            "private IPv4 first (sorted), then other public IPv4; loopback/link-local/etc filtered"
        );
    }

    #[test]
    fn normalize_lan_ipv4_handles_empty_and_boundaries() {
        assert!(normalize_lan_ipv4([]).is_empty());
        assert_eq!(
            normalize_lan_ipv4([Ipv4Addr::new(192, 168, 1, 9), Ipv4Addr::new(192, 168, 1, 2)]),
            vec![
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2)),
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9)),
            ]
        );
        // 172.16-31 是私网，172.15 / 172.32 不是。
        assert_eq!(
            normalize_lan_ipv4([
                Ipv4Addr::new(172, 32, 0, 1),
                Ipv4Addr::new(172, 31, 255, 255),
                Ipv4Addr::new(172, 15, 0, 1),
            ]),
            vec![
                IpAddr::V4(Ipv4Addr::new(172, 31, 255, 255)),
                IpAddr::V4(Ipv4Addr::new(172, 15, 0, 1)),
                IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1)),
            ]
        );
    }

    #[test]
    fn dedup_ip_addrs_keeps_order_and_loopback() {
        let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let v6 = IpAddr::V6(std::net::Ipv6Addr::LOCALHOST);
        assert_eq!(
            dedup_ip_addrs([v4, v6, v4, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))]),
            vec![v4, v6, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))]
        );
    }

    #[test]
    fn lan_candidate_roundtrips_and_serializes_type() {
        let candidate = LanCandidate::new(
            Some("bob".to_string()),
            vec![
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 8)),
            ],
            9587,
        );
        let json = candidate.to_json();
        assert_eq!(json["type"], json!(LAN_CANDIDATE_TYPE));
        assert_eq!(json["device_id"], json!("bob"));
        assert_eq!(json["ips"], json!(["192.168.1.20", "10.0.0.8"]));
        assert_eq!(json["port"], json!(9587));
        assert_eq!(LanCandidate::parse(&json), Some(candidate.clone()));
        assert_eq!(
            candidate.socket_addrs(),
            vec![
                "192.168.1.20:9587".parse::<SocketAddr>().unwrap(),
                "10.0.0.8:9587".parse::<SocketAddr>().unwrap(),
            ]
        );
    }

    #[test]
    fn lan_candidate_parse_defaults_port_and_skips_bad_addresses() {
        let parsed = LanCandidate::parse(&json!({
            "type": "lan_candidate",
            "ips": ["192.168.1.2", "not-an-ip", "::1", " 10.0.0.3 ", 42],
        }))
        .expect("candidate");
        assert_eq!(parsed.device_id, None);
        assert_eq!(parsed.port, DEFAULT_LAN_PORT);
        assert_eq!(
            parsed.ips,
            vec![
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2)),
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 3)),
            ]
        );

        // 空列表是合法通告（对端没有可用 LAN 地址 → 控制端快速失败回落）。
        let empty = LanCandidate::parse(&json!({"type": "lan_candidate", "ips": []})).unwrap();
        assert!(empty.ips.is_empty());
        assert!(empty.socket_addrs().is_empty());
    }

    #[test]
    fn lan_candidate_parse_rejects_malformed_payloads() {
        for bad in [
            json!({"type": "relay_token", "ips": ["192.168.1.2"]}),
            json!({"type": "lan_candidate"}),
            json!({"type": "lan_candidate", "ips": "192.168.1.2"}),
            json!({"type": "lan_candidate", "ips": [], "port": 0}),
            json!({"type": "lan_candidate", "ips": [], "port": 70000}),
            json!({"type": "lan_candidate", "ips": [], "port": "9587"}),
            json!({"type": "lan_candidate", "ips": [], "device_id": 42}),
            json!("lan_candidate"),
        ] {
            assert_eq!(LanCandidate::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn lan_candidate_parse_caps_the_address_count() {
        let raw_ips: Vec<String> = (1..=40).map(|last| format!("10.0.0.{last}")).collect();
        let parsed = LanCandidate::parse(&json!({"type": "lan_candidate", "ips": raw_ips}))
            .expect("candidate");
        assert_eq!(parsed.ips.len(), LAN_MAX_CANDIDATES);
        assert_eq!(parsed.socket_addrs().len(), LAN_MAX_CANDIDATES);
    }

    #[test]
    fn lan_candidate_request_detection_only_matches_the_request_type() {
        assert!(is_lan_candidate_request(
            &json!({"type": "lan_candidate_request"})
        ));
        assert!(!is_lan_candidate_request(
            &json!({"type": "lan_candidate", "ips": []})
        ));
        assert!(!is_lan_candidate_request(
            &json!({"type": "rtc_offer", "sdp": "v=0"})
        ));
        assert!(!is_lan_candidate_request(&json!("lan_candidate_request")));
        assert_eq!(
            LanCandidate::parse(&json!({"type": "lan_candidate_request"})),
            None
        );
    }

    #[test]
    fn local_lan_ipv4_addresses_are_filtered() {
        let addresses = lan_local_ipv4_addresses();
        for ip in &addresses {
            let IpAddr::V4(v4) = ip else {
                panic!("only IPv4 candidates are advertised: {ip}");
            };
            assert!(!v4.is_loopback(), "loopback must be filtered: {ip}");
            assert!(!v4.is_link_local(), "link-local must be filtered: {ip}");
        }
        let mut unique = addresses.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), addresses.len(), "duplicates: {addresses:?}");
    }
}
