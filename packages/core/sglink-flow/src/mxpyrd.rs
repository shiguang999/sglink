// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 **mxpyrd 原生帧**客户端（9585/TCP 同端口）与 [`MxpyrdConnection`]。
//!
//! 与旧 WS `/relay?token=` 的 L3 相比，这里不再有 WebSocket 升级与“每帧一个消息边界”：
//!
//! 1. 两端从信令的 `relay_token` 拿到同一个随机 token（offerer 发、answerer 收）；
//! 2. 房间键 = `sha256("mxpyrd-room-v1\0" + "sglink" + "\0" + token)` 的小写十六进制
//!    （[`mxpyrd_room_key`]；与 mxpyrd 客户端 `Config.roomKey` 一致）；
//! 3. 角色：**offerer（控制端）是 viewer**，`connect_viewer` → `paired` → `RELAY` →
//!    `RELAY_ACK` → 裸字节管道；**answerer（被控端）是 host**，`register_host` →
//!    `incoming` → `accept_session` → `RELAY` → `RELAY_ACK` → 裸字节管道；
//! 4. 握手完全复用 `sglink_relay::mxpyrd` 的阻塞客户端助手（`FrameIo` / `Pipe`），
//!    放在 `tokio::task::spawn_blocking` 里执行。
//!
//! 裸管道没有消息边界，因此这里在管道上再包一层与 L1 相同的帧：
//! `tag(1) || length(u32 BE) || payload`（[`MXPYRD_TEXT_TAG`] / [`MXPYRD_BYTES_TAG`]），
//! 让统一句柄的 [`Message::Text`] / [`Message::Bytes`] 语义与 RTC / 旧中继一致。
//!
//! 阻塞 `Pipe` 拆成两个专属线程：读线程阻塞读（`Pipe`），写线程阻塞等 `mpsc` 写指令
//! （`Pipe::writer()`）；写失败/对端关闭会通过事件通道交给异步侧。`recv` 走
//! `tokio::sync::mpsc` + 持久缓冲，所以 [`Connection::recv_timeout`] 的取消不会丢消息。
//!
//! [`Connection::recv_timeout`]: crate::Connection::recv_timeout

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sglink_relay::mxpyrd::{self, MxpyrdError, Pipe};
use sglink_relay::protocol::{Frame, ProtocolError, frame_type};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::connection::Message;
use crate::error::FlowError;

/// 计算房间键用的常量 room（token 本身已经随机且单次，见 [`mxpyrd_room_key`]）。
pub const MXPYRD_ROOM: &str = "sglink";
/// viewer 发起 `connect` 时的 `mode`（mxpyrd 的 `relay` 模式：直接切中继）。
pub const MXPYRD_VIEWER_MODE: &str = "relay";
/// viewer 收到 `offline`（host 还没注册）后的重试间隔。
pub const MXPYRD_VIEWER_RETRY_INTERVAL: Duration = Duration::from_millis(200);
/// 管道上文本消息的 tag（`tag || u32 BE len || UTF-8`），与 L1 帧一致。
pub const MXPYRD_TEXT_TAG: u8 = 0x01;
/// 管道上二进制消息的 tag（`tag || u32 BE len || bytes`），与 L1 帧一致。
pub const MXPYRD_BYTES_TAG: u8 = 0x02;
/// 单条管道消息的最大负载（16 MiB，与 `LAN_MAX_FRAME` 一致）。
pub const MXPYRD_MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// 读线程单次读取的上限。
const PIPE_READ_CHUNK: usize = 32 * 1024;
/// 管道事件通道容量（块数，约 2 MiB 背压）。
const PIPE_EVENT_CAPACITY: usize = 64;

/// 由共享 token 推导 mxpyrd 房间键（固定 room [`MXPYRD_ROOM`]）。
///
/// `sha256("mxpyrd-room-v1\0" + room + "\0" + token)` 的小写十六进制（64 字符）。
pub fn mxpyrd_room_key(token: &str) -> String {
    mxpyrd_room_key_for(MXPYRD_ROOM, token)
}

/// 由 `(room, token)` 推导 mxpyrd 房间键（与 mxpyrd `Config.roomKey` 逐字节一致）。
pub fn mxpyrd_room_key_for(room: &str, token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"mxpyrd-room-v1\0");
    hasher.update(room.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(token.as_bytes());
    sglink_relay::mxpyrd::hex_encode(&hasher.finalize())
}

/// 生成一个本地随机 token（64 个十六进制字符，32 字节熵）。
///
/// 服务端不再提供 legacy token 端点（`--legacy-relay off`）时，mxpyrd 只需要两端共享
/// 一个随机 token，因此 offerer 可以自己生成再经信令发给对端。
pub(crate) fn local_relay_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    sglink_relay::mxpyrd::hex_encode(&bytes)
}

/// mxpyrd 握手失败的分类（供上层决定是否回落 legacy）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MxpyrdConnectError {
    /// 到预算时间仍未成功（viewer 可能一直在等 host 注册）。
    TimedOut {
        /// 最后一次失败原因（例如 `server: offline`）。
        last: Option<String>,
    },
    /// 不可重试的失败（服务器不支持 mxpyrd、被拒绝、协议错误等）。
    Failed(String),
}

impl fmt::Display for MxpyrdConnectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { last: Some(last) } => {
                write!(formatter, "mxpyrd handshake timed out ({last})")
            }
            Self::TimedOut { last: None } => formatter.write_str("mxpyrd handshake timed out"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for MxpyrdConnectError {}

/// 一条已切到 mxpyrd 裸字节管道的 L3 中继连接（`Connection::Mxpyrd` 的载荷）。
///
/// 对外语义与旧 `RelayConnection` 的统一句柄一致：`send_text` / `send_bytes` /
/// `recv`（`Ok(None)` = 对端关闭）/ `close`。真正的收发由专属阻塞线程持有
/// [`Pipe`] 完成，见模块文档。
pub struct MxpyrdConnection {
    commands: mpsc::UnboundedSender<PipeCommand>,
    events: mpsc::Receiver<PipeEvent>,
    /// 已收到但尚未拼成完整消息的字节。
    recv_buf: Vec<u8>,
    /// 已读到 EOF / 失败（先交付缓冲里完整帧，再返回 `None`）。
    eof: bool,
    closed: Arc<AtomicBool>,
}

impl fmt::Debug for MxpyrdConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MxpyrdConnection")
            .field("closed", &self.is_closed())
            .field("eof", &self.eof)
            .field("buffered_bytes", &self.recv_buf.len())
            .finish_non_exhaustive()
    }
}

impl MxpyrdConnection {
    /// 是否已关闭（本地 `close()`、对端关闭或管道读写失败）。
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// 发送一条文本消息（`tag || len || UTF-8` 帧）。
    pub async fn send_text(&self, text: &str) -> Result<(), FlowError> {
        self.send_message(MXPYRD_TEXT_TAG, text.as_bytes()).await
    }

    /// 发送一条二进制消息（`tag || len || bytes` 帧）。
    pub async fn send_bytes(&self, data: &[u8]) -> Result<(), FlowError> {
        self.send_message(MXPYRD_BYTES_TAG, data).await
    }

    /// 读取下一条消息；`Ok(None)` 表示对端关闭（EOF）。
    ///
    /// 单消费者；可在 `recv_timeout` 超时后继续调用（缓冲保留在连接里）。
    pub async fn recv(&mut self) -> Result<Option<Message>, FlowError> {
        loop {
            if let Some(message) = self.take_message()? {
                return Ok(Some(message));
            }
            if self.eof {
                return Ok(None);
            }
            match self.events.recv().await {
                Some(PipeEvent::Data(bytes)) => self.recv_buf.extend_from_slice(&bytes),
                Some(PipeEvent::Closed) => {
                    self.eof = true;
                    self.closed.store(true, Ordering::SeqCst);
                }
                Some(PipeEvent::Failed(message)) => {
                    self.eof = true;
                    self.closed.store(true, Ordering::SeqCst);
                    return Err(FlowError::ConnectionFailed(format!(
                        "mxpyrd relay pipe failed: {message}"
                    )));
                }
                None => {
                    self.eof = true;
                    self.closed.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    /// 关闭连接（幂等）：通知管道线程 `shutdown` 并等它退出（最多 1s）。
    pub async fn close(&mut self) -> Result<(), FlowError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .commands
            .send(PipeCommand::Close { ack: Some(ack_tx) })
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(1), ack_rx).await;
        }
        Ok(())
    }

    async fn send_message(&self, tag: u8, payload: &[u8]) -> Result<(), FlowError> {
        if payload.len() > MXPYRD_MAX_MESSAGE {
            return Err(FlowError::Protocol(format!(
                "mxpyrd relay message too large: {} bytes (max {MXPYRD_MAX_MESSAGE})",
                payload.len()
            )));
        }
        if self.is_closed() {
            return Err(FlowError::ConnectionFailed(
                "mxpyrd relay connection is closed".to_string(),
            ));
        }
        let mut frame = Vec::with_capacity(5 + payload.len());
        frame.push(tag);
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        self.send_frame(frame).await
    }

    async fn send_frame(&self, frame: Vec<u8>) -> Result<(), FlowError> {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .commands
            .send(PipeCommand::Write {
                bytes: frame,
                ack: ack_tx,
            })
            .is_err()
        {
            self.closed.store(true, Ordering::SeqCst);
            return Err(FlowError::ConnectionFailed(
                "mxpyrd relay pipe task is gone".to_string(),
            ));
        }
        match ack_rx.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => {
                self.closed.store(true, Ordering::SeqCst);
                Err(FlowError::ConnectionFailed(format!(
                    "mxpyrd relay write failed: {message}"
                )))
            }
            Err(_) => {
                self.closed.store(true, Ordering::SeqCst);
                Err(FlowError::ConnectionFailed(
                    "mxpyrd relay pipe task ended before the write completed".to_string(),
                ))
            }
        }
    }

    /// 从 `recv_buf` 取出一条完整消息（不足一帧时返回 `Ok(None)`）。
    fn take_message(&mut self) -> Result<Option<Message>, FlowError> {
        if self.recv_buf.len() < 5 {
            return Ok(None);
        }
        let tag = self.recv_buf[0];
        let length = u32::from_be_bytes([
            self.recv_buf[1],
            self.recv_buf[2],
            self.recv_buf[3],
            self.recv_buf[4],
        ]) as usize;
        if length > MXPYRD_MAX_MESSAGE {
            return Err(FlowError::Protocol(format!(
                "mxpyrd relay frame length {length} exceeds max {MXPYRD_MAX_MESSAGE}"
            )));
        }
        if self.recv_buf.len() < 5 + length {
            return Ok(None);
        }
        let payload = self.recv_buf[5..5 + length].to_vec();
        self.recv_buf.drain(..5 + length);
        match tag {
            MXPYRD_TEXT_TAG => {
                let text = String::from_utf8(payload).map_err(|error| {
                    FlowError::Protocol(format!(
                        "mxpyrd relay text message is not valid UTF-8: {error}"
                    ))
                })?;
                Ok(Some(Message::Text(text)))
            }
            MXPYRD_BYTES_TAG => Ok(Some(Message::Bytes(payload))),
            other => Err(FlowError::Protocol(format!(
                "unknown mxpyrd relay frame tag 0x{other:02x}"
            ))),
        }
    }

    /// 接管一条已 `RELAY_ACK` 的阻塞管道：起专属线程做字节搬运。
    fn from_pipe(pipe: Pipe) -> io::Result<Self> {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::channel(PIPE_EVENT_CAPACITY);
        let closed = Arc::new(AtomicBool::new(false));
        spawn_pipe_threads(pipe, command_rx, event_tx, Arc::clone(&closed))?;
        Ok(Self {
            commands,
            events,
            recv_buf: Vec::new(),
            eof: false,
            closed,
        })
    }
}

impl Drop for MxpyrdConnection {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        // 无 ack：只通知线程退出（若线程已退出 send 会失败，忽略）。
        let _ = self.commands.send(PipeCommand::Close { ack: None });
    }
}

/// 发给管道线程的指令。
enum PipeCommand {
    /// 写出一段已编码的 `tag || len || payload` 字节，并回 ack。
    Write {
        bytes: Vec<u8>,
        ack: oneshot::Sender<Result<(), String>>,
    },
    /// 关闭并退出线程。
    Close { ack: Option<oneshot::Sender<()>> },
}

/// 管道线程交给异步侧的事件。
enum PipeEvent {
    /// 新读到的原始字节块。
    Data(Vec<u8>),
    /// 对端 EOF（正常关闭）。
    Closed,
    /// 读写错误（错误描述）。
    Failed(String),
}

/// 专属阻塞线程：读线程阻塞读、写线程阻塞等指令；失败/关闭时 `shutdown` 把对端线程放出来。
fn spawn_pipe_threads(
    pipe: Pipe,
    mut commands: mpsc::UnboundedReceiver<PipeCommand>,
    events: mpsc::Sender<PipeEvent>,
    closed: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let mut writer = pipe.writer();
    let writer_closed = Arc::clone(&closed);
    let writer_events = events.clone();
    std::thread::Builder::new()
        .name("sglink-mxpyrd-write".to_string())
        .spawn(move || {
            while let Some(command) = commands.blocking_recv() {
                match command {
                    PipeCommand::Write { bytes, ack } => {
                        let result = writer.write_all(&bytes).and_then(|()| writer.flush());
                        match result {
                            Ok(()) => {
                                let _ = ack.send(Ok(()));
                            }
                            Err(error) => {
                                writer_closed.store(true, Ordering::SeqCst);
                                let description = format!("write failed: {error}");
                                let _ = writer_events
                                    .blocking_send(PipeEvent::Failed(description.clone()));
                                let _ = ack.send(Err(description));
                                writer.shutdown();
                                return;
                            }
                        }
                    }
                    PipeCommand::Close { ack } => {
                        writer_closed.store(true, Ordering::SeqCst);
                        writer.shutdown();
                        if let Some(ack) = ack {
                            let _ = ack.send(());
                        }
                        return;
                    }
                }
            }
            // 连接对象已被 drop：关掉 socket。
            writer_closed.store(true, Ordering::SeqCst);
            writer.shutdown();
        })?;

    std::thread::Builder::new()
        .name("sglink-mxpyrd-read".to_string())
        .spawn(move || {
            let mut pipe = pipe;
            let mut buffer = vec![0u8; PIPE_READ_CHUNK];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => {
                        closed.store(true, Ordering::SeqCst);
                        let _ = events.blocking_send(PipeEvent::Closed);
                        pipe.shutdown();
                        return;
                    }
                    Ok(read) => {
                        if events
                            .blocking_send(PipeEvent::Data(buffer[..read].to_vec()))
                            .is_err()
                        {
                            closed.store(true, Ordering::SeqCst);
                            pipe.shutdown();
                            return;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        closed.store(true, Ordering::SeqCst);
                        let _ = events
                            .blocking_send(PipeEvent::Failed(format!("read failed: {error}")));
                        pipe.shutdown();
                        return;
                    }
                }
            }
        })?;
    Ok(())
}

/// viewer（offerer）握手：`connect_viewer` → `paired` → `RELAY` → 等 `RELAY_ACK`。
fn viewer_handshake(addr: &str, key: &str) -> Result<Pipe, MxpyrdError> {
    let mut io = mxpyrd::connect_viewer(addr, key, MXPYRD_VIEWER_MODE, None)?;
    io.send(&Frame::new(frame_type::RELAY))?;
    match io.recv()? {
        frame if frame.t == frame_type::RELAY_ACK => {
            // 切管道后读改为阻塞（写由独立线程负责，不再轮询）。
            io.set_read_timeout(None);
            Ok(io.into_pipe())
        }
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(MxpyrdError::Session(format!(
            "viewer expected relay-ack, got `{}`",
            frame.t
        ))),
    }
}

/// host（answerer）握手：`register_host` → `incoming` → `accept_session` →
/// 等 `RELAY` → 回 `RELAY_ACK`。整个等待受 `budget` 约束（读超时）。
fn host_handshake(
    addr: &str,
    key: &str,
    instance: &str,
    budget: Duration,
) -> Result<Pipe, MxpyrdError> {
    let deadline = std::time::Instant::now() + budget;
    let mut control = mxpyrd::register_host(addr, key, instance, None)?;
    let sid = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            control.shutdown();
            return Err(MxpyrdError::Session(format!(
                "timed out after {budget:?} waiting for an incoming viewer"
            )));
        }
        control.set_read_timeout(Some(remaining));
        match control.recv() {
            Ok(frame) if frame.t == frame_type::INCOMING => break frame.sid().to_string(),
            Ok(frame) if frame.t == frame_type::ERROR => {
                return Err(MxpyrdError::Server(frame.msg().to_string()));
            }
            Ok(frame) if frame.t == frame_type::PING => {
                let _ = control.send(&Frame::new(frame_type::PONG));
            }
            Ok(frame) => {
                return Err(MxpyrdError::Session(format!(
                    "host expected incoming, got `{}`",
                    frame.t
                )));
            }
            Err(error) if is_read_timeout(&error) => {
                control.shutdown();
                return Err(MxpyrdError::Session(format!(
                    "timed out after {budget:?} waiting for an incoming viewer"
                )));
            }
            Err(error) => return Err(error),
        }
    };

    let mut session = mxpyrd::accept_session(addr, key, &sid)?;
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        session.shutdown();
        return Err(MxpyrdError::Session(
            "timed out before the relay handshake completed".to_string(),
        ));
    }
    session.set_read_timeout(Some(remaining));
    match session.recv() {
        Ok(frame) if frame.t == frame_type::RELAY => {
            session.send(&Frame::new(frame_type::RELAY_ACK))?;
            session.set_read_timeout(None);
            Ok(session.into_pipe())
        }
        Ok(frame) if frame.t == frame_type::ERROR => {
            Err(MxpyrdError::Server(frame.msg().to_string()))
        }
        Ok(frame) => Err(MxpyrdError::Session(format!(
            "host expected relay, got `{}`",
            frame.t
        ))),
        Err(error) if is_read_timeout(&error) => {
            session.shutdown();
            Err(MxpyrdError::Session(format!(
                "timed out after {budget:?} waiting for the viewer to switch to relay"
            )))
        }
        Err(error) => Err(error),
    }
}

/// 读超时（`WouldBlock` / `TimedOut`）是否来自我们设置的 socket 读超时。
fn is_read_timeout(error: &MxpyrdError) -> bool {
    match error {
        MxpyrdError::Protocol(ProtocolError::Io(error)) => matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
        _ => false,
    }
}

/// viewer 侧完整建立：重试 `offline` 直到 `deadline`。
///
/// host 通常在收到 `relay_token` 信令后才 `register_host`，所以先到的 viewer 会拿到
/// `server: offline`；这里按 [`MXPYRD_VIEWER_RETRY_INTERVAL`] 重试到预算用完。
pub(crate) async fn connect_viewer(
    addr: &str,
    token: &str,
    deadline: Instant,
) -> Result<MxpyrdConnection, MxpyrdConnectError> {
    let key = mxpyrd_room_key(token);
    let mut last_error: Option<String> = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(MxpyrdConnectError::TimedOut { last: last_error });
        }
        let address = addr.to_string();
        let attempt_key = key.clone();
        let join = tokio::task::spawn_blocking(move || viewer_handshake(&address, &attempt_key));
        let result = match tokio::time::timeout(remaining, join).await {
            Err(_) => return Err(MxpyrdConnectError::TimedOut { last: last_error }),
            Ok(Err(join_error)) => {
                return Err(MxpyrdConnectError::Failed(format!(
                    "mxpyrd viewer handshake task failed: {join_error}"
                )));
            }
            Ok(Ok(result)) => result,
        };
        match result {
            Ok(pipe) => {
                return MxpyrdConnection::from_pipe(pipe).map_err(|error| {
                    MxpyrdConnectError::Failed(format!("spawn mxpyrd pipe thread: {error}"))
                });
            }
            Err(MxpyrdError::Server(message)) if message == mxpyrd::MSG_OFFLINE => {
                last_error = Some(format!("server: {message}"));
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(MxpyrdConnectError::TimedOut { last: last_error });
                }
                tokio::time::sleep(remaining.min(MXPYRD_VIEWER_RETRY_INTERVAL)).await;
            }
            Err(error) => return Err(MxpyrdConnectError::Failed(error.to_string())),
        }
    }
}

/// host 侧完整建立：注册、等 `incoming`、接单、等 `RELAY` 并回 `RELAY_ACK`。
pub(crate) async fn accept_host(
    addr: &str,
    token: &str,
    instance: &str,
    deadline: Instant,
) -> Result<MxpyrdConnection, MxpyrdConnectError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(MxpyrdConnectError::TimedOut {
            last: Some("no time left for the mxpyrd host handshake".to_string()),
        });
    }
    let key = mxpyrd_room_key(token);
    let address = addr.to_string();
    let owner = instance.to_string();
    let join =
        tokio::task::spawn_blocking(move || host_handshake(&address, &key, &owner, remaining));
    match tokio::time::timeout(remaining, join).await {
        Err(_) => Err(MxpyrdConnectError::TimedOut {
            last: Some("timed out waiting for the viewer".to_string()),
        }),
        Ok(Err(join_error)) => Err(MxpyrdConnectError::Failed(format!(
            "mxpyrd host handshake task failed: {join_error}"
        ))),
        Ok(Ok(Err(error))) => Err(MxpyrdConnectError::Failed(error.to_string())),
        Ok(Ok(Ok(pipe))) => MxpyrdConnection::from_pipe(pipe).map_err(|error| {
            MxpyrdConnectError::Failed(format!("spawn mxpyrd pipe thread: {error}"))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_key_matches_the_mxpyrd_formula() {
        // sha256("mxpyrd-room-v1\0" + "sglink" + "\0" + token)，与 mxpyrd `Config.roomKey` 一致。
        let key = mxpyrd_room_key("test-token-0123456789abcdef");
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            key,
            mxpyrd_room_key_for("sglink", "test-token-0123456789abcdef")
        );
        assert_eq!(
            key,
            mxpyrd_room_key_for(" sglink ", "test-token-0123456789abcdef")
        );
        assert_ne!(key, mxpyrd_room_key("another-token"));
        assert_ne!(
            mxpyrd_room_key("same"),
            mxpyrd_room_key_for("other", "same")
        );
    }

    #[test]
    fn local_tokens_are_64_hex_chars_and_unique() {
        let first = local_relay_token();
        let second = local_relay_token();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn connect_error_display_mentions_the_last_failure() {
        let error = MxpyrdConnectError::TimedOut {
            last: Some("server: offline".to_string()),
        };
        assert!(error.to_string().contains("timed out"));
        assert!(error.to_string().contains("offline"));
        let error = MxpyrdConnectError::Failed("boom".to_string());
        assert_eq!(error.to_string(), "boom");
    }
}
