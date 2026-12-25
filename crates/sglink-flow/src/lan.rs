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

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sglink_interconnect::channel::{ChannelError, Link};
use sglink_interconnect::{InterconnectHello, LinkRole};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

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

/// 一条已认证的 L1 局域网直连（`Connection::Lan` 的载荷）。
#[derive(Debug)]
pub struct LanConnection {
    reader: Mutex<OwnedReadHalf>,
    writer: Mutex<OwnedWriteHalf>,
    peer_id: String,
    peer_name: String,
    closed: AtomicBool,
}

impl LanConnection {
    fn from_handshake(stream: TcpStream, link: Link) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader: Mutex::new(reader),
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
    pub async fn recv(&self) -> Result<Option<Message>, FlowError> {
        let mut reader = self.reader.lock().await;
        let mut tag = [0u8; 1];
        match reader.read_exact(&mut tag).await {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.closed.store(true, Ordering::SeqCst);
                return Ok(None);
            }
            Err(error) => return Err(FlowError::Io(error)),
        }
        let mut len_bytes = [0u8; 4];
        reader
            .read_exact(&mut len_bytes)
            .await
            .map_err(FlowError::Io)?;
        let len = u32::from_be_bytes(len_bytes) as usize;
        if len > LAN_MAX_FRAME {
            return Err(FlowError::Protocol(format!(
                "LAN frame length {len} exceeds max {LAN_MAX_FRAME}"
            )));
        }
        let mut payload = vec![0u8; len];
        reader
            .read_exact(&mut payload)
            .await
            .map_err(FlowError::Io)?;
        match tag[0] {
            LAN_TEXT_TAG => {
                let text = String::from_utf8(payload).map_err(|error| {
                    FlowError::Protocol(format!("LAN text frame is not valid UTF-8: {error}"))
                })?;
                Ok(Some(Message::Text(text)))
            }
            LAN_BYTES_TAG => Ok(Some(Message::Bytes(payload))),
            other => Err(FlowError::Protocol(format!(
                "unknown LAN frame tag 0x{other:02x}"
            ))),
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
