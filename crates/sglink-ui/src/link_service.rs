// SPDX-License-Identifier: AGPL-3.0-or-later
//! 互联监听服务：把 sglink-interconnect 的 TCP/帧通道接到新 UI。
//!
//! P1 范围：监听 19222、握手、接收事件（剪贴板/通知/电量）、记录日志。
//! 文件接收、QUIC、发现广播在后续阶段接入。

use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sglink_interconnect::channel::{Inbound, Link, receive_inbound};
use sglink_interconnect::{InterconnectEvent, InterconnectHello, LinkRole};

/// UI 可见的互联状态（线程安全快照）。
#[derive(Clone, Default)]
pub struct Snapshot {
    pub listening: bool,
    pub port: u16,
    pub connected: bool,
    pub event_count: u64,
    pub logs: Vec<String>,
    pub files: Vec<ReceivedFile>,
}

/// 收到的文件记录（供 UI 列表展示）。
#[derive(Clone)]
pub struct ReceivedFile {
    pub name: String,
    pub path: String,
    pub size: u64,
}

/// 收到的一帧镜像媒体数据（供 UI 线程解码上屏）。
#[derive(Clone)]
pub struct MediaFrame {
    pub codec: u8,
    pub width: u16,
    pub height: u16,
    pub payload: Vec<u8>,
}

pub struct LinkService {
    running: Arc<AtomicBool>,
    port: Arc<AtomicU16>,
    connected: Arc<AtomicBool>,
    events: Arc<AtomicU64>,
    logs: Arc<Mutex<Vec<String>>>,
    files: Arc<Mutex<Vec<ReceivedFile>>>,
    media: Arc<Mutex<Option<MediaFrame>>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for LinkService {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkService {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            port: Arc::new(AtomicU16::new(0)),
            connected: Arc::new(AtomicBool::new(false)),
            events: Arc::new(AtomicU64::new(0)),
            logs: Arc::new(Mutex::new(Vec::new())),
            files: Arc::new(Mutex::new(Vec::new())),
            media: Arc::new(Mutex::new(None)),
            handle: Mutex::new(None),
        }
    }

    fn push_log(&self, text: impl Into<String>) {
        if let Ok(mut logs) = self.logs.lock() {
            logs.push(text.into());
            if logs.len() > 200 {
                let drop = logs.len() - 200;
                logs.drain(0..drop);
            }
        }
    }

    /// 启动监听（幂等）。device_id 为十六进制设备 ID。
    pub fn start(&self, port: u16, device_id: String) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.port.store(port, Ordering::SeqCst);
        let running = self.running.clone();
        let connected = self.connected.clone();
        let events = self.events.clone();
        let logs = self.logs.clone();
        let files = self.files.clone();
        let media = self.media.clone();
        let bound_port = self.port.clone();
        let log = move |text: String| {
            if let Ok(mut logs) = logs.lock() {
                logs.push(text);
                if logs.len() > 200 {
                    let drop = logs.len() - 200;
                    logs.drain(0..drop);
                }
            }
        };
        let spawn_log = log.clone();
        let files_for_thread = files.clone();
        let media_for_thread = media.clone();
        let save_dir = default_save_dir();
        let handle = std::thread::spawn(move || {
            // 端口被占用时自动向后找可用端口（方便用户点一下就能起来）
            let mut listener = None;
            let mut last_error = String::new();
            for candidate in port..=port.saturating_add(10) {
                match TcpListener::bind(("0.0.0.0", candidate)) {
                    Ok(found) => {
                        if candidate != port {
                            spawn_log(format!(
                                "端口 {port} 被占用，已自动改用 {candidate}（手机端请填此端口）"
                            ));
                        }
                        bound_port.store(candidate, Ordering::SeqCst);
                        listener = Some(found);
                        break;
                    }
                    Err(error) => last_error = error.to_string(),
                }
            }
            let Some(listener) = listener else {
                spawn_log(format!(
                    "启动监听失败：端口 {port}-{} 都不可用（{last_error}）",
                    port.saturating_add(10)
                ));
                running.store(false, Ordering::SeqCst);
                bound_port.store(0, Ordering::SeqCst);
                return;
            };
            let actual_port = bound_port.load(Ordering::SeqCst);
            let _ = listener.set_nonblocking(true);
            spawn_log(format!("互联监听已启动: TCP {actual_port}"));
            while running.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, addr)) => {
                        spawn_log(format!("手机已连入: {addr}"));
                        connected.store(true, Ordering::SeqCst);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let hello =
                            InterconnectHello::new(LinkRole::Pc, device_id.clone(), "sglink-pc");
                        match Link::handshake_responder(&mut stream, &hello) {
                            Ok(_) => {
                                spawn_log("握手完成（端到端加密通道已建立）".to_string());
                                serve_connection(
                                    &mut stream,
                                    &events,
                                    &files_for_thread,
                                    &media_for_thread,
                                    &save_dir,
                                    &log,
                                    &running,
                                );
                            }
                            Err(error) => spawn_log(format!("握手失败：{error}")),
                        }
                        connected.store(false, Ordering::SeqCst);
                        spawn_log("设备已断开".to_string());
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    Err(error) => {
                        spawn_log(format!("监听异常：{error}"));
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
            bound_port.store(0, Ordering::SeqCst);
            spawn_log("已停止互联监听".to_string());
        });
        if let Ok(mut slot) = self.handle.lock() {
            *slot = Some(handle);
        }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.port.store(0, Ordering::SeqCst);
        self.connected.store(false, Ordering::SeqCst);
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            listening: self.port.load(Ordering::SeqCst) > 0,
            port: self.port.load(Ordering::SeqCst),
            connected: self.connected.load(Ordering::SeqCst),
            event_count: self.events.load(Ordering::SeqCst),
            logs: self
                .logs
                .lock()
                .map(|logs| logs.clone())
                .unwrap_or_default(),
            files: self
                .files
                .lock()
                .map(|files| files.clone())
                .unwrap_or_default(),
        }
    }

    /// 取出最新一帧镜像数据（供 UI 解码上屏）。
    pub fn take_media(&self) -> Option<MediaFrame> {
        self.media.lock().ok().and_then(|mut slot| slot.take())
    }

    pub fn log(&self, text: impl Into<String>) {
        self.push_log(text);
    }
}

fn serve_connection(
    stream: &mut TcpStream,
    events: &AtomicU64,
    files: &Mutex<Vec<ReceivedFile>>,
    media: &Mutex<Option<MediaFrame>>,
    save_dir: &std::path::Path,
    log: &impl Fn(String),
    running: &AtomicBool,
) {
    while running.load(Ordering::SeqCst) {
        match receive_inbound(stream, Some(save_dir)) {
            Ok(Some(Inbound::Event(event))) => {
                events.fetch_add(1, Ordering::SeqCst);
                match event {
                    InterconnectEvent::ClipboardText(text) => {
                        log(format!("收到剪贴板：{}", truncate(&text, 80)));
                    }
                    InterconnectEvent::Notification(notification) => {
                        log(format!(
                            "收到通知：{} — {}",
                            notification.app,
                            truncate(&notification.title, 60)
                        ));
                    }
                    InterconnectEvent::Battery {
                        level_percent,
                        charging,
                    } => {
                        log(format!(
                            "电量：{level_percent}%{}",
                            if charging { "（充电中）" } else { "" }
                        ));
                    }
                    other => log(format!("收到事件：{other:?}")),
                }
            }
            Ok(Some(Inbound::Media(packet))) => {
                events.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut slot) = media.lock() {
                    *slot = Some(MediaFrame {
                        codec: packet.codec,
                        width: packet.width,
                        height: packet.height,
                        payload: packet.payload,
                    });
                }
            }
            Ok(Some(Inbound::File { path, name, size })) => {
                events.fetch_add(1, Ordering::SeqCst);
                log(format!("收到文件：{name}（{size} 字节）"));
                if let Ok(mut list) = files.lock() {
                    list.insert(
                        0,
                        ReceivedFile {
                            name,
                            path: path.display().to_string(),
                            size,
                        },
                    );
                    list.truncate(50);
                }
            }
            Ok(None) => break,
            Err(error) => {
                // 读超时/暂无数据：继续轮询；其余错误视为断开
                match &error {
                    sglink_interconnect::channel::ChannelError::Io(io)
                        if io.kind() == ErrorKind::WouldBlock
                            || io.kind() == ErrorKind::TimedOut =>
                    {
                        continue;
                    }
                    _ => break,
                }
            }
        }
    }
}

/// 接收文件的保存目录：优先「下载/SgLink」，其次当前目录下的 SgLink-received。
pub fn default_save_dir() -> std::path::PathBuf {
    let mut base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    if std::path::Path::new(&base).join("Downloads").is_dir() {
        base = base.join("Downloads");
    }
    base.join("SgLink")
}

fn truncate(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}
