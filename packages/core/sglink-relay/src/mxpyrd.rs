// SPDX-License-Identifier: AGPL-3.0-or-later
//! mxpyrd 协调 + 中继服务端的 1:1 复刻（裸 TCP，帧见 [`crate::protocol`]）。
//!
//! 唯一事实来源（逐函数对照，命名也尽量沿用）：
//!
//! | 本文件 | mxpyrd（`mxpyrd_server/internal/transport/`） |
//! |---|---|
//! | [`MxpyrdRelay::handle`] | `server.go` `(*Server).handle` |
//! | [`MxpyrdRelay::serve_request_id`] | `server.go` `serveRequestID` |
//! | [`MxpyrdRelay::serve_host`] | `server.go` `serveHost` |
//! | [`MxpyrdRelay::serve_viewer`] | `server.go` `serveViewer` |
//! | [`MxpyrdRelay::accept_session`] | `server.go` `acceptSession` |
//! | [`MxpyrdRelay::bridge`] / `pump` | `server.go` `bridge` / `pump` |
//! | [`MxpyrdRelay::serve_join`] / `bridge_join` | `server.go` `serveJoin` |
//! | [`MxpyrdRelay::pick_relay`] | `server.go` `Balancer.Pick`（按需探测，见 README 差异表） |
//! | `check_access` / `access_mac` | `access.go` |
//! | `make_relay_ticket` / `check_relay_ticket` | `identity.go` |
//! | `verify_signature` / `id_message` / `reg_message` | `identity.go` |
//! | [`IdRegistry`] | `internal/registry/registry.go`（内存版） |
//! | `client` 函数组 | `client.go` / `host.go`（viewer 与 host 两端的最小客户端） |
//!
//! 会话内容始终由两端自己做密码握手与端到端加密，中继只搬字节，永远看不到口令。
//!
//! ## 载具（Web 客户端）
//!
//! 状态机本身只依赖「一条双向字节流」，不假定它是 TCP：`TcpStream` 走
//! [`ByteStream`] 的默认实现，浏览器则通过 `GET /mxpyrd` WebSocket 端点
//! （见 `sglink-server` 的 `mxpyrd_ws.rs`）把同一条帧协议塞进二进制消息。
//! 两者的房间表是同一份 [`MxpyrdRelay`] 状态，所以「桌面端裸 TCP 注册 +
//! 浏览器 WS 连接」可以直接配对。详见 `docs/ai/调研-Web端L3迁移mxpyrd.md`。

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, VerifyingKey};

use crate::protocol::{self, Frame, ProtocolError, frame_type};

/// mxpyrd 状态机看到的一条双向字节流。
///
/// 状态机（[`MxpyrdRelay::handle_stream`]）只要求 `Read + Write + Send + 'static`；
/// [`duplicate`](ByteStream::duplicate) 再要一个「只用来写」的等价句柄（TCP 用
/// `try_clone`，WebSocket 适配器克隆发送端），这样写半可以放进 [`Signal`] 的锁里，
/// 读半留在 `BufReader` 里被阻塞读——与 Go 版 `net.Conn` 的读写分离一致。
///
/// [`shutdown`](ByteStream::shutdown) 与 [`set_read_timeout`](ByteStream::set_read_timeout)
/// 默认是空实现：没有 socket 语义的载具（WS 通道）不需要它们。
pub trait ByteStream: Read + Write + Send + std::fmt::Debug + 'static {
    /// 复制出一个只用于写的句柄（与原始流共享同一条连接）。
    fn duplicate(&self) -> io::Result<Box<dyn ByteStream>>;

    /// 关掉整条连接的两个方向，把阻塞在读/写里的线程放出来。
    fn shutdown(&self) {}

    /// 设置读超时（没有 socket 语义的载具可忽略）。
    fn set_read_timeout(&self, _timeout: Option<Duration>) {}
}

impl ByteStream for TcpStream {
    fn duplicate(&self) -> io::Result<Box<dyn ByteStream>> {
        Ok(Box::new(self.try_clone()?))
    }

    fn shutdown(&self) {
        // 显式走 `TcpStream`，否则会解析到本 trait 的同名方法而无限递归。
        let _ = TcpStream::shutdown(self, Shutdown::Both);
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ = TcpStream::set_read_timeout(self, timeout);
    }
}

/// 装箱后的双向字节流（写半存进 [`Signal`]）。
pub type BoxStream = Box<dyn ByteStream>;
/// 帧读半：`BufReader` 包着任意 [`ByteStream`]。
pub type FrameReader = BufReader<BoxStream>;

/// 被控端静默多久后不再独占房间（对应 Go `hostStaleAfter = 45s`）。
pub const HOST_STALE_AFTER: Duration = Duration::from_secs(45);
/// 等待被控端响应连接请求的默认时长（对应 Go 的 20s 缺省值）。
pub const DEFAULT_PAIR_TIMEOUT: Duration = Duration::from_secs(20);
/// 签名/准入证明允许的时间偏差（对应 Go `sigWindow`）。
pub const SIG_WINDOW: Duration = Duration::from_secs(10 * 60);
/// 房间争用失败时给操作者看的文案（对应 Go `msgRoomBusy`）。
pub const MSG_ROOM_BUSY: &str = "该 ID 已有另一台被控端在线，请换一个 ID";
/// 帧格式错误（对应 Go 的 `bad key`）。
pub const MSG_BAD_KEY: &str = "bad key";
/// 未知请求（对应 Go 的 `unknown request`）。
pub const MSG_UNKNOWN_REQUEST: &str = "unknown request";
/// 被控端不在线（对应 Go 的 `offline`）。
pub const MSG_OFFLINE: &str = "offline";
/// 被控端没在 `pair_timeout` 内接单（对应 Go 的 `被控端未响应`）。
pub const MSG_NO_ANSWER: &str = "被控端未响应";
/// 中继满载（对应 Go 的 `服务器中转连接数已满`）。
pub const MSG_RELAY_FULL: &str = "服务器中转连接数已满";
/// 所有中继节点都满（对应 Go 的 `所有中继服务器都已满，请稍后再试`）。
pub const MSG_ALL_RELAYS_FULL: &str = "所有中继服务器都已满，请稍后再试";
/// 纯中继节点收到注册/连接请求（对应 Go 的同名文案）。
pub const MSG_RELAY_ONLY: &str = "该服务器只做中继，请在客户端填写 ID 服务器地址";
/// 未配置中继 secret 的节点收到 `join`（对应 Go 的同名文案）。
pub const MSG_NO_RELAY_SECRET: &str = "该服务器未开启中继（未配置 secret）";
/// 同侧重复 join（对应 Go 的 `重复的中继请求`）。
pub const MSG_DUPLICATE_JOIN: &str = "重复的中继请求";
/// 对端没在时限内连到中继（对应 Go 的 `对方未连到中继`）。
pub const MSG_PEER_MISSING: &str = "对方未连到中继";
/// 缺少设备公钥（对应 registry 的 `缺少设备公钥`）。
pub const MSG_NO_DEVICE_PUB: &str = "缺少设备公钥";
/// 服务器要求准入密钥（对应 access.go）。
pub const MSG_NEED_ACCESS_KEY: &str = "服务器需要准入密钥";
/// 服务器准入密钥不正确（对应 access.go）。
pub const MSG_BAD_ACCESS_KEY: &str = "服务器准入密钥不正确";
/// 设备时间偏差过大（对应 identity.go）。
pub const MSG_CLOCK_SKEW: &str = "设备时间与服务器相差超过 10 分钟，请校准时间";
/// 设备公钥格式错误。
pub const MSG_BAD_PUB: &str = "设备公钥格式错误";
/// 设备签名无效。
pub const MSG_BAD_SIG: &str = "设备签名无效";
/// 工单格式错误。
pub const MSG_BAD_TICKET: &str = "中继凭证格式错误";
/// 工单签名不匹配。
pub const MSG_BAD_TICKET_MAC: &str = "中继凭证无效（ID 服务和中继的 secret 不一致？）";
/// 工单过期。
pub const MSG_TICKET_EXPIRED: &str = "中继凭证已过期";
/// `join` 的 `mode` 既不是 `v` 也不是 `h`。
pub const MSG_BAD_SIDE: &str = "bad side";
/// 没有该会话。
pub const MSG_NO_SUCH_SESSION: &str = "no such session";

/// mxpyrd 中继错误。
#[derive(Debug, thiserror::Error)]
pub enum MxpyrdError {
    /// 网络/IO 错误。
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// 帧协议错误。
    #[error("protocol: {0}")]
    Protocol(#[from] ProtocolError),
    /// 对端回了 `error` 帧（`msg` 原样带出）。
    #[error("server: {0}")]
    Server(String),
    /// 配置不合法。
    #[error("config: {0}")]
    Config(String),
    /// 会话在协议层失败（对端离线、超时等）。
    #[error("{0}")]
    Session(String),
}

/// 两端共享的中继会话计数（9585 WS 中继与 9586 mxpyrd 中继共用一份）。
#[derive(Debug)]
pub struct RelayLoad {
    count: AtomicUsize,
    max: usize,
}

impl RelayLoad {
    /// 新建计数器；`max = 0` 表示不限。
    pub fn new(max: usize) -> Self {
        Self {
            count: AtomicUsize::new(0),
            max,
        }
    }

    /// 会话上限，`0` 为不限（mxpyrd `status.max`）。
    pub fn max(&self) -> usize {
        self.max
    }

    /// 当前中继中的会话数（mxpyrd `status.n`）。
    pub fn current(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    /// 还有余量时占一个名额；返回的守卫 drop 时自动归还。
    pub fn try_acquire(self: &Arc<Self>) -> Option<RelayGuard> {
        let mut current = self.count.load(Ordering::SeqCst);
        loop {
            if self.max > 0 && current >= self.max {
                return None;
            }
            match self.count.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Some(RelayGuard {
                        load: Arc::clone(self),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

/// [`RelayLoad`] 的会话名额守卫：drop 时归还。
#[derive(Debug)]
pub struct RelayGuard {
    load: Arc<RelayLoad>,
}

impl RelayGuard {
    /// 当前会话数（含自己）。
    pub fn current(&self) -> usize {
        self.load.current()
    }
}

impl Drop for RelayGuard {
    fn drop(&mut self) {
        self.load.count.fetch_sub(1, Ordering::SeqCst);
    }
}

/// mxpyrd 服务端配置（对应 Go `transport.Server` 的可调字段）。
#[derive(Debug, Clone)]
pub struct MxpyrdConfig {
    /// 等待被控端接单的时长。
    pub pair_timeout: Duration,
    /// 两端共享的会话计数/上限。
    pub load: Arc<RelayLoad>,
    /// 准入密钥（对应 `AccessKey`）。
    pub access_key: Option<Vec<u8>>,
    /// 兼容期放行没有准入密钥的客户端（对应 `AllowNoAccessKey`）。
    pub allow_no_access_key: bool,
    /// 中继工单 secret；`None` 时本机不当中继节点（对应 `RelaySecret`）。
    pub relay_secret: Option<Vec<u8>>,
    /// 纯中继节点（对应 `RelayOnly`）。
    pub relay_only: bool,
    /// 中继节点列表（对应 `[relay] nodes`）；非空时按需探测后把会话导过去。
    pub relay_nodes: Vec<String>,
    /// 探测不到节点或节点都满时，本机是否兜底中继（对应 `SelfFallback`）。
    pub relay_here: bool,
    /// `false` 时打印连接日志。
    pub log: bool,
}

impl Default for MxpyrdConfig {
    fn default() -> Self {
        Self {
            pair_timeout: DEFAULT_PAIR_TIMEOUT,
            load: Arc::new(RelayLoad::new(0)),
            access_key: None,
            allow_no_access_key: false,
            relay_secret: None,
            relay_only: false,
            relay_nodes: Vec::new(),
            relay_here: true,
            log: true,
        }
    }
}

impl MxpyrdConfig {
    /// 从进程环境读可选设置：`SGLINK_RELAY_ACCESS_KEY`（准入密钥）、
    /// `SGLINK_RELAY_SECRET`（中继工单 secret）、`SGLINK_RELAY_MAX_SESSIONS`（上限，
    /// 默认 0 = 不限）、`SGLINK_RELAY_NODES`（逗号分隔的远端中继地址）。
    ///
    /// 如果已经配置了外部共享的 [`RelayLoad`]（`sglink-server` 里 9585/9586 共用
    /// 一份），`max` 以外部那份为准，这里只设置上限值。
    pub fn from_env(load: Arc<RelayLoad>) -> Self {
        let env = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let mut config = Self {
            load,
            ..Self::default()
        };
        if let Some(key) = env("SGLINK_RELAY_ACCESS_KEY") {
            config.access_key = Some(key.into_bytes());
        }
        if let Some(secret) = env("SGLINK_RELAY_SECRET") {
            config.relay_secret = Some(secret.into_bytes());
        }
        if let Some(nodes) = env("SGLINK_RELAY_NODES") {
            config.relay_nodes = nodes
                .split(',')
                .map(|node| node.trim().to_string())
                .filter(|node| !node.is_empty())
                .collect();
        }
        config
    }
}

/// 一条帧通道的写半（对应 Go 的 `signal`：连接 + 写锁）。
#[derive(Debug)]
pub struct Signal {
    write: Mutex<BoxStream>,
}

impl Signal {
    fn new(stream: BoxStream) -> Self {
        Self {
            write: Mutex::new(stream),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BoxStream> {
        self.write
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 写出一帧。
    pub fn send(&self, frame: &Frame) -> Result<(), ProtocolError> {
        let mut stream = self.lock();
        protocol::write_frame(&mut *stream, frame)
    }

    /// 写出一段裸字节（切中继之后用；与帧共用同一把锁，保证不交错）。
    pub fn write_raw(&self, bytes: &[u8]) -> io::Result<()> {
        let mut stream = self.lock();
        stream.write_all(bytes)
    }

    /// 关掉这条连接（两个方向），把阻塞在读写里的线程放出来。
    pub fn shutdown(&self) {
        self.lock().shutdown();
    }

    /// 设置读超时（作用在同一 socket 上，读半会一起生效）。
    fn set_read_timeout(&self, timeout: Option<Duration>) {
        self.lock().set_read_timeout(timeout);
    }
}

/// 把一段流包装成 [`Write`]，写的时候复用 [`Signal`] 的锁。
struct LockedWriter<'a>(&'a Signal);

impl Write for LockedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write_raw(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 被控端的一条控制连接（对应 Go `hostEntry`）。
#[derive(Debug)]
struct HostEntry {
    /// 注册方 `register.id`（老客户端为空）。
    inst: String,
    signal: Arc<Signal>,
    /// 最近一帧的时间（Unix 纳秒）；它每 20 秒 ping 一次。
    seen: AtomicI64,
}

impl HostEntry {
    fn mark_seen(&self) {
        self.seen.store(now_nanos(), Ordering::SeqCst);
    }

    fn silent_for(&self) -> Duration {
        let silent = now_nanos().saturating_sub(self.seen.load(Ordering::SeqCst));
        Duration::from_nanos(silent.max(0) as u64)
    }
}

/// 等待被控端接单的会话（对应 Go `pendingSess`）。
#[derive(Debug)]
struct PendingSess {
    key: String,
    tx: std::sync::mpsc::Sender<HostSide>,
}

/// 被控端那一侧的已接单连接。
#[derive(Debug)]
struct HostSide {
    signal: Arc<Signal>,
    reader: FrameReader,
    ver: i32,
}

/// 远端中继上的一个 `join`（对应 Go `joinWait`）。
#[derive(Debug)]
struct JoinWait {
    side: String,
    signal: Arc<Signal>,
    reader: Mutex<Option<FrameReader>>,
    /// 先到者用它把「后到者自己」递给等待中的线程（对应 Go 的 `peer chan`）。
    peer: std::sync::mpsc::Sender<Arc<JoinWait>>,
}

impl JoinWait {
    fn take_reader(&self) -> Option<FrameReader> {
        self.reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

/// 内存版 ID 数据库（对应 mxpyrd `internal/registry`，本实现不落盘）。
#[derive(Debug, Default)]
pub struct IdRegistry {
    inner: Mutex<RegistryData>,
}

#[derive(Debug, Default)]
struct RegistryData {
    by_pub: HashMap<String, String>,
    ids: HashMap<String, String>,
    keys: HashMap<String, String>,
}

impl IdRegistry {
    /// 空库。
    pub fn new() -> Self {
        Self::default()
    }

    /// 申请/确认设备 ID（对应 `Registry.RequestID`）。
    ///
    /// `want` 合法（9 位十进制、不以 0 开头）且空闲时沿用它，否则随机分配。
    pub fn request_id(&self, pub_key: &str, want: &str) -> Result<String, String> {
        if pub_key.is_empty() {
            return Err(MSG_NO_DEVICE_PUB.to_string());
        }
        let mut data = self.lock();
        if let Some(id) = data.by_pub.get(pub_key) {
            return Ok(id.clone());
        }
        let want = want.trim();
        let mut id = String::new();
        if valid_id(want) && !data.ids.contains_key(want) {
            id = want.to_string();
        }
        for _ in 0..100 {
            if !id.is_empty() {
                break;
            }
            let candidate = random_id();
            if !data.ids.contains_key(&candidate) {
                id = candidate;
            }
        }
        if id.is_empty() {
            return Err("无法分配 ID".to_string());
        }
        data.ids.insert(id.clone(), pub_key.to_string());
        data.by_pub.insert(pub_key.to_string(), id.clone());
        Ok(id)
    }

    /// 查设备公钥当前持有的 ID。
    pub fn id_of(&self, pub_key: &str) -> Option<String> {
        self.lock().by_pub.get(pub_key).cloned()
    }

    /// 守卫被控端对房间键的占用（对应 `Registry.ClaimKey`）。
    pub fn claim_key(&self, key: &str, room: &str, pub_key: &str) -> Result<(), String> {
        let mut data = self.lock();
        if let Some(owner) = data.keys.get(key)
            && owner != pub_key
            && (pub_key.is_empty() || data.by_pub.contains_key(owner))
        {
            return Err(MSG_ID_TAKEN.to_string());
        }
        if pub_key.is_empty() {
            // 老客户端拿不出设备密钥，只能拒绝已被绑定设备占用的 ID。
            if !room.is_empty() && data.ids.contains_key(room) {
                return Err(MSG_ID_TAKEN.to_string());
            }
            return Ok(());
        }
        let Some(id) = data.by_pub.get(pub_key).cloned() else {
            return Err("设备尚未申请 ID".to_string());
        };
        if !room.is_empty() && room != id {
            return Err(format!("该设备的 ID 是 {id}，不是 {room}"));
        }
        data.keys.insert(key.to_string(), pub_key.to_string());
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, RegistryData> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// ID 已被另一台设备占用（对应 registry 的 `ErrTaken`）。
pub const MSG_ID_TAKEN: &str =
    "该 ID 已被另一台设备占用（如重装过系统，请让管理员在服务器上释放该 ID）";

/// mxpyrd 协调 + 中继服务端。
///
/// 一个进程里通常只有一个（`sglink-relay` 二进制、`sglink-server` 的 9586 监听），
/// 所有状态都在内存里；会话计数可以由多个端点共享（见 [`RelayLoad`]）。
#[derive(Debug)]
pub struct MxpyrdRelay {
    config: MxpyrdConfig,
    state: Mutex<State>,
    registry: IdRegistry,
}

#[derive(Debug, Default)]
struct State {
    hosts: HashMap<String, Arc<HostEntry>>,
    pending: HashMap<String, PendingSess>,
    joins: HashMap<String, Arc<JoinWait>>,
}

impl MxpyrdRelay {
    /// 用给定配置构造（不监听）。
    pub fn new(config: MxpyrdConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            state: Mutex::new(State::default()),
            registry: IdRegistry::new(),
        })
    }

    /// 从环境变量（`SGLINK_RELAY_*`）构造。
    pub fn from_env(load: Arc<RelayLoad>) -> Arc<Self> {
        Self::new(MxpyrdConfig::from_env(load))
    }

    /// 当前中继中的会话数。
    pub fn relays(&self) -> usize {
        self.config.load.current()
    }

    /// 会话上限（`0` 不限）。
    pub fn max_relays(&self) -> usize {
        self.config.load.max()
    }

    /// `status` 帧用的 `(n, max)`。
    pub fn status(&self) -> (i32, i32) {
        (self.relays() as i32, self.max_relays() as i32)
    }

    /// 绑定地址并在后台线程里服务，返回实际监听地址。
    pub fn start(self: &Arc<Self>, address: &str) -> Result<SocketAddr, MxpyrdError> {
        let listener = TcpListener::bind(address)?;
        let local = listener.local_addr()?;
        self.spawn(listener);
        Ok(local)
    }

    /// 在后台线程里服务一个已绑定的监听器。
    pub fn spawn(self: &Arc<Self>, listener: TcpListener) -> std::thread::JoinHandle<()> {
        let relay = Arc::clone(self);
        std::thread::spawn(move || {
            if let Err(error) = relay.serve(listener) {
                relay.log(&format!("监听结束: {error}"));
            }
        })
    }

    /// 接受连接直到监听器出错（对应 Go `(*Server).Serve`）。
    pub fn serve(self: &Arc<Self>, listener: TcpListener) -> io::Result<()> {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let relay = Arc::clone(self);
                    std::thread::spawn(move || relay.handle(stream));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn log(&self, line: &str) {
        if self.config.log {
            eprintln!("[mxpyrd] {line}");
        }
    }

    /// 处理一条新 TCP 连接（对应 Go `(*Server).handle`）。
    ///
    /// 只是 [`handle_stream`](Self::handle_stream) 的薄封装：补上 `TCP_NODELAY`
    /// 与 peer 地址，其余逻辑与被控端/浏览器走哪条载具无关。
    pub fn handle(self: &Arc<Self>, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let peer = stream.peer_addr().ok();
        self.handle_stream(stream, peer);
    }

    /// 在任意双向字节流上跑同一套 mxpyrd 状态机（`GET /mxpyrd` WebSocket 用）。
    ///
    /// `stream` 只需要 `Read + Write + Send + 'static`（见 [`ByteStream`]）；
    /// `peer` 只用于日志。裸 TCP 与 WS 会话共享同一个房间表，所以「桌面端用
    /// mxpyrd 帧注册、浏览器用 WS 消息连接」可以正常配对。
    pub fn handle_stream<S: ByteStream>(self: &Arc<Self>, stream: S, peer: Option<SocketAddr>) {
        self.handle_boxed(Box::new(stream), peer);
    }

    fn handle_boxed(self: &Arc<Self>, stream: BoxStream, peer: Option<SocketAddr>) {
        if let Some(peer) = peer {
            self.log(&format!("connection from {peer}"));
        }
        stream.set_read_timeout(Some(Duration::from_secs(20)));
        let Ok(write_half) = stream.duplicate() else {
            return;
        };
        let signal = Arc::new(Signal::new(write_half));
        let mut reader = BufReader::with_capacity(32 << 10, stream);

        let Ok(frame) = protocol::read_frame(&mut reader) else {
            return;
        };
        match frame.t.as_str() {
            frame_type::STATUS => {
                let (n, max) = self.status();
                let _ = signal.send(
                    &Frame::new(frame_type::STATUS)
                        .with_status(n, max)
                        .with_ver(protocol::PROTO_VERSION),
                );
                return;
            }
            frame_type::JOIN => {
                self.serve_join(signal, reader, frame);
                return;
            }
            frame_type::REQUEST_ID => {
                self.serve_request_id(&signal, &frame);
                return;
            }
            _ => {}
        }
        if self.config.relay_only {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_RELAY_ONLY));
            return;
        }
        if matches!(frame.t.as_str(), frame_type::REGISTER | frame_type::CONNECT)
            && let Err(reason) = self.check_access(&frame)
        {
            self.log(&format!("{} refused: {reason}", frame.t));
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
            return;
        }
        if frame.key().len() != 64 {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_BAD_KEY));
            return;
        }
        match frame.t.as_str() {
            frame_type::REGISTER => self.serve_host(signal, reader, frame),
            frame_type::CONNECT => self.serve_viewer(signal, reader, frame),
            frame_type::ACCEPT => self.accept_session(signal, reader, frame),
            _ => {
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_UNKNOWN_REQUEST));
            }
        }
    }

    /// 设备申请 ID（对应 Go `serveRequestID`）。
    fn serve_request_id(&self, signal: &Signal, frame: &Frame) {
        if self.config.relay_only {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_UNKNOWN_REQUEST));
            return;
        }
        if let Err(reason) = self.check_access(frame) {
            self.log(&format!("id request refused: {reason}"));
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
            return;
        }
        let pub_key = frame.pub_key.clone().unwrap_or_default();
        let message = id_message(&pub_key, frame.room(), frame.ts());
        if let Err(reason) = verify_signature(&pub_key, &message, frame.sig.as_deref(), frame.ts())
        {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
            return;
        }
        match self.registry.request_id(&pub_key, frame.room()) {
            Ok(id) => {
                self.log(&format!("id {id} -> device {}", short(&pub_key)));
                let _ = signal.send(
                    &Frame::new(frame_type::ASSIGNED)
                        .with_room(id)
                        .with_ver(protocol::PROTO_VERSION),
                );
            }
            Err(reason) => {
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
            }
        }
    }

    /// 被控端注册（对应 Go `serveHost`）。
    fn serve_host(self: &Arc<Self>, signal: Arc<Signal>, mut reader: FrameReader, request: Frame) {
        let key = request.key().to_string();
        if !self.claim_host_room(&request, &signal) {
            return;
        }
        let entry = Arc::new(HostEntry {
            inst: request.id.clone().unwrap_or_default(),
            signal: Arc::clone(&signal),
            seen: AtomicI64::new(now_nanos()),
        });

        // 房间争用：另一台「活着」的被控端已占着这个房间时，拒绝新来的，
        // 否则两边会互相把对方踢下线（对应 Go 的 hostStaleAfter 判定）。
        let replaced = {
            let mut state = self.lock_state();
            let older = state.hosts.get(&key).cloned();
            if let Some(older) = &older
                && (request.id.as_deref().unwrap_or("").is_empty() || older.inst != entry.inst)
                && older.silent_for() < HOST_STALE_AFTER
            {
                drop(state);
                self.log(&format!("host refused {}: room busy", short(&key)));
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_ROOM_BUSY));
                return;
            }
            state.hosts.insert(key.clone(), Arc::clone(&entry));
            older
        };
        if let Some(older) = replaced {
            // 同一被控端重连，或上一条注册已经死了：替换掉它。
            older.signal.shutdown();
        }

        self.log(&format!("host online {}", short(&key)));
        if signal.send(&Frame::new(frame_type::REGISTERED)).is_err() {
            self.forget_host(&key, &entry);
            return;
        }
        loop {
            signal.set_read_timeout(Some(Duration::from_secs(90)));
            match protocol::read_frame(&mut reader) {
                Ok(frame) => {
                    entry.mark_seen();
                    if frame.t == frame_type::PING
                        && signal.send(&Frame::new(frame_type::PONG)).is_err()
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        self.forget_host(&key, &entry);
        self.log(&format!("host offline {}", short(&key)));
    }

    /// 注册确认前的前置校验：设备签名 + 房间键归属（对应 `serveHost` 开头）。
    fn claim_host_room(&self, request: &Frame, signal: &Signal) -> bool {
        let key = request.key();
        let room = request.room().trim();
        let pub_key = request.pub_key.clone().unwrap_or_default();
        if !pub_key.is_empty() {
            let message = reg_message(key, room, request.ts());
            if let Err(reason) =
                verify_signature(&pub_key, &message, request.sig.as_deref(), request.ts())
            {
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
                return false;
            }
        }
        match self.registry.claim_key(key, room, &pub_key) {
            Ok(()) => true,
            Err(reason) => {
                self.log(&format!("host refused {}: {reason}", short(key)));
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
                false
            }
        }
    }

    fn forget_host(&self, key: &str, entry: &Arc<HostEntry>) {
        let mut state = self.lock_state();
        if let Some(current) = state.hosts.get(key)
            && Arc::ptr_eq(current, entry)
        {
            state.hosts.remove(key);
        }
    }

    /// viewer 想连某个房间（对应 Go `serveViewer`）。
    fn serve_viewer(self: &Arc<Self>, signal: Arc<Signal>, reader: FrameReader, request: Frame) {
        let key = request.key().to_string();
        let host = self.lock_state().hosts.get(&key).cloned();
        let Some(host) = host else {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_OFFLINE));
            return;
        };

        let sid = random_hex(16);
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut state = self.lock_state();
            state.pending.insert(
                sid.clone(),
                PendingSess {
                    key: key.clone(),
                    tx,
                },
            );
        }
        let incoming = Frame::new(frame_type::INCOMING)
            .with_sid(sid.clone())
            .with_mode(request.mode());
        if host.signal.send(&incoming).is_err() {
            self.lock_state().pending.remove(&sid);
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_OFFLINE));
            return;
        }

        let side = match rx.recv_timeout(self.config.pair_timeout) {
            Ok(side) => side,
            Err(_) => {
                self.lock_state().pending.remove(&sid);
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_NO_ANSWER));
                return;
            }
        };
        self.lock_state().pending.remove(&sid);

        signal.set_read_timeout(None);
        side.signal.set_read_timeout(None);
        let paired = Frame::new(frame_type::PAIRED);
        if signal.send(&paired).is_err() || side.signal.send(&paired).is_err() {
            return;
        }
        self.log(&format!("session {} paired", short(&sid)));
        let can_redirect =
            request.ver() >= protocol::PROTO_VERSION && side.ver >= protocol::PROTO_VERSION;
        self.bridge(sid, signal, reader, side, can_redirect);
    }

    /// 被控端接单（对应 Go `acceptSession`）。
    fn accept_session(self: &Arc<Self>, signal: Arc<Signal>, reader: FrameReader, frame: Frame) {
        let sid = frame.sid().to_string();
        let pending = {
            let mut state = self.lock_state();
            match state.pending.get(&sid) {
                Some(pending) if pending.key == frame.key() => state.pending.remove(&sid),
                _ => None,
            }
        };
        let Some(pending) = pending else {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_NO_SUCH_SESSION));
            return;
        };
        let _ = pending.tx.send(HostSide {
            signal,
            reader,
            ver: frame.ver(),
        });
    }

    /// 配对后的信令转发 + 切中继（对应 Go `bridge`）。
    fn bridge(
        self: &Arc<Self>,
        sid: String,
        viewer_signal: Arc<Signal>,
        viewer_reader: FrameReader,
        host_side: HostSide,
        can_redirect: bool,
    ) {
        let HostSide {
            signal: host_signal,
            reader: host_reader,
            ..
        } = host_side;

        let viewer_pump = Arc::clone(self);
        let host_pump = Arc::clone(self);
        let sid_up = sid.clone();
        let sid_down = sid;
        let viewer_up = Arc::clone(&viewer_signal);
        let host_up = Arc::clone(&host_signal);

        // 两条泵共享「已经切成中继」与「已占会话名额」（对应 Go 里 bridge 的
        // `var relayed atomic.Bool` / `counted atomic.Bool`）。
        let relayed = Arc::new(AtomicBool::new(false));
        let slot: Arc<Mutex<Option<RelayGuard>>> = Arc::new(Mutex::new(None));
        let relayed_up = Arc::clone(&relayed);
        let relayed_down = Arc::clone(&relayed);
        let slot_up = Arc::clone(&slot);
        let slot_down = Arc::clone(&slot);
        let viewer_down = Arc::clone(&viewer_signal);
        let host_down = Arc::clone(&host_signal);

        // 两条泵：任意一条读完就关掉两侧，把另一条从阻塞读里放出来
        // （与 Go 的 `<-done; v.Close(); h.Close()` 等价）。
        std::thread::scope(|scope| {
            scope.spawn(move || {
                viewer_pump.pump(
                    &sid_up,
                    viewer_reader,
                    &viewer_up,
                    &host_up,
                    frame_type::RELAY,
                    true,
                    can_redirect,
                    &relayed_up,
                    &slot_up,
                );
                viewer_up.shutdown();
                host_up.shutdown();
            });
            scope.spawn(move || {
                host_pump.pump(
                    &sid_down,
                    host_reader,
                    &host_down,
                    &viewer_down,
                    frame_type::RELAY_ACK,
                    false,
                    can_redirect,
                    &relayed_down,
                    &slot_down,
                );
                host_down.shutdown();
                viewer_down.shutdown();
            });
        });
        // 两条泵都结束了：归还会话名额（对应 Go 里 `if counted { relays.Add(-1) }`）。
        drop(slot);
    }

    /// 单方向泵：转发信令帧，看到 `switch_on` 帧后开始搬裸字节。
    #[allow(clippy::too_many_arguments)]
    fn pump(
        &self,
        sid: &str,
        mut reader: FrameReader,
        src: &Arc<Signal>,
        dst: &Arc<Signal>,
        switch_on: &str,
        from_viewer: bool,
        can_redirect: bool,
        relayed: &AtomicBool,
        slot: &Mutex<Option<RelayGuard>>,
    ) {
        loop {
            if !relayed.load(Ordering::SeqCst) {
                src.set_read_timeout(Some(Duration::from_secs(90)));
            }
            let Ok(frame) = protocol::read_frame(&mut reader) else {
                break;
            };
            let action = match frame.t.as_str() {
                frame_type::OFFER
                | frame_type::ANSWER
                | frame_type::CAND
                | frame_type::P2P_OK
                | frame_type::NO_P2P => PumpAction::Forward,
                frame_type::RELAY => {
                    if !from_viewer {
                        PumpAction::Skip
                    } else {
                        match self.relay_verdict(sid, can_redirect, src, dst) {
                            RelayVerdict::Abort => PumpAction::Stop,
                            RelayVerdict::Here(guard) => {
                                *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                    guard;
                                relayed.store(true, Ordering::SeqCst);
                                PumpAction::Forward
                            }
                        }
                    }
                }
                frame_type::RELAY_ACK => {
                    if from_viewer || !relayed.load(Ordering::SeqCst) {
                        PumpAction::Skip
                    } else {
                        PumpAction::Forward
                    }
                }
                _ => PumpAction::Skip,
            };
            match action {
                PumpAction::Skip => continue,
                PumpAction::Stop => break,
                PumpAction::Forward => {
                    if dst.send(&frame).is_err() {
                        break;
                    }
                    if frame.t == switch_on {
                        break;
                    }
                }
            }
        }
        src.set_read_timeout(None);
        let bytes = io::copy(&mut reader, &mut LockedWriter(dst)).unwrap_or_default();
        if relayed.load(Ordering::SeqCst) {
            self.log(&format!(
                "relay {} pipe {} closed after {bytes} bytes",
                short(sid),
                if from_viewer { "up" } else { "down" }
            ));
        }
    }

    /// 处理 viewer 的 `relay` 请求（对应 Go `bridge` 里 `case tRelay` 的分支）。
    fn relay_verdict(
        &self,
        sid: &str,
        can_redirect: bool,
        src: &Arc<Signal>,
        dst: &Arc<Signal>,
    ) -> RelayVerdict {
        match self.pick_relay(sid) {
            RelayPick::None => {
                let _ = src.send(&Frame::new(frame_type::ERROR).with_msg(MSG_ALL_RELAYS_FULL));
                RelayVerdict::Abort
            }
            RelayPick::Remote { addr } => {
                if can_redirect && let Some(secret) = &self.config.relay_secret {
                    let tok =
                        make_relay_ticket(secret, sid, SystemTime::now() + Duration::from_secs(60));
                    let redirect = Frame::new(frame_type::RELAY_TO)
                        .with_addr(addr.clone())
                        .with_tok(tok);
                    let _ = src.send(&redirect);
                    let _ = dst.send(&redirect);
                    self.log(&format!("session {} sent to relay {addr}", short(sid)));
                    return RelayVerdict::Abort;
                }
                // 老客户端跟不了 relay-to：就地中继。
                self.log(&format!(
                    "session {} relayed here (old client cannot use relay {addr})",
                    short(sid)
                ));
                self.acquire_slot(src)
            }
            RelayPick::Here => self.acquire_slot(src),
        }
    }

    fn acquire_slot(&self, src: &Arc<Signal>) -> RelayVerdict {
        match self.config.load.try_acquire() {
            Some(guard) => RelayVerdict::Here(Some(guard)),
            None => {
                let _ = src.send(&Frame::new(frame_type::ERROR).with_msg(MSG_RELAY_FULL));
                RelayVerdict::Abort
            }
        }
    }

    /// 选一个中继落点（对应 Go `Balancer.Pick`，按需探测而非定时轮询）。
    fn pick_relay(&self, _sid: &str) -> RelayPick {
        if self.config.relay_nodes.is_empty() {
            return RelayPick::Here;
        }
        let mut best: Option<(String, f64)> = None;
        for node in &self.config.relay_nodes {
            let Ok((n, max, _ver)) = probe_status(node) else {
                continue;
            };
            if max > 0 && n >= max {
                continue;
            }
            let ratio = if max > 0 {
                f64::from(n) / f64::from(max)
            } else {
                0.0
            };
            if best.as_ref().is_none_or(|(_, known)| ratio < *known) {
                best = Some((node.clone(), ratio));
            }
        }
        match best {
            Some((addr, _)) => RelayPick::Remote { addr },
            None if self.config.relay_here => RelayPick::Here,
            None => RelayPick::None,
        }
    }

    /// 远端中继上的 `join` 配对（对应 Go `serveJoin`）。
    fn serve_join(&self, signal: Arc<Signal>, reader: FrameReader, frame: Frame) {
        let Some(secret) = self.config.relay_secret.clone() else {
            let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_NO_RELAY_SECRET));
            return;
        };
        let side = frame.mode().to_string();
        let sid = match check_relay_ticket(&secret, frame.tok.as_deref().unwrap_or("")) {
            Ok(sid) if side == "v" || side == "h" => sid,
            Ok(_) => {
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(MSG_BAD_SIDE));
                return;
            }
            Err(reason) => {
                let _ = signal.send(&Frame::new(frame_type::ERROR).with_msg(reason));
                return;
            }
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let me = Arc::new(JoinWait {
            side,
            signal,
            reader: Mutex::new(Some(reader)),
            peer: tx,
        });
        {
            let mut state = self.lock_state();
            if let Some(other) = state.joins.get(&sid).cloned() {
                if other.side == me.side {
                    drop(state);
                    let _ = me
                        .signal
                        .send(&Frame::new(frame_type::ERROR).with_msg(MSG_DUPLICATE_JOIN));
                    return;
                }
                state.joins.remove(&sid);
                drop(state);
                // 把「自己」递给正在等待的先到者，由它搭管道。
                if other.peer.send(Arc::clone(&me)).is_err() {
                    let _ = me
                        .signal
                        .send(&Frame::new(frame_type::ERROR).with_msg(MSG_PEER_MISSING));
                }
                return;
            }
            state.joins.insert(sid.clone(), Arc::clone(&me));
        }
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(second) => self.bridge_join(&sid, &me, &second),
            Err(_) => {
                let still_waiting = {
                    let mut state = self.lock_state();
                    if state
                        .joins
                        .get(&sid)
                        .is_some_and(|current| Arc::ptr_eq(current, &me))
                    {
                        state.joins.remove(&sid);
                        true
                    } else {
                        false
                    }
                };
                if still_waiting {
                    let _ = me
                        .signal
                        .send(&Frame::new(frame_type::ERROR).with_msg(MSG_PEER_MISSING));
                }
            }
        }
    }

    /// 后到者到达后搭裸字节管道（对应 `serveJoin` 的后半段）。
    fn bridge_join(&self, sid: &str, first: &Arc<JoinWait>, second: &Arc<JoinWait>) {
        let Some(guard) = self.config.load.try_acquire() else {
            let error = Frame::new(frame_type::ERROR).with_msg(MSG_RELAY_FULL);
            let _ = first.signal.send(&error);
            let _ = second.signal.send(&error);
            return;
        };
        let ack = Frame::new(frame_type::RELAY_ACK);
        if first.signal.send(&ack).is_err() || second.signal.send(&ack).is_err() {
            return;
        }
        let (Some(first_reader), Some(second_reader)) = (first.take_reader(), second.take_reader())
        else {
            return;
        };
        self.log(&format!("relay {} joined", short(sid)));

        let first_signal = Arc::clone(&first.signal);
        let second_signal = Arc::clone(&second.signal);
        let up_src = Arc::clone(&first_signal);
        let up_dst = Arc::clone(&second_signal);
        let down_src = Arc::clone(&second_signal);
        let down_dst = Arc::clone(&first_signal);
        let (mut first_reader, mut second_reader) = (first_reader, second_reader);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut writer = LockedWriter(&up_dst);
                let _ = io::copy(&mut first_reader, &mut writer);
                up_src.shutdown();
                up_dst.shutdown();
            });
            scope.spawn(move || {
                let mut writer = LockedWriter(&down_dst);
                let _ = io::copy(&mut second_reader, &mut writer);
                down_src.shutdown();
                down_dst.shutdown();
            });
        });
        drop(guard);
        self.log(&format!("relay {} closed", short(sid)));
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn check_access(&self, frame: &Frame) -> Result<(), String> {
        let Some(key) = &self.config.access_key else {
            return Ok(());
        };
        let Some(acc) = frame.acc.as_deref().filter(|acc| !acc.is_empty()) else {
            if self.config.allow_no_access_key {
                return Ok(());
            }
            return Err(MSG_NEED_ACCESS_KEY.to_string());
        };
        if access_mac(key, frame) != acc {
            return Err(MSG_BAD_ACCESS_KEY.to_string());
        }
        if (now_seconds() - frame.ts()).unsigned_abs() > SIG_WINDOW.as_secs() {
            return Err(MSG_CLOCK_SKEW.to_string());
        }
        Ok(())
    }
}

/// 一帧的处置结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PumpAction {
    /// 转发给对端。
    Forward,
    /// 不转发，继续读。
    Skip,
    /// 结束本方向的泵。
    Stop,
}

/// 中继落点（对应 Go `Balancer.Pick` 的返回值）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RelayPick {
    /// 本机中继。
    Here,
    /// 交给 `addr`。
    Remote { addr: String },
    /// 没有可用中继。
    None,
}

/// viewer 的 `relay` 请求处理结果。
#[derive(Debug)]
enum RelayVerdict {
    /// 就地中继，附带会话名额守卫（泵结束时归还）。
    Here(Option<RelayGuard>),
    /// 已回错误或 `relay-to`，本方向结束。
    Abort,
}

// ---------------------------------------------------------------------------
// 工单、签名、准入密钥（identity.go / access.go）
// ---------------------------------------------------------------------------

/// 生成中继工单 `sid.exp.mac`（对应 `MakeRelayTicket`）。
pub fn make_relay_ticket(secret: &[u8], sid: &str, exp: SystemTime) -> String {
    let exp = exp
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
        .to_string();
    format!("{sid}.{exp}.{}", ticket_mac(secret, sid, &exp))
}

/// 校验中继工单，返回会话 id（对应 `checkRelayTicket`）。
pub fn check_relay_ticket(secret: &[u8], tok: &str) -> Result<String, String> {
    let parts: Vec<&str> = tok.split('.').collect();
    if parts.len() != 3 || parts[0].is_empty() {
        return Err(MSG_BAD_TICKET.to_string());
    }
    if ticket_mac(secret, parts[0], parts[1]) != parts[2] {
        return Err(MSG_BAD_TICKET_MAC.to_string());
    }
    let exp: i64 = parts[1]
        .parse()
        .map_err(|_| MSG_TICKET_EXPIRED.to_string())?;
    if now_seconds() > exp {
        return Err(MSG_TICKET_EXPIRED.to_string());
    }
    Ok(parts[0].to_string())
}

fn ticket_mac(secret: &[u8], sid: &str, exp: &str) -> String {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret).expect("任何长度的 HMAC key");
    mac.update(b"mxpyrd-relay-v1\0");
    mac.update(sid.as_bytes());
    mac.update(b"\0");
    mac.update(exp.as_bytes());
    hex_encode(&mac.finalize().into_bytes())
}

/// `request-id` 的待签名内容（对应 `idMessage`）。
pub fn id_message(pub_key: &str, want: &str, ts: i64) -> Vec<u8> {
    format!("mxpyrd-id-v1\0{pub_key}\0{want}\0{ts}").into_bytes()
}

/// `register` 的待签名内容（对应 `regMessage`）。
pub fn reg_message(key: &str, room: &str, ts: i64) -> Vec<u8> {
    format!("mxpyrd-reg-v1\0{key}\0{room}\0{ts}").into_bytes()
}

/// 校验设备签名与时间窗（对应 `verifySig`）。
pub fn verify_signature(
    pub_hex: &str,
    message: &[u8],
    sig_hex: Option<&str>,
    ts: i64,
) -> Result<(), String> {
    let public = hex_decode(pub_hex).ok_or_else(|| MSG_BAD_PUB.to_string())?;
    let Ok(public_bytes): Result<[u8; 32], _> = public.try_into() else {
        return Err(MSG_BAD_PUB.to_string());
    };
    let key = VerifyingKey::from_bytes(&public_bytes).map_err(|_| MSG_BAD_PUB.to_string())?;
    let signature = sig_hex
        .and_then(hex_decode)
        .ok_or_else(|| MSG_BAD_SIG.to_string())?;
    let Ok(signature_bytes): Result<[u8; 64], _> = signature.try_into() else {
        return Err(MSG_BAD_SIG.to_string());
    };
    key.verify_strict(message, &Signature::from_bytes(&signature_bytes))
        .map_err(|_| MSG_BAD_SIG.to_string())?;
    if (now_seconds() - ts).unsigned_abs() > SIG_WINDOW.as_secs() {
        return Err(MSG_CLOCK_SKEW.to_string());
    }
    Ok(())
}

/// `access.go` 的待 HMAC 内容。
fn access_message(frame: &Frame) -> Vec<u8> {
    format!(
        "mxpyrd-acc-v1\0{}\0{}\0{}\0{}\0{}",
        frame.t,
        frame.key(),
        frame.room(),
        frame.pub_key.clone().unwrap_or_default(),
        frame.ts()
    )
    .into_bytes()
}

/// `access.go` 的 HMAC（hex）。
pub fn access_mac(key: &[u8], frame: &Frame) -> String {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(key).expect("任何长度的 HMAC key");
    mac.update(&access_message(frame));
    hex_encode(&mac.finalize().into_bytes())
}

// ---------------------------------------------------------------------------
// 客户端（client.go / host.go 的最小可用实现）
// ---------------------------------------------------------------------------

/// 一条帧连接：读半 + 写半（对应 Go 的 `bufConn` / `Conn`）。
#[derive(Debug)]
pub struct FrameIo {
    signal: Arc<Signal>,
    reader: FrameReader,
}

impl FrameIo {
    /// 连到 `addr`。
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self, MxpyrdError> {
        let stream = connect_tcp(addr, timeout)?;
        let write_half = stream.try_clone()?;
        Ok(Self {
            signal: Arc::new(Signal::new(Box::new(write_half))),
            reader: BufReader::with_capacity(32 << 10, Box::new(stream) as BoxStream),
        })
    }

    /// 写一帧。
    pub fn send(&self, frame: &Frame) -> Result<(), MxpyrdError> {
        self.signal.send(frame)?;
        Ok(())
    }

    /// 读一帧。
    pub fn recv(&mut self) -> Result<Frame, MxpyrdError> {
        Ok(protocol::read_frame(&mut self.reader)?)
    }

    /// 设置读超时。
    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        self.signal.set_read_timeout(timeout);
    }

    /// 关闭连接。
    pub fn shutdown(&self) {
        self.signal.shutdown();
    }

    /// 切成裸字节管道（`relay` / `relay-ack` 之后）。
    pub fn into_pipe(self) -> Pipe {
        Pipe {
            signal: self.signal,
            reader: self.reader,
        }
    }
}

/// 切中继之后的裸字节管道：读走 [`Read`]，写走 [`Write`]。
#[derive(Debug)]
pub struct Pipe {
    signal: Arc<Signal>,
    reader: FrameReader,
}

impl Pipe {
    /// 关掉连接。
    pub fn shutdown(&self) {
        self.signal.shutdown();
    }
}

impl Pipe {
    /// 取一个只用于写的句柄：与读半共享同一 socket（写操作仍与帧写共用一把锁）。
    ///
    /// 中继切管道后可把读、写拆到两个线程：读线程阻塞读，写线程阻塞等指令，
    /// 不再依赖「短读超时轮询」。
    pub fn writer(&self) -> PipeWriter {
        PipeWriter {
            signal: Arc::clone(&self.signal),
        }
    }
}

/// [`Pipe`] 的写半：可以跨线程持有。
#[derive(Debug, Clone)]
pub struct PipeWriter {
    signal: Arc<Signal>,
}

impl PipeWriter {
    /// 关掉整条连接（两个方向），把阻塞在读/写里的线程放出来。
    pub fn shutdown(&self) {
        self.signal.shutdown();
    }
}

impl Write for PipeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.signal.write_raw(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Pipe {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.reader.read(bytes)
    }
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.signal.write_raw(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 客户端：申请/确认设备 ID（对应 `RequestID`）。
pub fn request_id(
    addr: &str,
    want: &str,
    device_key: Option<&ed25519_dalek::SigningKey>,
    access_key: Option<&str>,
) -> Result<String, MxpyrdError> {
    use ed25519_dalek::Signer;
    let mut io = FrameIo::connect(addr, Duration::from_secs(15))?;
    let ts = now_seconds();
    let mut frame = Frame::new(frame_type::REQUEST_ID)
        .with_room(want.trim())
        .with_ver(protocol::PROTO_VERSION);
    frame.ts = Some(ts);
    if let Some(key) = device_key {
        let public = hex_encode(key.verifying_key().as_bytes());
        frame.pub_key = Some(public.clone());
        let message = id_message(&public, want.trim(), ts);
        frame.sig = Some(hex_encode(&key.sign(&message).to_bytes()));
    }
    with_access(&mut frame, access_key);
    io.send(&frame)?;
    match io.recv()? {
        frame if frame.t == frame_type::ASSIGNED && !frame.room().is_empty() => {
            Ok(frame.room().to_string())
        }
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(unexpected(&frame, "服务器")),
    }
}

/// 客户端：被控端注册（对应 `Listener.register`），返回已就绪的控制连接。
pub fn register_host(
    addr: &str,
    key: &str,
    instance: &str,
    access_key: Option<&str>,
) -> Result<FrameIo, MxpyrdError> {
    let mut io = FrameIo::connect(addr, Duration::from_secs(15))?;
    let mut frame = Frame::new(frame_type::REGISTER)
        .with_key(key)
        .with_ver(protocol::PROTO_VERSION);
    frame.id = Some(instance.to_string());
    with_access(&mut frame, access_key);
    io.send(&frame)?;
    match io.recv()? {
        frame if frame.t == frame_type::REGISTERED => Ok(io),
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(unexpected(&frame, "服务器")),
    }
}

/// 客户端：viewer 发起连接（对应 `Dial` 的开头），返回已 `paired` 的连接。
pub fn connect_viewer(
    addr: &str,
    key: &str,
    mode: &str,
    access_key: Option<&str>,
) -> Result<FrameIo, MxpyrdError> {
    let mut io = FrameIo::connect(addr, Duration::from_secs(30))?;
    let mut frame = Frame::new(frame_type::CONNECT)
        .with_key(key)
        .with_mode(mode)
        .with_ver(protocol::PROTO_VERSION);
    with_access(&mut frame, access_key);
    io.send(&frame)?;
    match io.recv()? {
        frame if frame.t == frame_type::PAIRED => {
            io.set_read_timeout(None);
            Ok(io)
        }
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(unexpected(&frame, "服务器")),
    }
}

/// 客户端：被控端接单（对应 `handleIncoming` 的开头），返回已 `paired` 的连接。
pub fn accept_session(addr: &str, key: &str, sid: &str) -> Result<FrameIo, MxpyrdError> {
    let mut io = FrameIo::connect(addr, Duration::from_secs(15))?;
    let frame = Frame::new(frame_type::ACCEPT)
        .with_key(key)
        .with_sid(sid)
        .with_ver(protocol::PROTO_VERSION);
    io.send(&frame)?;
    match io.recv()? {
        frame if frame.t == frame_type::PAIRED => {
            io.set_read_timeout(None);
            Ok(io)
        }
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(unexpected(&frame, "服务器")),
    }
}

/// 客户端：带工单连到远端中继（对应 `joinRelay`），返回 `relay-ack` 之后的管道。
pub fn join_relay(addr: &str, tok: &str, side: &str) -> Result<Pipe, MxpyrdError> {
    let mut io = FrameIo::connect(addr, Duration::from_secs(25))?;
    let frame = Frame::new(frame_type::JOIN)
        .with_tok(tok)
        .with_mode(side)
        .with_ver(protocol::PROTO_VERSION);
    io.send(&frame)?;
    match io.recv()? {
        frame if frame.t == frame_type::RELAY_ACK => {
            io.set_read_timeout(None);
            Ok(io.into_pipe())
        }
        frame if frame.t == frame_type::ERROR => Err(MxpyrdError::Server(frame.msg().to_string())),
        frame => Err(unexpected(&frame, "中继")),
    }
}

/// 客户端：探测中继负载 `(n, max, ver)`（对应 `ProbeRelay`）。
pub fn probe_status(addr: &str) -> Result<(i32, i32, i32), MxpyrdError> {
    let mut io = FrameIo::connect(addr, Duration::from_secs(5))?;
    io.send(&Frame::new(frame_type::STATUS).with_ver(protocol::PROTO_VERSION))?;
    match io.recv()? {
        frame if frame.t == frame_type::STATUS => Ok((frame.n(), frame.max(), frame.ver())),
        frame => Err(MxpyrdError::Session(format!(
            "不是 mxpyrd 中继: {} {}",
            frame.t,
            frame.msg()
        ))),
    }
}

/// 按需给请求帧加上准入密钥证明（对应 `Config.withAccess`）。
pub fn with_access(frame: &mut Frame, access_key: Option<&str>) {
    let Some(key) = access_key.filter(|key| !key.is_empty()) else {
        return;
    };
    if frame.ts() == 0 {
        frame.ts = Some(now_seconds());
    }
    frame.acc = Some(access_mac(key.as_bytes(), frame));
}

fn unexpected(frame: &Frame, peer: &str) -> MxpyrdError {
    MxpyrdError::Session(format!("{peer}返回了意外消息 {:?}", frame.t))
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

fn connect_tcp(addr: &str, timeout: Duration) -> Result<TcpStream, MxpyrdError> {
    let mut last = None;
    for target in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&target, timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => last = Some(error),
        }
    }
    Err(MxpyrdError::Io(last.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "没有可用地址")
    })))
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos() as i64)
        .unwrap_or(0)
}

fn valid_id(id: &str) -> bool {
    id.len() == 9 && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn random_id() -> String {
    (100_000_000 + random_u64() % 900_000_000).to_string()
}

fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    fill_random(&mut bytes);
    u64::from_be_bytes(bytes)
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    fill_random(&mut buffer);
    hex_encode(&buffer)
}

fn fill_random(buffer: &mut [u8]) {
    use rand::RngCore;
    rand::rng().fill_bytes(buffer);
}

/// 十六进制编码（小写，与 Go `hex.EncodeToString` 一致）。
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out.push((high << 4) | low);
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn short(text: &str) -> String {
    text.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_round_trip_and_expire() {
        let secret = b"relay-secret";
        let ticket =
            make_relay_ticket(secret, "sid-1", SystemTime::now() + Duration::from_secs(60));
        assert_eq!(check_relay_ticket(secret, &ticket).expect("valid"), "sid-1");

        assert_eq!(
            check_relay_ticket(b"other", &ticket).unwrap_err(),
            MSG_BAD_TICKET_MAC
        );
        assert_eq!(
            check_relay_ticket(secret, "nope").unwrap_err(),
            MSG_BAD_TICKET
        );
        let expired =
            make_relay_ticket(secret, "sid-2", SystemTime::now() - Duration::from_secs(1));
        assert_eq!(
            check_relay_ticket(secret, &expired).unwrap_err(),
            MSG_TICKET_EXPIRED
        );
    }

    #[test]
    fn registry_binds_ids_to_device_keys() {
        let registry = IdRegistry::new();
        let first = registry.request_id("aa", "621359144").expect("id");
        assert_eq!(first, "621359144");
        assert_eq!(registry.request_id("aa", "").expect("id"), first);
        let other = registry.request_id("bb", "621359144").expect("id");
        assert_ne!(other, "621359144");
        assert_eq!(other.len(), 9);

        assert!(registry.claim_key("k1", &first, "aa").is_ok());
        assert!(registry.claim_key("k2", &first, "bb").is_err());
        assert!(registry.claim_key("k1", &first, "bb").is_err());
        assert!(registry.claim_key("k3", &first, "").is_err());
    }

    #[test]
    fn access_message_matches_the_go_spelling() {
        let frame = Frame {
            t: frame_type::REGISTER.to_string(),
            key: Some("k".repeat(64)),
            ts: Some(1_700_000_000),
            ..Frame::default()
        };
        let text = String::from_utf8(access_message(&frame)).expect("utf8");
        assert!(text.starts_with("mxpyrd-acc-v1\0register\0"));
        assert!(text.ends_with("\u{0}\u{0}\u{0}1700000000"));
        let mac = access_mac(b"secret", &frame);
        assert_eq!(mac.len(), 64);
        assert_eq!(mac, access_mac(b"secret", &frame));
        assert_ne!(mac, access_mac(b"other", &frame));
    }

    #[test]
    fn relay_load_caps_and_releases() {
        let load = Arc::new(RelayLoad::new(2));
        let first = load.try_acquire().expect("first");
        let second = load.try_acquire().expect("second");
        assert!(load.try_acquire().is_none(), "max=2 must cap");
        assert_eq!(load.current(), 2);
        drop(first);
        assert_eq!(load.current(), 1);
        drop(second);
        assert_eq!(load.current(), 0);
        assert!(load.try_acquire().is_some());
    }

    #[test]
    fn ids_and_hex_helpers_match_go() {
        assert!(valid_id("621359144"));
        assert!(!valid_id("021359144"));
        assert!(!valid_id("62135914"));
        assert!(!valid_id("62135914x"));
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xff]), "000fff");
        assert_eq!(hex_decode("000fff"), Some(vec![0x00, 0x0f, 0xff]));
        assert_eq!(hex_decode("odd"), None);
    }

    #[test]
    fn signatures_are_verified_like_go() {
        use ed25519_dalek::Signer;
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let public = hex_encode(key.verifying_key().as_bytes());
        let ts = now_seconds();
        let message = id_message(&public, "621359144", ts);
        let signature = hex_encode(&key.sign(&message).to_bytes());
        assert!(verify_signature(&public, &message, Some(&signature), ts).is_ok());
        // 改一个字节就不认。
        let tampered = id_message(&public, "621359145", ts);
        assert_eq!(
            verify_signature(&public, &tampered, Some(&signature), ts).unwrap_err(),
            MSG_BAD_SIG
        );
        // 时间偏差过大。
        assert_eq!(
            verify_signature(&public, &message, Some(&signature), ts - 3600).unwrap_err(),
            MSG_CLOCK_SKEW
        );
        // 公钥格式错误。
        assert_eq!(
            verify_signature("zz", &message, Some(&signature), ts).unwrap_err(),
            MSG_BAD_PUB
        );
    }
}
