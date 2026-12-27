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

/// 一次会话结束后的缩略图（抓最后一帧镜像保存）。
#[derive(Clone)]
pub struct SessionThumb {
    pub path: std::path::PathBuf,
    pub name: String,
    pub at_label: String,
}

/// 一条聊天消息（UI 展示用）。
#[derive(Clone)]
pub struct ChatLine {
    pub sender: String,
    pub body: String,
    pub outgoing: bool,
}

/// UI 可见的互联状态（线程安全快照）。
#[derive(Clone, Default)]
pub struct Snapshot {
    pub listening: bool,
    pub port: u16,
    pub connected: bool,
    pub event_count: u64,
    pub transport: String,
    pub chats: Vec<ChatLine>,
    pub thumbs: Vec<SessionThumb>,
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
    chats: Arc<Mutex<Vec<ChatLine>>>,
    thumbs: Arc<Mutex<Vec<SessionThumb>>>,
    transport_label: Arc<Mutex<String>>,
    writer: Arc<Mutex<Option<Box<dyn std::io::Write + Send>>>>,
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
            chats: Arc::new(Mutex::new(Vec::new())),
            thumbs: Arc::new(Mutex::new(Vec::new())),
            transport_label: Arc::new(Mutex::new("未连接".to_string())),
            writer: Arc::new(Mutex::new(None)),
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
        let chats = self.chats.clone();
        let thumbs = self.thumbs.clone();
        let writer = self.writer.clone();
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
        let chats_for_thread = chats.clone();
        let thumbs_for_thread = thumbs.clone();
        let writer_for_thread = writer.clone();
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
                        // 记录**实际**监听端口：`port = 0` 时由内核分配，必须读回
                        // local_addr，否则调用方（尤其测试）会连到错误端口。
                        let actual = found
                            .local_addr()
                            .map(|addr| addr.port())
                            .unwrap_or(candidate);
                        bound_port.store(actual, Ordering::SeqCst);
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
                                if let Ok(clone) = stream.try_clone()
                                    && let Ok(mut slot) = writer_for_thread.lock()
                                {
                                    *slot = Some(Box::new(clone));
                                }
                                let context = SessionContext {
                                    events: &events,
                                    files: &files_for_thread,
                                    media: &media_for_thread,
                                    chats: &chats_for_thread,
                                    save_dir: &save_dir,
                                    running: &running,
                                };
                                serve_connection(&mut stream, &context, &log);
                                // 会话结束时用最后一帧生成缩略图（用户策略：每次会话结束保存一次）
                                if let Some(frame) = media_for_thread
                                    .lock()
                                    .ok()
                                    .and_then(|mut slot| slot.take())
                                {
                                    save_session_thumb(&thumbs_for_thread, &frame, &log);
                                }
                                if let Ok(mut slot) = writer_for_thread.lock() {
                                    *slot = None;
                                }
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
            transport: self
                .transport_label
                .lock()
                .map(|label| label.clone())
                .unwrap_or_else(|_| "未连接".to_string()),
            chats: self
                .chats
                .lock()
                .map(|chats| chats.clone())
                .unwrap_or_default(),
            thumbs: self
                .thumbs
                .lock()
                .map(|thumbs| thumbs.clone())
                .unwrap_or_default(),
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

    /// 发送一次点击（归一化坐标 0.0–1.0）。
    pub fn send_input_tap(&self, x: f32, y: f32) -> bool {
        self.send_input_event(sglink_interconnect::channel::InputEvent::Tap { x, y })
    }

    /// 发送一次系统按键（Android keycode：4=返回 3=主页 187=最近任务）。
    pub fn send_input_key(&self, code: u32) -> bool {
        self.send_input_event(sglink_interconnect::channel::InputEvent::Key { code, down: true })
    }

    /// 发送一次滑动（归一化坐标 + 时长毫秒）。
    pub fn send_input_swipe(
        &self,
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
        duration_ms: u32,
    ) -> bool {
        self.send_input_event(sglink_interconnect::channel::InputEvent::Swipe {
            from_x,
            from_y,
            to_x,
            to_y,
            duration_ms,
        })
    }

    fn send_input_event(&self, event: sglink_interconnect::channel::InputEvent) -> bool {
        let Ok(mut guard) = self.writer.lock() else {
            return false;
        };
        let Some(stream) = guard.as_mut() else {
            return false;
        };
        sglink_interconnect::channel::send_input(stream, &event).is_ok()
    }

    /// 发送一条聊天消息（纯文本）；未连接时返回 false。
    pub fn send_chat(&self, text: &str) -> bool {
        let Ok(mut guard) = self.writer.lock() else {
            return false;
        };
        let Some(stream) = guard.as_mut() else {
            return false;
        };
        let message = sglink_interconnect::channel::ChatMessage::new(
            "电脑",
            text,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_millis() as u64)
                .unwrap_or(0),
        );
        if sglink_interconnect::channel::send_chat(stream, &message).is_err() {
            return false;
        }
        if let Ok(mut list) = self.chats.lock() {
            list.push(ChatLine {
                sender: "电脑".to_string(),
                body: text.to_string(),
                outgoing: true,
            });
        }
        true
    }

    /// 取出最新一帧镜像数据（供 UI 解码上屏）。
    pub fn take_media(&self) -> Option<MediaFrame> {
        self.media.lock().ok().and_then(|mut slot| slot.take())
    }

    /// 向服务器登记「设备 ID → 局域网地址」，供「ID 连接」自动寻址。
    pub fn register_to_server(&self, server: &str, device_id: &str, lan_port: u16) {
        let local_ip = local_lan_ip();
        let lan_address = format!("{local_ip}:{lan_port}");
        if let Err(error) = sglink_relay::register_device(server, device_id, &lan_address) {
            self.log(format!("设备登记失败（{server}）：{error}"));
        } else {
            self.log(format!("已向服务器登记：{device_id} → {lan_address}"));
        }
    }

    /// 启动周期性重新登记（目录 TTL 默认 180 秒，这里每 60 秒刷新一次）。
    pub fn spawn_registration_keepalive(
        &self,
        server: String,
        device_id: String,
        lan_port: u16,
    ) -> std::thread::JoinHandle<()> {
        let log = {
            let logs = self.logs.clone();
            move |text: String| {
                if let Ok(mut list) = logs.lock() {
                    list.push(text);
                    if list.len() > 200 {
                        let drop = list.len() - 200;
                        list.drain(0..drop);
                    }
                }
            }
        };
        std::thread::spawn(move || {
            loop {
                let local_ip = local_lan_ip();
                let address = format!("{local_ip}:{lan_port}");
                if let Err(error) = sglink_relay::register_device(&server, &device_id, &address) {
                    log(format!("设备登记刷新失败：{error}"));
                }
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        })
    }

    /// 通过服务器查询设备地址（用于 ID 连接自动寻址）。
    pub fn lookup_device(&self, server: &str, device_id: &str) -> Option<String> {
        match sglink_relay::lookup_device(server, device_id) {
            Ok(address) => address,
            Err(error) => {
                self.log(format!("查询设备地址失败：{error}"));
                None
            }
        }
    }

    /// 直连对端（局域网）：作为发起方握手，然后进入会话循环。
    pub fn connect_direct(&self, address: String, device_id: String) -> bool {
        let log = {
            let logs = self.logs.clone();
            move |text: String| {
                if let Ok(mut list) = logs.lock() {
                    list.push(text);
                    if list.len() > 200 {
                        let drop = list.len() - 200;
                        list.drain(0..drop);
                    }
                }
            }
        };
        match TcpStream::connect(&address) {
            Ok(mut stream) => {
                let _ = stream.set_nodelay(true);
                let hello = InterconnectHello::new(LinkRole::Pc, device_id.as_str(), "SgLink 电脑");
                if Link::handshake(&mut stream, &hello).is_err() {
                    log(format!("直连握手失败：{address}"));
                    return false;
                }
                self.connected.store(true, Ordering::SeqCst);
                log(format!("直连成功：{address}"));
                if let Ok(clone) = stream.try_clone()
                    && let Ok(mut slot) = self.writer.lock()
                {
                    *slot = Some(Box::new(clone));
                }
                let running = self.running.clone();
                running.store(true, Ordering::SeqCst);
                let context = SessionContext {
                    events: &self.events,
                    files: &self.files,
                    media: &self.media,
                    chats: &self.chats,
                    save_dir: &default_save_dir(),
                    running: &running,
                };
                serve_connection(&mut stream, &context, &log);
                if let Ok(mut slot) = self.writer.lock() {
                    *slot = None;
                }
                if let Some(frame) = self.media.lock().ok().and_then(|mut slot| slot.take()) {
                    save_session_thumb(&self.thumbs, &frame, &log);
                }
                self.connected.store(false, Ordering::SeqCst);
                running.store(false, Ordering::SeqCst);
                log("直连会话结束".to_string());
                true
            }
            Err(error) => {
                log(format!("直连失败：{address}（{error}）"));
                false
            }
        }
    }

    /// P2P 打洞直连：STUN 取公网候选 → 经服务器交换候选 → 打洞 → QUIC → 互联握手 → 会话循环。
    ///
    /// `signal_server`：用于交换 ICE 候选的服务器（v7 默认 9585）。
    pub fn connect_p2p(&self, signal_server: String, room: String, device_id: String) -> bool {
        if self.running.swap(true, Ordering::SeqCst) {
            return false;
        }
        let log = {
            let logs = self.logs.clone();
            move |text: String| {
                if let Ok(mut list) = logs.lock() {
                    list.push(text);
                    if list.len() > 200 {
                        let drop = list.len() - 200;
                        list.drain(0..drop);
                    }
                }
            }
        };
        log(format!(
            "P2P：向 {signal_server} 交换打洞候选（房间 {room}）"
        ));

        // 说明：完整实现需要两端各自把候选放进服务器信箱，这里先做单端流程骨架，
        // 真机联调时补上「取对端候选」的轮询（SGLINK-SIGNAL take）。
        let socket = match sglink_p2p::punch::bind_socket(false) {
            Ok(socket) => socket,
            Err(error) => {
                log(format!("P2P：UDP 绑定失败 {error}"));
                self.running.store(false, Ordering::SeqCst);
                return false;
            }
        };
        let local_port = socket.local_addr().map(|addr| addr.port()).unwrap_or(0);
        log(format!("P2P：本机 UDP 端口 {local_port}"));

        // STUN 取公网映射（拿不到就回落中继）
        let mapped = sglink_p2p::stun::discover_public_address(std::time::Duration::from_secs(2));
        let Some(mapped) = mapped else {
            log("P2P：STUN 未拿到公网地址，将回落到中继".to_string());
            self.running.store(false, Ordering::SeqCst);
            return false;
        };
        log(format!("P2P：公网候选 {mapped}"));

        // 通过服务器信箱交换候选（put 自己 / take 对端）
        // 主叫方信箱 a / 对端信箱 b（被叫方反之）
        match p2p_signal_exchange(
            &signal_server,
            &room,
            "a",
            "b",
            &mapped.to_string(),
            Duration::from_secs(8),
        ) {
            Ok(Some(peer)) => {
                log(format!("P2P：拿到对端候选 {peer}"));
                let peer_addr: std::net::SocketAddr = match peer.parse() {
                    Ok(addr) => addr,
                    Err(error) => {
                        log(format!("P2P：对端候选无效 {error}"));
                        self.running.store(false, Ordering::SeqCst);
                        return false;
                    }
                };
                let token = p2p_token(&room, &device_id);
                match sglink_p2p::punch::punch(
                    socket,
                    &[peer_addr],
                    &token,
                    sglink_p2p::punch::PunchConfig::default(),
                ) {
                    sglink_p2p::punch::PunchOutcome::Punched { peer, socket } => {
                        log(format!("P2P：打洞成功 {peer}，建立 QUIC 通道"));
                        let tunnel = match sglink_p2p::tunnel::P2pTunnel::connect(socket, peer) {
                            Ok(tunnel) => tunnel,
                            Err(error) => {
                                log(format!("P2P：QUIC 连接失败 {error}，将回落到中继"));
                                self.running.store(false, Ordering::SeqCst);
                                return false;
                            }
                        };
                        // 拆成读半边（走会话循环）与写半边（放进 writer 槽供聊天/控制发送）
                        let (mut reader, mut writer_half) = tunnel.into_parts();
                        let hello =
                            InterconnectHello::new(LinkRole::Pc, device_id.as_str(), "SgLink 电脑");
                        let handshake_ok = {
                            let mut pair = ReadWritePair {
                                reader: &mut reader,
                                writer: &mut writer_half,
                            };
                            Link::handshake(&mut pair, &hello).is_ok()
                        };
                        if !handshake_ok {
                            log("P2P：握手失败，将回落到中继".to_string());
                            self.running.store(false, Ordering::SeqCst);
                            return false;
                        }
                        self.connected.store(true, Ordering::SeqCst);
                        self.running.store(true, Ordering::SeqCst);
                        set_label(&self.transport_label, "直连（P2P）");
                        log("P2P：握手成功，链路已建立（直连）".to_string());

                        if let Ok(mut slot) = self.writer.lock() {
                            *slot = Some(Box::new(writer_half));
                        }

                        let running = self.running.clone();
                        let save_dir = default_save_dir();
                        let context = SessionContext {
                            events: &self.events,
                            files: &self.files,
                            media: &self.media,
                            chats: &self.chats,
                            save_dir: &save_dir,
                            running: &running,
                        };
                        serve_connection(&mut reader, &context, &log);
                        if let Ok(mut slot) = self.writer.lock() {
                            *slot = None;
                        }
                        if let Some(frame) = self.media.lock().ok().and_then(|mut slot| slot.take())
                        {
                            save_session_thumb(&self.thumbs, &frame, &log);
                        }
                        self.connected.store(false, Ordering::SeqCst);
                        self.running.store(false, Ordering::SeqCst);
                        set_label(&self.transport_label, "未连接");
                        log("P2P：会话结束".to_string());
                        true
                    }
                    sglink_p2p::punch::PunchOutcome::Timeout => {
                        log("P2P：打洞超时，将回落到中继".to_string());
                        self.running.store(false, Ordering::SeqCst);
                        false
                    }
                }
            }
            Ok(None) => {
                log("P2P：对端尚未提交候选（需要两端同时在线）".to_string());
                self.running.store(false, Ordering::SeqCst);
                false
            }
            Err(error) => {
                log(format!("P2P：候选交换失败 {error}"));
                self.running.store(false, Ordering::SeqCst);
                false
            }
        }
    }

    /// 经中继连接对端（跨网络）：后台线程连接中继 → 声明房间 → 握手 → 会话循环。
    pub fn start_via_relay(&self, relay_addr: String, room: String, device_id: String) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let logs = self.logs.clone();
        let connected = self.connected.clone();
        let running = self.running.clone();
        let media = self.media.clone();
        let files = self.files.clone();
        let chats = self.chats.clone();
        let thumbs = self.thumbs.clone();
        let events = self.events.clone();
        let writer = self.writer.clone();
        let log = {
            let logs = logs.clone();
            move |text: String| {
                if let Ok(mut list) = logs.lock() {
                    list.push(text);
                    if list.len() > 200 {
                        let drop = list.len() - 200;
                        list.drain(0..drop);
                    }
                }
            }
        };
        std::thread::spawn(move || {
            let log_thread = log.clone();
            log_thread(format!("正在经服务器连接 {relay_addr}（连接码 {room}）"));
            let mut stream = match sglink_relay_client_connect(&relay_addr, &room) {
                Ok(stream) => stream,
                Err(error) => {
                    log_thread(format!("服务器连接失败：{error}"));
                    running.store(false, Ordering::SeqCst);
                    return;
                }
            };
            log_thread(format!("服务器已配对：{relay_addr} / {room}"));
            let hello = InterconnectHello::new(LinkRole::Pc, device_id.as_str(), "SgLink 电脑");
            if Link::handshake_responder(&mut stream, &hello).is_err() {
                log_thread("服务器握手失败".to_string());
                running.store(false, Ordering::SeqCst);
                return;
            }
            connected.store(true, Ordering::SeqCst);
            log_thread("服务器握手成功，链路已建立".to_string());
            if let Ok(clone) = stream.try_clone()
                && let Ok(mut slot) = writer.lock()
            {
                *slot = Some(Box::new(clone));
            }
            let save_dir = default_save_dir();
            let context = SessionContext {
                events: &events,
                files: &files,
                media: &media,
                chats: &chats,
                save_dir: &save_dir,
                running: &running,
            };
            serve_connection(&mut stream, &context, &log_thread);
            if let Ok(mut slot) = writer.lock() {
                *slot = None;
            }
            if let Some(frame) = media.lock().ok().and_then(|mut slot| slot.take()) {
                save_session_thumb(&thumbs, &frame, &log_thread);
            }
            connected.store(false, Ordering::SeqCst);
            running.store(false, Ordering::SeqCst);
            log_thread("服务器会话结束".to_string());
        });
    }

    pub fn log(&self, text: impl Into<String>) {
        self.push_log(text);
    }
}

/// 把会话最后一帧解码并保存为 PNG 缩略图（无媒体帧时跳过）。
fn save_session_thumb(
    thumbs: &Mutex<Vec<SessionThumb>>,
    frame: &MediaFrame,
    log: &impl Fn(String),
) {
    if frame.codec != 1 {
        return;
    }
    let Ok(mut decoder) = openh264::decoder::Decoder::new() else {
        log("thumb skip: decoder".to_string());
        return;
    };
    let decoded = match crate::video::decode_frame(&mut decoder, &frame.payload) {
        Ok(Some(value)) => value,
        Ok(None) => {
            log("thumb skip: decoder returned none".to_string());
            return;
        }
        Err(error) => {
            log(format!("thumb skip: decode error {error}"));
            return;
        }
    };
    let dir = thumbs_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        log(format!("thumb skip: mkdir {}", dir.display()));
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("session-{stamp}.png"));
    if let Err(error) = crate::frame::write_png(&path, &decoded.rgba, decoded.width, decoded.height)
    {
        log(format!("thumb skip: write error {error}"));
        return;
    }
    let label = format!("{}x{}", decoded.width, decoded.height);
    log(format!("会话结束：已保存缩略图 {}", path.display()));
    if let Ok(mut list) = thumbs.lock() {
        list.insert(
            0,
            SessionThumb {
                path,
                name: "我的手机".to_string(),
                at_label: label,
            },
        );
        list.truncate(3);
    }
}

/// 缩略图目录（缓存目录下的 SgLink/thumbs）。
pub fn thumbs_dir() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".cache"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("SgLink").join("thumbs")
}

/// 会话期间共享的状态句柄（避免参数过多）。
struct SessionContext<'a> {
    events: &'a AtomicU64,
    files: &'a Mutex<Vec<ReceivedFile>>,
    media: &'a Mutex<Option<MediaFrame>>,
    chats: &'a Mutex<Vec<ChatLine>>,
    save_dir: &'a std::path::Path,
    running: &'a AtomicBool,
}

fn serve_connection<S: std::io::Read>(
    stream: &mut S,
    context: &SessionContext<'_>,
    log: &impl Fn(String),
) {
    let SessionContext {
        events,
        files,
        media,
        chats,
        save_dir,
        running,
    } = *context;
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
            Ok(Some(Inbound::Input(event))) => {
                events.fetch_add(1, Ordering::SeqCst);
                log(format!("控制事件：{event:?}"));
            }
            Ok(Some(Inbound::Chat(message))) => {
                events.fetch_add(1, Ordering::SeqCst);
                log(format!(
                    "收到消息：{} — {}",
                    message.sender,
                    truncate(&message.body, 60)
                ));
                if let Ok(mut list) = chats.lock() {
                    list.push(ChatLine {
                        sender: message.sender,
                        body: message.body,
                        outgoing: false,
                    });
                    if list.len() > 200 {
                        let drop = list.len() - 200;
                        list.drain(0..drop);
                    }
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

/// 把读/写两半临时组合成一个 `Read + Write`（握手阶段需要同时读写）。
struct ReadWritePair<'a, R: std::io::Read, W: std::io::Write> {
    reader: &'a mut R,
    writer: &'a mut W,
}

impl<R: std::io::Read, W: std::io::Write> std::io::Read for ReadWritePair<'_, R, W> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl<R: std::io::Read, W: std::io::Write> std::io::Write for ReadWritePair<'_, R, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

/// 设置传输方式标签。
fn set_label(slot: &Mutex<String>, value: &str) {
    if let Ok(mut label) = slot.lock() {
        *label = value.to_string();
    }
}

/// 经服务器信箱交换 P2P 候选（双向轮询）。
///
/// 协议（sglink-relay 信箱）：
/// - 我方先把候选 `PUT` 到 `房间/我方信箱`
/// - 然后循环 `TAKE` 对端信箱，直到拿到候选或超时
///
/// `my_box` / `peer_box` 由 role 决定（两端约定不同名字）。
fn p2p_signal_exchange(
    server: &str,
    room: &str,
    my_box: &str,
    peer_box: &str,
    candidate: &str,
    timeout: Duration,
) -> std::io::Result<Option<String>> {
    fn command(server: &str, line: &str) -> std::io::Result<String> {
        use std::io::{BufRead, BufReader, Write};
        let mut stream = TcpStream::connect(server)?;
        stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
        stream.write_all(format!("{line}\n").as_bytes())?;
        stream.flush()?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply)?;
        Ok(reply.trim().to_string())
    }

    // 1) 投递自己的候选
    command(
        server,
        &format!("SGLINK-SIGNAL PUT {room} {my_box} {candidate}"),
    )?;

    // 2) 循环等待对端候选
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        let reply = command(server, &format!("SGLINK-SIGNAL TAKE {room} {peer_box}"))?;
        if reply != "SGLINK-NONE" && !reply.is_empty() {
            return Ok(Some(reply));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(None)
}

/// 打洞令牌：由房间号派生（两端一致）。
fn p2p_token(room: &str, device_id: &str) -> [u8; 16] {
    let mut token = [0u8; 16];
    for (index, byte) in room.bytes().chain(device_id.bytes()).enumerate() {
        token[index % 16] = token[index % 16].wrapping_add(byte).rotate_left(1);
    }
    token
}

/// 推断本机局域网地址（连不上外部时退回 127.0.0.1）。
///
/// 供 IP 页显示 `本机IP:9587`（L1 局域网直连地址）复用；只做 UDP `connect`
/// 取路由选出的本地地址，不发送任何数据。
pub fn local_lan_ip() -> String {
    use std::net::UdpSocket;
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("8.8.8.8:80")?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

/// 经中继加入房间（返回可直接握手的流）。
fn sglink_relay_client_connect(address: &str, room: &str) -> std::io::Result<TcpStream> {
    use std::io::Write;
    let mut stream = TcpStream::connect(address)?;
    stream.set_nodelay(true).ok();
    stream.write_all(format!("SGLINK-JOIN {room}\n").as_bytes())?;
    stream.flush()?;
    Ok(stream)
}
