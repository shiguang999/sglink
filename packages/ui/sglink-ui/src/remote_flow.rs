// SPDX-License-Identifier: AGPL-3.0-or-later
//! 「远程连接」ID 模式到 [`sglink_flow`] 的接线。
//!
//! 本模块放可单测的纯逻辑与后台任务：
//! - 设备 ID 规范化：去空白/连字符、转大写，必须是 9 位 `[A-Z0-9]`；
//!   显示仍用 `BD9 360 3B6` 的三段格式。
//! - 连接结果文案：成功显示最终层级 + 尝试次数；失败展开 `ConnectFailed` 报告。
//! - [`connect_flow`]：`Endpoint::new(server, local_id).connect()` →
//!   `connect_peer_as_offerer(remote_id)`（新 `/ws` 信令 + 四级回落；控制端主动
//!   作为 offerer，与被控端 `accept_incoming` 配对，与两端设备 ID 大小无关）。
//! - [`RemoteFlowState`]：ID 连接会话状态（连接中 / 已连接 / 断开 / 取消），供 UI
//!   定时刷新读取（避免旧 `LinkService` 快照把 flow 连接状态覆盖回「未连接」）；
//!   同时记录被控端入站会话（`host_peer`），与本地发起的连接状态互相独立。
//! - [`spawn_presence`]：启动时用 `/ws` 信令 `register(device_id)` 保持在线，断线重试；
//!   并循环 `accept_incoming` 接受入站连接 → `remote_session::run_host_session`
//!   （`XcapFrameSource` + `HostSession`）；取代旧的 HTTP 目录注册
//!   （`sglink-relay`，与新 Rust 服务器不兼容）。
//! - [`spawn_lan_listener`]：被控端 L1 局域网直连监听（`LanListener::bind("0.0.0.0:9587",
//!   本机连接码, ...)`）→ `accept()` → `remote_session::run_host_session`；与信令
//!   `accept_incoming` 是两个独立循环/线程，可并存。连接码重新生成后通过
//!   [`LanListenerHandle::update_code`] 重新绑定监听。
//!
//! UI 属性（Slint）只能在 UI 线程写，所以本模块不依赖 Slint；`main.rs` 通过
//! `slint::invoke_from_event_loop` 把状态写回界面。
//!
//! 说明：本模块负责 ID 模式的建连/在线/被控接入；控制端收帧渲染与输入发送在
//! `main.rs::spawn_flow_connect`（`ControllerSession`），被控端会话循环在
//! `remote_session.rs`。数据面走 `sglink-stream`（H.264 媒体 + `InputEvent`）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowClient, FlowError, LanAccept, LanListener};

use crate::remote_session;
use crate::settings::{ConnectMode, NetworkSettings};

/// 设备 ID 长度（9 位大写字母或数字）。
pub const DEVICE_ID_LEN: usize = 9;
/// 保活连接断线后的重试间隔。
pub const PRESENCE_RETRY: Duration = Duration::from_secs(5);
/// 空闲时发送 ping 的间隔（保持 NAT/代理映射；被控端 `accept_incoming` 按
/// [`INCOMING_POLL`] 轮询，空闲累计到该间隔才 ping 一次）。
pub const PRESENCE_POLL: Duration = Duration::from_secs(15);
/// 被控端 `accept_incoming` 的轮询间隔（超时返回 `Ok(None)` 后继续等待）。
pub const INCOMING_POLL: Duration = Duration::from_millis(500);
/// 被控端 L1 局域网直连监听端口（固定 9587，与 `sglink-flow` / `sglink-connect` 一致）。
pub const LAN_PORT: u16 = 9587;
/// 被控端 L1 局域网监听地址（监听所有网卡；UI 需手输 `本机IP:9587`）。
pub const LAN_LISTEN_ADDR: &str = "0.0.0.0:9587";
/// 被控端 L1 监听失败（端口占用 / 权限不足）后的重试间隔。
pub const LAN_LISTEN_RETRY: Duration = Duration::from_secs(5);
/// 握手 `Hello` 里声明的设备名（LAN 两端都用同一文案）。
pub const LAN_DEVICE_NAME: &str = "SgLink 电脑";

/// 设置 → 网络 的「连接参数」：控制端 ID 连接用的连接方式 + L2 P2P 超时。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowPrefs {
    /// 连接方式（设置 → 网络 下拉 4 档）。
    pub connect_mode: ConnectMode,
    /// L2 P2P 穿透最多等待秒数。
    pub p2p_timeout_secs: u32,
}

impl Default for FlowPrefs {
    fn default() -> Self {
        Self {
            connect_mode: ConnectMode::Auto,
            p2p_timeout_secs: crate::settings::DEFAULT_P2P_TIMEOUT_SECS,
        }
    }
}

impl From<&NetworkSettings> for FlowPrefs {
    fn from(settings: &NetworkSettings) -> Self {
        Self {
            connect_mode: settings.connect_mode,
            p2p_timeout_secs: settings.p2p_timeout_secs,
        }
    }
}

impl FlowPrefs {
    /// 连接方式 + P2P 超时 → `sglink_connect::ConnectConfig`（纯函数，可单测）。
    ///
    /// - `Auto`：默认 L1 → L4 全层级（L1 只在 `FlowConfig::lan_target` 已配置时真实尝试）；
    /// - `LanOnly`：只允许 L1（禁用 L2/L3/L4，不连服务器）；
    /// - `P2pOnly`：允许 L1 + L2（禁用 L3/L4，不回落服务器中转）；
    /// - `RelayOnly`：只允许 L3 + L4（禁用 L1/L2，不做直连/P2P）。
    ///
    /// 所有模式都把 L2 超时设为 `p2p_timeout_secs`（下限 1 秒，防御绕过校验的非法值）。
    pub fn connect_config(&self) -> ConnectConfig {
        let base = ConnectConfig::new().with_timeout(
            Level::P2p,
            Duration::from_secs(u64::from(self.p2p_timeout_secs.max(1))),
        );
        match self.connect_mode {
            ConnectMode::Auto => base,
            ConnectMode::LanOnly => base
                .disable(Level::P2p)
                .disable(Level::TcpRelay)
                .disable(Level::Turn),
            ConnectMode::P2pOnly => base.disable(Level::TcpRelay).disable(Level::Turn),
            ConnectMode::RelayOnly => base.disable(Level::LanDirect).disable(Level::P2p),
        }
    }

    /// 实际会尝试的层级顺序。
    pub fn plan(&self) -> Vec<Level> {
        self.connect_config().plan()
    }

    /// `L1 局域网直连 → L2 P2P 直连 → …` 形式的计划文案（日志用）。
    pub fn plan_label(&self) -> String {
        self.plan()
            .iter()
            .map(|level| format!("L{} {}", level.index() + 1, level.label()))
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

/// 把用户输入/显示用的设备 ID 规范化为 canonical device ID。
///
/// 去掉空白与连字符、ASCII 字母转大写；结果必须恰好是 9 位 `[A-Z0-9]`。
/// 例如 `"bd9 360-3b6"` → `Some("BD93603B6")`；长度不对或含其它字符 → `None`。
pub fn canonical_device_id(input: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(input.len());
    for character in input.chars() {
        if character.is_whitespace() || character == '-' {
            continue;
        }
        if !character.is_ascii() {
            return None;
        }
        cleaned.push(character.to_ascii_uppercase());
    }
    if cleaned.len() == DEVICE_ID_LEN
        && cleaned
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        Some(cleaned)
    } else {
        None
    }
}

/// 把 canonical device ID 格式化为显示用的三段（`BD93603B6` → `BD9 360 3B6`）。
///
/// 非 9 位 ASCII 的输入原样返回。
pub fn display_device_id(canonical: &str) -> String {
    if canonical.len() == DEVICE_ID_LEN && canonical.is_ascii() {
        format!(
            "{} {} {}",
            &canonical[0..3],
            &canonical[3..6],
            &canonical[6..9]
        )
    } else {
        canonical.to_string()
    }
}

/// 成功文案：`已连接：P2P 直连（尝试 2 级）`。
pub fn format_connect_success(transport_label: &str, attempts: usize) -> String {
    format!("已连接：{transport_label}（尝试 {attempts} 级）")
}

/// 失败文案：`ConnectFailed` 展开每级结果与失败原因；其它错误用 `Display`。
pub fn format_connect_failure(error: &FlowError) -> String {
    let Some(report) = error.connect_report() else {
        return format!("连接失败：{error}");
    };
    if report.attempts.is_empty() {
        return "连接失败：没有可尝试的层级".to_string();
    }
    let attempts = format_report_attempts(report);
    format!(
        "连接失败（已尝试 {} 级）：{attempts}",
        report.attempts.len()
    )
}

/// IP 页「本机地址」显示：`本机局域网 IP:9587`。
pub fn lan_local_address(ip: &str) -> String {
    format!("{ip}:{LAN_PORT}")
}

/// L1 局域网监听绑定地址：空 / `0.0.0.0` = 所有网卡，否则绑定到指定本机 IPv4。
pub fn lan_listen_addr(ip: &str, port: u16) -> String {
    let ip = ip.trim();
    let ip = if ip.is_empty() { "0.0.0.0" } else { ip };
    format!("{ip}:{port}")
}

/// L1 局域网直连成功文案：`已连接：局域网直连（192.168.1.20:9587）`。
pub fn format_lan_success(transport_label: &str, target: &str) -> String {
    format!("已连接：{transport_label}（{target}）")
}

/// L1 局域网直连失败文案：连接码错 / 超时 / 连不上分别给出可操作提示。
pub fn format_lan_failure(error: &FlowError) -> String {
    match error {
        FlowError::LanHandshake(_) => "局域网连接失败：连接码不对或对端未开启".to_string(),
        FlowError::Timeout { .. } => {
            "局域网连接失败：连接超时（请检查 IP/端口与防火墙）".to_string()
        }
        FlowError::Io(_) => "局域网连接失败：无法连接（请检查 IP/端口与对端是否开启）".to_string(),
        other => format!("局域网连接失败：{other}"),
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

/// 被控端 L1 局域网监听配置（连接码 + 绑定地址）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanListenConfig {
    /// 握手用的 6 位连接码（固定密码）。
    pub code: String,
    /// 绑定地址（`0.0.0.0:9587` / `192.168.1.20:9600`）。
    pub addr: String,
}

/// 被控端 L1 局域网监听句柄：UI 改固定密码 / 监听 IP / 端口后用它更新并重绑监听。
#[derive(Debug, Clone)]
pub struct LanListenerHandle {
    config_tx: tokio::sync::watch::Sender<LanListenConfig>,
}

impl LanListenerHandle {
    /// 更新连接码：监听循环会放弃旧连接码，用新连接码重新绑定同一地址。
    pub fn update_code(&self, code: &str) {
        self.config_tx.send_modify(|config| {
            config.code = code.to_string();
        });
    }

    /// 更新监听地址（切换 IP / 修改端口）：监听循环用新地址重新绑定。
    pub fn update_listen(&self, addr: &str) {
        self.config_tx.send_modify(|config| {
            config.addr = addr.to_string();
        });
    }
}

/// 启动被控端 L1 局域网监听线程（默认 `0.0.0.0:9587`，用本机连接码做握手）。
///
/// - 绑定失败（端口占用 / 权限不足）只记日志，[`LAN_LISTEN_RETRY`] 后重试，不致命；
/// - `accept()` 返回 `LanAccept { peer_id, connection }` → 记录 `host_peer` →
///   `remote_session::run_host_session`（`HostSession` 720p30 推流 + 注入输入）；
/// - 与 `spawn_presence` 的 `/ws` 信令 `accept_incoming` 是两个独立线程/循环，可并存；
/// - 连接码 / 地址更新（[`LanListenerHandle::update_code`] /
///   [`LanListenerHandle::update_listen`]）后重新绑定监听。
pub fn spawn_lan_listener(
    code: String,
    listen_addr: String,
    device_id: String,
    state: RemoteFlowState,
    log: impl Fn(String) + Send + 'static,
) -> LanListenerHandle {
    let (config_tx, config_rx) = tokio::sync::watch::channel(LanListenConfig {
        code,
        addr: listen_addr,
    });
    let handle = LanListenerHandle { config_tx };
    let spawned = std::thread::Builder::new()
        .name("sglink-lan-listener".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    log(format!("[LAN] 创建 tokio 运行时失败：{error}"));
                    return;
                }
            };
            runtime.block_on(run_lan_listener(config_rx, &device_id, &state, &log));
        });
    if let Err(error) = spawned {
        crate::log_warn!("[LAN] 启动局域网监听线程失败：{error}");
    }
    handle
}

async fn run_lan_listener<F: Fn(String)>(
    mut config_rx: tokio::sync::watch::Receiver<LanListenConfig>,
    device_id: &str,
    state: &RemoteFlowState,
    log: &F,
) {
    loop {
        let config = config_rx.borrow_and_update().clone();
        let listener = match LanListener::bind(
            &config.addr,
            config.code.clone(),
            device_id,
            LAN_DEVICE_NAME,
        )
        .await
        {
            Ok(listener) => listener,
            Err(error) => {
                log(format!(
                    "[LAN] 监听 {} 失败：{error}；{} 秒后重试（不影响 ID 信令）",
                    config.addr,
                    LAN_LISTEN_RETRY.as_secs()
                ));
                tokio::select! {
                    _ = tokio::time::sleep(LAN_LISTEN_RETRY) => {}
                    changed = config_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                continue;
            }
        };
        log(format!("[LAN] 正在监听 {}（6 位连接码握手）", config.addr));
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(LanAccept { peer_id, connection, .. }) => {
                        let transport = connection.transport_label();
                        log(format!(
                            "[LAN] 接受来自 {peer_id} 的局域网连接（{transport}）"
                        ));
                        state.mark_host_connected(&peer_id);
                        remote_session::run_host_session(connection, &peer_id, log).await;
                        state.mark_host_disconnected();
                        log(format!(
                            "[LAN] 与 {peer_id} 的局域网会话结束，继续监听 {}",
                            config.addr
                        ));
                    }
                    Err(error) => {
                        log(format!(
                            "[LAN] 接受局域网连接失败：{error}；{} 秒后重新绑定监听",
                            LAN_LISTEN_RETRY.as_secs()
                        ));
                        tokio::time::sleep(LAN_LISTEN_RETRY).await;
                        break;
                    }
                },
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    log("[LAN] 监听配置已更新，重新绑定监听".to_string());
                    break;
                }
            }
        }
    }
}

/// 一次成功的 ID 模式连接：保活所需的一切。
pub struct FlowConnection {
    /// 已注册的 `FlowClient`（保持 `/ws` 信令连接在线）。
    pub client: FlowClient,
    /// 已建立的数据连接（最终层级见 `Connection::level`）。
    pub connection: Connection,
    /// 成功文案（含最终层级与尝试次数）。
    pub message: String,
    /// 最近一次连接报告逐级展开（`L1 局域网直连=失败（…）；L2 …=成功`），写日志用。
    pub report_detail: String,
}

/// 建一次 ID 模式连接：`Endpoint::new(server, local_id).connect()` →
/// `FlowClient::connect_peer_as_offerer(remote_id)`（新信令 + 四级回落）。
///
/// 控制端主动作为 **offerer**：与被控端的 `FlowClient::accept_incoming` 配对，
/// 与两端 `device_id` 字典序无关（`connect_peer` 的自动选举只适合对等双端）。
/// 调用方必须保证两个 ID 已是 [`canonical_device_id`] 的结果。
///
/// 使用默认连接参数（[`FlowPrefs::default`]：自动 / 12 秒 P2P 超时）；UI 的
/// 「设置 → 网络」走 [`connect_flow_with`] 传入已保存的参数。
pub async fn connect_flow(
    server: &str,
    local_device_id: &str,
    remote_device_id: &str,
    connection_code: &str,
) -> Result<FlowConnection, FlowError> {
    connect_flow_with(
        server,
        local_device_id,
        remote_device_id,
        connection_code,
        &FlowPrefs::default(),
    )
    .await
}

/// 建一次 ID 模式连接，回落计划 / L2 超时来自「设置 → 网络」的 [`FlowPrefs`]。
///
/// `prefs.connect_config()` 作为 `FlowConfig::connect`：`LanOnly` 只尝试 L1，
/// `P2pOnly` 尝试 L1+L2，`RelayOnly` 只尝试 L3+L4，`Auto` 保持 L1→L4 全层级。
/// 被控端（`accept_incoming` / LAN 监听）不使用这里的计划，仍接受所有层级。
pub async fn connect_flow_with(
    server: &str,
    local_device_id: &str,
    remote_device_id: &str,
    connection_code: &str,
    prefs: &FlowPrefs,
) -> Result<FlowConnection, FlowError> {
    let config = sglink_flow::FlowConfig::default()
        .with_connection_code(connection_code)
        .with_connect_config(prefs.connect_config());
    let mut client = Endpoint::new(server, local_device_id)
        .with_config(config)
        .connect()
        .await?;
    let connection = client.connect_peer_as_offerer(remote_device_id).await?;
    let report = client.last_report();
    let attempts = report.map_or(0, |report| report.attempts.len());
    let message = format_connect_success(connection.transport_label(), attempts);
    let report_detail = report.map(format_report_attempts).unwrap_or_default();
    Ok(FlowConnection {
        client,
        connection,
        message,
        report_detail,
    })
}

/// 把连接报告展开成一行：`L1 局域网直连=失败（detail）；L2 P2P 直连=超时；L3 TCP 中继=成功`。
pub fn format_report_attempts(report: &sglink_connect::ConnectReport) -> String {
    report
        .attempts
        .iter()
        .map(|attempt| {
            let head = format!(
                "L{} {}={}",
                attempt.level.index() + 1,
                attempt.level.label(),
                attempt.outcome.label()
            );
            match attempt.detail.as_deref().map(str::trim) {
                Some(detail) if !detail.is_empty() => {
                    format!("{head}（{}）", truncate_chars(detail, 120))
                }
                _ => head,
            }
        })
        .collect::<Vec<_>>()
        .join("；")
}

/// 一次 ID 模式连接会话的取消令牌；新会话会让旧令牌失效。
#[derive(Debug, Clone)]
pub struct FlowSessionToken {
    generation: u64,
    cancel: Arc<AtomicBool>,
}

impl FlowSessionToken {
    /// 会话代号（递增）。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 是否已被取消（新的连接请求 / 旧中继 / 显式取消）。
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// 取消本次会话。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 取消标志（供 [`wait_cancelled`] 在 `tokio::select!` 中等待）。
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }
}

/// 等待取消令牌被置位（每 100 ms 检查一次）；用于 `tokio::select!` 中断
/// 正在进行的 `connect_peer`。
pub async fn wait_cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// UI 可见的远程 flow 连接快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFlowSnapshot {
    /// 是否有 flow 会话在连接中/已连接（为 true 时覆盖 `LinkService` 的
    /// `connected` / `transport`）。
    pub active: bool,
    pub connected: bool,
    pub transport: String,
    /// 被控端：当前入站会话的发起方设备 ID（`None` = 当前没有被控会话）。
    /// 与 `active` / `connected`（本地发起的连接）互相独立。
    pub host_peer: Option<String>,
    /// 公网连接（ID 连接的信令注册）是否已启动（用户可「启动/停止」）。
    pub presence_enabled: bool,
    /// 公网连接是否已注册在线（能接受 ID 连接）。
    pub presence_online: bool,
}

#[derive(Debug)]
struct RemoteFlowInner {
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    active: bool,
    connected: bool,
    transport: String,
    host_peer: Option<String>,
    /// 当前被控会话的「停止」标志（UI 点「断开被控」时置位，run_presence 里 select 出）。
    host_stop: Option<Arc<AtomicBool>>,
    /// 公网连接（ID 连接信令注册）是否已启动。
    presence_enabled: bool,
    /// 公网连接是否已注册在线。
    presence_online: bool,
}

impl Default for RemoteFlowInner {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel: None,
            active: false,
            connected: false,
            transport: String::new(),
            host_peer: None,
            host_stop: None,
            // 公网连接默认启动（与旧行为一致：启动即注册信令）。
            presence_enabled: true,
            presence_online: false,
        }
    }
}

/// 远程 flow 连接状态（线程安全；`main.rs` 的连接线程写、UI 定时刷新读）。
#[derive(Debug, Clone, Default)]
pub struct RemoteFlowState {
    inner: Arc<Mutex<RemoteFlowInner>>,
}

impl RemoteFlowState {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RemoteFlowInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 开始一次新的 ID 连接：取消旧会话、递增代号，状态设为「正在连接…」。
    pub fn begin(&self) -> FlowSessionToken {
        let mut inner = self.lock();
        if let Some(previous) = inner.cancel.take() {
            previous.store(true, Ordering::SeqCst);
        }
        inner.generation = inner.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        inner.cancel = Some(Arc::clone(&cancel));
        inner.active = true;
        inner.connected = false;
        inner.transport = "正在连接…".to_string();
        FlowSessionToken {
            generation: inner.generation,
            cancel,
        }
    }

    /// 取消当前 flow 会话（例如开始旧中继前），并回到「未连接」。
    pub fn cancel(&self) {
        let mut inner = self.lock();
        if let Some(previous) = inner.cancel.take() {
            previous.store(true, Ordering::SeqCst);
        }
        inner.generation = inner.generation.wrapping_add(1);
        inner.active = false;
        inner.connected = false;
        inner.transport = "未连接".to_string();
    }

    fn token_is_current(inner: &RemoteFlowInner, token: &FlowSessionToken) -> bool {
        inner.generation == token.generation && !token.is_cancelled()
    }

    /// 该会话令牌是否仍是当前会话（未被新连接 / IP 模式 / 取消作废）。
    pub fn is_current(&self, token: &FlowSessionToken) -> bool {
        Self::token_is_current(&self.lock(), token)
    }

    /// 会话成功建立：记录最终层级并返回 `true`（仅当前会话生效）。
    pub fn mark_connected(&self, token: &FlowSessionToken, transport: &str) -> bool {
        let mut inner = self.lock();
        if !Self::token_is_current(&inner, token) {
            return false;
        }
        inner.active = true;
        inner.connected = true;
        inner.transport = transport.to_string();
        true
    }

    /// 会话结束（对端关闭 / 出错 / 断开）：回到「未连接」；仅当前会话生效。
    pub fn mark_disconnected(&self, token: &FlowSessionToken) -> bool {
        let mut inner = self.lock();
        if !Self::token_is_current(&inner, token) {
            return false;
        }
        inner.cancel = None;
        inner.active = false;
        inner.connected = false;
        inner.transport = "未连接".to_string();
        true
    }

    /// 当前 UI 快照。
    pub fn snapshot(&self) -> RemoteFlowSnapshot {
        let inner = self.lock();
        RemoteFlowSnapshot {
            active: inner.active,
            connected: inner.connected,
            transport: inner.transport.clone(),
            host_peer: inner.host_peer.clone(),
            presence_enabled: inner.presence_enabled,
            presence_online: inner.presence_online,
        }
    }

    /// 公网连接（ID 连接信令注册）启动/停止状态（UI 读）。
    pub fn presence_enabled(&self) -> bool {
        self.lock().presence_enabled
    }

    /// 设置公网连接是否启动（UI 点「启动/停止」时调用）。
    pub fn set_presence_enabled(&self, enabled: bool) {
        self.lock().presence_enabled = enabled;
    }

    /// 公网连接是否已注册在线（presence 线程连上/断开时调用）。
    pub fn mark_presence_online(&self, online: bool) {
        self.lock().presence_online = online;
    }

    /// 被控端开始服务一条入站会话（记录发起方 `peer`；不影响本地连接的
    /// `active` / `connected` / `transport`）。
    pub fn mark_host_connected(&self, peer: &str) {
        self.lock().host_peer = Some(peer.to_string());
    }

    /// 开始一条被控会话：记录发起方并返回本会话的「停止」标志。
    /// UI 调用 [`Self::request_host_disconnect`] 置位后，`run_presence` 结束本会话。
    pub fn begin_host_session(&self, peer: &str) -> Arc<AtomicBool> {
        let mut inner = self.lock();
        let stop = Arc::new(AtomicBool::new(false));
        inner.host_stop = Some(Arc::clone(&stop));
        inner.host_peer = Some(peer.to_string());
        stop
    }

    /// UI「断开被控」：置位当前被控会话的停止标志；没有在进行的被控会话时返回 `false`。
    pub fn request_host_disconnect(&self) -> bool {
        let inner = self.lock();
        match inner.host_stop.as_ref() {
            Some(stop) => {
                stop.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// 被控端入站会话结束。
    pub fn mark_host_disconnected(&self) {
        let mut inner = self.lock();
        inner.host_peer = None;
        inner.host_stop = None;
    }
}

/// 启动后台「设备在线」保活 + 被控接入：用 `/ws` 信令 `register(device_id)` 注册，
/// 循环 `accept_incoming` 等待入站连接；收到后顺序跑一次 `HostSession`
/// （见 `remote_session::run_host_session`），结束后继续等待。连接断开后按
/// [`PRESENCE_RETRY`] 重试。
///
/// 这是旧 `LinkService::register_to_server` / `spawn_registration_keepalive` 的替代：
/// 旧实现走 `sglink-relay` 的 HTTP 目录，与新 Rust 服务器不兼容。
/// 被控端在线保活句柄：改固定密码 / 临时密码 / LAN 端口后立即重连信令并重新注册
/// （`FlowConfig` 不可变，只有重建 client 才能让新配置生效）。
#[derive(Debug, Clone)]
pub struct PresenceHandle {
    fixed_tx: tokio::sync::watch::Sender<String>,
    temp_tx: tokio::sync::watch::Sender<String>,
    port_tx: tokio::sync::watch::Sender<u16>,
    /// 公网连接（ID 连接信令注册）启动/停止开关；`false` = 不注册、不接受 ID 入站。
    enabled_tx: tokio::sync::watch::Sender<bool>,
}

impl PresenceHandle {
    /// 更新固定密码（`access.code`）。
    pub fn update_code(&self, code: &str) {
        let _ = self.fixed_tx.send_replace(code.to_string());
    }

    /// 更新临时密码（`access.temp`）。
    pub fn update_temp_code(&self, code: &str) {
        let _ = self.temp_tx.send_replace(code.to_string());
    }

    /// 更新 LAN 监听端口（`lan_candidate` 里通告的端口，须与监听器 bind 的端口一致）。
    pub fn update_lan_port(&self, port: u16) {
        let _ = self.port_tx.send_replace(port);
    }

    /// 启动/停止公网连接（ID 连接的信令注册）。停止后不注册、不接受 ID 入站；
    /// 局域网 / IP 直连不受影响。
    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.enabled_tx.send_replace(enabled);
    }

    /// 公网连接当前是否已启动（UI 读）。
    pub fn is_enabled(&self) -> bool {
        *self.enabled_tx.borrow()
    }
}

pub fn spawn_presence(
    server: String,
    device_id: String,
    connection_code: String,
    temp_code: String,
    lan_port: u16,
    state: RemoteFlowState,
    log: impl Fn(String) + Send + 'static,
) -> PresenceHandle {
    let (fixed_tx, mut fixed_rx) = tokio::sync::watch::channel(connection_code.clone());
    let (temp_tx, mut temp_rx) = tokio::sync::watch::channel(temp_code.clone());
    let (port_tx, mut port_rx) = tokio::sync::watch::channel(lan_port);
    let (enabled_tx, enabled_rx) = tokio::sync::watch::channel(true);
    let handle = PresenceHandle {
        fixed_tx,
        temp_tx,
        port_tx,
        enabled_tx,
    };
    let spawned = std::thread::Builder::new()
        .name("sglink-presence".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    log(format!("[信令] 创建 tokio 运行时失败：{error}"));
                    return;
                }
            };
            loop {
                // 公网连接被用户停止：不注册信令 / 不接受 ID 入站，等重新「启动」。
                if !*enabled_rx.borrow() {
                    state.mark_presence_online(false);
                    log(
                        "[信令] 公网连接已停止（ID 连接不可用；局域网 / IP 直连不受影响）"
                            .to_string(),
                    );
                    while !*enabled_rx.borrow() {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    log("[信令] 公网连接已启动，重新注册信令".to_string());
                }
                // 每次重连都取最新配置（用户可能在设置里改了端口 / 刷新了密码）。
                let fixed_code = fixed_rx.borrow_and_update().clone();
                let temp_code = temp_rx.borrow_and_update().clone();
                let lan_port = *port_rx.borrow_and_update();
                let live = PresenceLive {
                    connection_code: &fixed_code,
                    temp_code: &temp_code,
                    lan_port,
                    fixed_rx: &fixed_rx,
                    temp_rx: &temp_rx,
                    port_rx: &port_rx,
                    enabled_rx: &enabled_rx,
                };
                match runtime.block_on(run_presence(&server, &device_id, &live, &state, &log)) {
                    Ok(()) => {}
                    Err(error) => log(format!(
                        "[信令] 注册/保持在线失败（{server}）：{error}；{} 秒后重试",
                        PRESENCE_RETRY.as_secs()
                    )),
                }
                state.mark_presence_online(false);
                // 公网连接被停止：直接回到循环顶部（等待重新「启动」，不再打「重试」日志 / 等 5 秒）。
                if !*enabled_rx.borrow() {
                    continue;
                }
                // 配置在本次连接期间被改过：立即用新配置重连（不额外等 5 秒）。
                let config_changed = fixed_rx.has_changed().unwrap_or(false)
                    || temp_rx.has_changed().unwrap_or(false)
                    || port_rx.has_changed().unwrap_or(false);
                if config_changed {
                    log("[信令] 连接码 / LAN 端口已更新，立即重连信令并重新注册".to_string());
                    continue;
                }
                log(format!(
                    "[信令] 与服务器 {server} 的连接已断开，{} 秒后重试",
                    PRESENCE_RETRY.as_secs()
                ));
                std::thread::sleep(PRESENCE_RETRY);
            }
        });
    if let Err(error) = spawned {
        // 线程创建失败时没有后台任务可跑；句柄仍可返回（更新只会改 watch 值，无人消费）。
        crate::log_warn!("[信令] 启动在线保活线程失败：{error}");
    }
    handle
}

/// 被控端 presence 的「可热更新」配置：固定密码 / 临时密码 / LAN 监听端口，
/// 以及 UI 改配置后用于感知变化的 watch 接收端（`has_changed`）。
struct PresenceLive<'a> {
    connection_code: &'a str,
    temp_code: &'a str,
    lan_port: u16,
    fixed_rx: &'a tokio::sync::watch::Receiver<String>,
    temp_rx: &'a tokio::sync::watch::Receiver<String>,
    port_rx: &'a tokio::sync::watch::Receiver<u16>,
    enabled_rx: &'a tokio::sync::watch::Receiver<bool>,
}

async fn run_presence<F: Fn(String)>(
    server: &str,
    device_id: &str,
    live: &PresenceLive<'_>,
    state: &RemoteFlowState,
    log: &F,
) -> Result<(), FlowError> {
    // 被控端流认证接受「固定密码」或「临时密码」；`lan_listen_port` 与 LAN 监听器
    // 实际绑定的端口同值（lan_candidate 里通告的端口；不设会回默认 9587）。
    let config = sglink_flow::FlowConfig::default()
        .with_connection_codes([live.connection_code, live.temp_code])
        .with_lan_listen_port(live.lan_port);
    let mut client = Endpoint::new(server, device_id)
        .with_config(config)
        .connect()
        .await?;
    log(format!("[信令] 已注册在线：{device_id} @ {server}"));
    state.mark_presence_online(true);
    let mut last_ping = Instant::now();
    // 配置（固定密码 / 临时密码 / LAN 端口）在本次连接期间被改过 → 结束本轮，
    // 让外层用新的 `FlowConfig` 立即重连 / 重新注册。
    let config_changed = || {
        live.fixed_rx.has_changed().unwrap_or(false)
            || live.temp_rx.has_changed().unwrap_or(false)
            || live.port_rx.has_changed().unwrap_or(false)
    };
    loop {
        // 公网连接被停止：结束本轮（外层会等待重新启动）。
        if !*live.enabled_rx.borrow() {
            state.mark_presence_online(false);
            return Ok(());
        }
        match client.accept_incoming(INCOMING_POLL).await {
            Ok(Some(incoming)) => {
                // 被控端：顺序处理一条入站会话（会话期间不再 accept）。
                let peer = incoming.peer_id;
                let transport = incoming.connection.transport_label();
                log(format!("[被控] 接受来自 {peer} 的入站连接（{transport}）"));
                let host_stop = state.begin_host_session(&peer);
                {
                    // 被控会话与「断开被控」按钮赛跑：UI 置位 host_stop 时丢掉
                    // run_host_session future（它拥有 Connection → 随之关闭），对端会看到连接关闭。
                    let session = remote_session::run_host_session(incoming.connection, &peer, log);
                    tokio::pin!(session);
                    let mut user_stopped = false;
                    let cancel = wait_host_stop(&host_stop);
                    tokio::select! {
                        _ = &mut session => {}
                        _ = cancel => { user_stopped = true; }
                    }
                    if user_stopped {
                        log(format!(
                            "[被控] 已断开来自 {peer} 的被控会话（用户点击「断开被控」）"
                        ));
                    }
                }
                state.mark_host_disconnected();
                last_ping = Instant::now();
                if config_changed() {
                    return Ok(());
                }
            }
            Ok(None) => {
                // 空闲时定期 ping，保持 NAT/代理映射；失败则走重连。
                if last_ping.elapsed() >= PRESENCE_POLL {
                    client.signal_client().lock().await.ping().await?;
                    last_ping = Instant::now();
                }
                if config_changed() {
                    return Ok(());
                }
            }
            // 信令/链接层断开：结束本轮，外层重连并重新 register。
            Err(error @ FlowError::Link(_)) => return Err(error),
            // 单次入站应答失败（例如 RTC 建连失败）：保持在线，继续等下一个请求。
            Err(error) => {
                log(format!("[被控] 接受入站连接失败：{error}；继续等待"));
                tokio::time::sleep(Duration::from_millis(500)).await;
                if config_changed() {
                    return Ok(());
                }
            }
        }
    }
}

/// 等当前被控会话的「停止」标志被 UI 置位（100ms 轮询；只在被控会话期间存活）。
async fn wait_host_stop(flag: &Arc<AtomicBool>) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_connect::{AttemptOutcome, AttemptRecord, ConnectReport, Level};

    #[test]
    fn canonical_device_id_strips_spaces_hyphens_and_uppercases() {
        assert_eq!(
            canonical_device_id("BD9 360 3B6").as_deref(),
            Some("BD93603B6")
        );
        assert_eq!(
            canonical_device_id("bd9-360-3b6").as_deref(),
            Some("BD93603B6")
        );
        assert_eq!(
            canonical_device_id("  bd93603b6\t").as_deref(),
            Some("BD93603B6")
        );
        assert_eq!(
            canonical_device_id("246 813 579").as_deref(),
            Some("246813579")
        );
    }

    #[test]
    fn canonical_device_id_rejects_wrong_length_or_characters() {
        for invalid in [
            "",
            "BD9 360 3B",
            "BD9 360 3B6A",
            "BD9 360 3B_",
            "BD9.360.3B6",
            "BD9 360 3B中",
            "BD9 360 3B6!",
        ] {
            assert!(
                canonical_device_id(invalid).is_none(),
                "should reject {invalid:?}"
            );
        }
    }

    #[test]
    fn display_device_id_groups_nine_chars_in_threes() {
        assert_eq!(display_device_id("BD93603B6"), "BD9 360 3B6");
        assert_eq!(display_device_id("246813579"), "246 813 579");
        assert_eq!(display_device_id("short"), "short");
        // 显示格式可以再规范化回同一个 canonical ID。
        let canonical = canonical_device_id("BD93603B6").unwrap();
        assert_eq!(
            canonical_device_id(&display_device_id(&canonical)).as_deref(),
            Some("BD93603B6")
        );
    }

    #[test]
    fn success_message_contains_transport_and_attempt_count() {
        assert_eq!(
            format_connect_success("P2P 直连", 2),
            "已连接：P2P 直连（尝试 2 级）"
        );
        assert_eq!(
            format_connect_success("TURN 中继", 4),
            "已连接：TURN 中继（尝试 4 级）"
        );
    }

    #[test]
    fn connect_failed_message_lists_every_attempt() {
        let report = ConnectReport {
            attempts: vec![
                AttemptRecord {
                    level: Level::LanDirect,
                    outcome: AttemptOutcome::Failed,
                    elapsed_ms: 0,
                    detail: Some("not implemented".to_string()),
                },
                AttemptRecord {
                    level: Level::P2p,
                    outcome: AttemptOutcome::TimedOut,
                    elapsed_ms: 500,
                    detail: Some("超时（500 ms）".to_string()),
                },
            ],
            final_level: None,
            elapsed_ms: 500,
        };
        let text = format_connect_failure(&FlowError::ConnectFailed(report));
        assert!(text.starts_with("连接失败（已尝试 2 级）"), "{text}");
        assert!(
            text.contains("L1 局域网直连=失败（not implemented）"),
            "{text}"
        );
        assert!(
            text.contains("L2 P2P 直连=超时（超时（500 ms））"),
            "{text}"
        );
    }

    #[test]
    fn connect_failed_message_handles_empty_report() {
        let report = ConnectReport {
            attempts: Vec::new(),
            final_level: None,
            elapsed_ms: 0,
        };
        let text = format_connect_failure(&FlowError::ConnectFailed(report));
        assert_eq!(text, "连接失败：没有可尝试的层级");
    }

    #[test]
    fn non_report_errors_use_the_error_display() {
        let text = format_connect_failure(&FlowError::PeerOffline("BD93603B6".to_string()));
        assert!(text.starts_with("连接失败："));
        assert!(text.contains("BD93603B6"), "{text}");
        assert!(text.contains("offline"), "{text}");
    }

    #[test]
    fn long_attempt_details_are_truncated() {
        let report = ConnectReport {
            attempts: vec![AttemptRecord {
                level: Level::TcpRelay,
                outcome: AttemptOutcome::Failed,
                elapsed_ms: 1,
                detail: Some("x".repeat(200)),
            }],
            final_level: None,
            elapsed_ms: 1,
        };
        let text = format_connect_failure(&FlowError::ConnectFailed(report));
        assert!(text.contains('…'), "{text}");
        assert!(text.chars().count() < 160, "{text}");
    }

    #[test]
    fn remote_state_tracks_connecting_connected_and_disconnected() {
        let state = RemoteFlowState::new();
        assert!(!state.snapshot().active);

        let token = state.begin();
        assert!(state.is_current(&token));
        let snapshot = state.snapshot();
        assert!(snapshot.active);
        assert!(!snapshot.connected);
        assert_eq!(snapshot.transport, "正在连接…");

        assert!(state.mark_connected(&token, "P2P 直连"));
        let snapshot = state.snapshot();
        assert!(snapshot.active);
        assert!(snapshot.connected);
        assert_eq!(snapshot.transport, "P2P 直连");

        assert!(state.mark_disconnected(&token));
        let snapshot = state.snapshot();
        assert!(!snapshot.active);
        assert!(!snapshot.connected);
        assert_eq!(snapshot.transport, "未连接");
    }

    #[test]
    fn a_new_session_cancels_the_previous_one() {
        let state = RemoteFlowState::new();
        let first = state.begin();
        let second = state.begin();

        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert!(!state.is_current(&first));
        assert!(state.is_current(&second));
        assert_eq!(first.generation() + 1, second.generation());
        // 旧会话迟到的结果不能覆盖新会话状态。
        assert!(!state.mark_connected(&first, "TCP 中继"));
        assert!(!state.mark_disconnected(&first));
        assert_eq!(state.snapshot().transport, "正在连接…");

        assert!(state.mark_connected(&second, "TURN 中继"));
        assert_eq!(state.snapshot().transport, "TURN 中继");
    }

    #[test]
    fn cancel_stops_the_session_and_resets_the_snapshot() {
        let state = RemoteFlowState::new();
        let token = state.begin();
        state.cancel();

        assert!(token.is_cancelled());
        assert!(!state.is_current(&token));
        let snapshot = state.snapshot();
        assert!(!snapshot.active);
        assert!(!snapshot.connected);
        assert_eq!(snapshot.transport, "未连接");
        assert!(!state.mark_connected(&token, "P2P 直连"));
    }

    #[test]
    fn begin_host_session_can_be_stopped_by_ui() {
        let state = RemoteFlowState::new();
        assert!(!state.request_host_disconnect(), "no session yet");
        let stop = state.begin_host_session("BD93603B6");
        assert!(!stop.load(Ordering::SeqCst));
        assert!(state.request_host_disconnect());
        assert!(stop.load(Ordering::SeqCst));
        state.mark_host_disconnected();
        assert!(!state.request_host_disconnect());
        assert!(state.snapshot().host_peer.is_none());
    }

    #[test]
    fn presence_enabled_defaults_true_and_can_be_toggled() {
        let state = RemoteFlowState::new();
        let snapshot = state.snapshot();
        assert!(snapshot.presence_enabled, "公网连接默认启动");
        assert!(!snapshot.presence_online, "还没注册在线");
        state.set_presence_enabled(false);
        assert!(!state.presence_enabled());
        state.mark_presence_online(true);
        assert!(state.snapshot().presence_online);
        state.set_presence_enabled(true);
        assert!(state.presence_enabled());
        state.mark_presence_online(false);
        assert!(!state.snapshot().presence_online);
    }

    #[test]
    fn host_session_state_is_independent_from_a_local_flow_session() {
        let state = RemoteFlowState::new();
        assert_eq!(state.snapshot().host_peer, None);

        // 被控会话记录发起方，但不会把「本地发起」的 active/connected 置位。
        state.mark_host_connected("BD93603B6");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.host_peer.as_deref(), Some("BD93603B6"));
        assert!(!snapshot.active);
        assert!(!snapshot.connected);
        assert_eq!(snapshot.transport, "");

        // 本地发起连接时，被控记录保留（refresh 优先显示本地连接）。
        let token = state.begin();
        assert!(state.mark_connected(&token, "P2P 直连"));
        let snapshot = state.snapshot();
        assert!(snapshot.active);
        assert!(snapshot.connected);
        assert_eq!(snapshot.host_peer.as_deref(), Some("BD93603B6"));

        // 本地断开不影响被控记录；被控结束单独清理。
        assert!(state.mark_disconnected(&token));
        assert_eq!(state.snapshot().host_peer.as_deref(), Some("BD93603B6"));
        state.mark_host_disconnected();
        assert_eq!(state.snapshot().host_peer, None);
        assert!(!state.snapshot().active);
    }

    #[test]
    fn lan_address_uses_the_9587_port() {
        assert_eq!(LAN_PORT, 9587);
        assert_eq!(LAN_LISTEN_ADDR, "0.0.0.0:9587");
        assert_eq!(lan_local_address("192.168.1.238"), "192.168.1.238:9587");
    }

    #[test]
    fn lan_failure_messages_are_actionable() {
        assert_eq!(
            format_lan_failure(&FlowError::LanHandshake("bad code".to_string())),
            "局域网连接失败：连接码不对或对端未开启"
        );
        let timeout = format_lan_failure(&FlowError::Timeout {
            operation: "LAN connect",
            elapsed: Duration::from_secs(3),
        });
        assert!(timeout.contains("连接超时"), "{timeout}");
        let io = format_lan_failure(&FlowError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "refused",
        )));
        assert!(io.contains("无法连接"), "{io}");
        let other = format_lan_failure(&FlowError::Protocol("unexpected".to_string()));
        assert!(other.starts_with("局域网连接失败："), "{other}");
    }

    #[test]
    fn lan_success_message_contains_transport_and_target() {
        assert_eq!(
            format_lan_success("局域网直连", "192.168.1.20:9587"),
            "已连接：局域网直连（192.168.1.20:9587）"
        );
    }

    #[test]
    fn lan_listener_handle_updates_the_code_for_rebinding() {
        let (tx, mut rx) = tokio::sync::watch::channel(LanListenConfig {
            code: "ABCDEF".to_string(),
            addr: "0.0.0.0:9587".to_string(),
        });
        assert_eq!(rx.borrow_and_update().code, "ABCDEF");
        let handle = LanListenerHandle { config_tx: tx };
        handle.update_code("GHJKLM");
        assert!(rx.has_changed().unwrap_or(false));
        assert_eq!(rx.borrow_and_update().code, "GHJKLM");
        assert!(!rx.has_changed().unwrap_or(true));

        handle.update_listen("192.168.1.20:9600");
        assert!(rx.has_changed().unwrap_or(false));
        let config = rx.borrow_and_update().clone();
        assert_eq!(config.code, "GHJKLM", "换监听地址不应改变连接码");
        assert_eq!(config.addr, "192.168.1.20:9600");
        assert!(!rx.has_changed().unwrap_or(true));
    }

    #[test]
    fn lan_listen_addr_defaults_to_all_interfaces_and_accepts_a_specific_ip() {
        assert_eq!(lan_listen_addr("", 9587), "0.0.0.0:9587");
        assert_eq!(lan_listen_addr("  ", 9600), "0.0.0.0:9600");
        assert_eq!(lan_listen_addr("192.168.1.20", 9587), "192.168.1.20:9587");
    }

    #[test]
    fn auto_mode_keeps_every_level_and_applies_the_p2p_timeout() {
        let prefs = FlowPrefs {
            connect_mode: ConnectMode::Auto,
            p2p_timeout_secs: 12,
        };
        let config = prefs.connect_config();
        assert_eq!(config.plan(), Level::ALL.to_vec());
        assert_eq!(config.timeout_for(Level::P2p), Duration::from_secs(12));
        // 其它层级的默认超时不受影响（L1 2s / L3 5s / L4 8s）。
        assert_eq!(config.timeout_for(Level::LanDirect), Duration::from_secs(2));
        assert_eq!(config.timeout_for(Level::TcpRelay), Duration::from_secs(5));
        assert_eq!(config.timeout_for(Level::Turn), Duration::from_secs(8));

        // 自定义 P2P 超时（来自设置）同样生效。
        let prefs = FlowPrefs {
            connect_mode: ConnectMode::Auto,
            p2p_timeout_secs: 45,
        };
        assert_eq!(
            prefs.connect_config().timeout_for(Level::P2p),
            Duration::from_secs(45)
        );
        assert_eq!(
            prefs.plan_label(),
            "L1 局域网直连 → L2 P2P 直连 → L3 TCP 中继 → L4 TURN 中继"
        );
    }

    #[test]
    fn lan_only_mode_allows_l1_and_disables_the_server_levels() {
        let config = FlowPrefs {
            connect_mode: ConnectMode::LanOnly,
            p2p_timeout_secs: 12,
        }
        .connect_config();
        assert_eq!(config.plan(), vec![Level::LanDirect]);
        assert!(config.is_disabled(Level::P2p));
        assert!(config.is_disabled(Level::TcpRelay));
        assert!(config.is_disabled(Level::Turn));
        assert!(!config.is_disabled(Level::LanDirect));
    }

    #[test]
    fn p2p_only_mode_allows_l1_and_l2_but_no_relay_fallback() {
        let config = FlowPrefs {
            connect_mode: ConnectMode::P2pOnly,
            p2p_timeout_secs: 20,
        }
        .connect_config();
        assert_eq!(config.plan(), vec![Level::LanDirect, Level::P2p]);
        assert!(config.is_disabled(Level::TcpRelay));
        assert!(config.is_disabled(Level::Turn));
        assert_eq!(config.timeout_for(Level::P2p), Duration::from_secs(20));
    }

    #[test]
    fn relay_only_mode_allows_only_the_relay_levels() {
        let config = FlowPrefs {
            connect_mode: ConnectMode::RelayOnly,
            p2p_timeout_secs: 12,
        }
        .connect_config();
        assert_eq!(config.plan(), vec![Level::TcpRelay, Level::Turn]);
        assert!(config.is_disabled(Level::LanDirect));
        assert!(config.is_disabled(Level::P2p));
    }

    #[test]
    fn flow_prefs_default_and_conversion_from_network_settings() {
        let prefs = FlowPrefs::default();
        assert_eq!(prefs.connect_mode, ConnectMode::Auto);
        assert_eq!(prefs.p2p_timeout_secs, 12);

        let settings = NetworkSettings {
            server_address: "wss://relay.example.com:9585".to_string(),
            connect_mode: ConnectMode::RelayOnly,
            p2p_timeout_secs: 30,
            ..NetworkSettings::default()
        };
        let prefs = FlowPrefs::from(&settings);
        assert_eq!(prefs.connect_mode, ConnectMode::RelayOnly);
        assert_eq!(prefs.p2p_timeout_secs, 30);
        assert_eq!(prefs.plan_label(), "L3 TCP 中继 → L4 TURN 中继");
        // 绕过设置校验的 0 秒也被钳到 1 秒（不会生成 0 秒超时）。
        let zero = FlowPrefs {
            connect_mode: ConnectMode::Auto,
            p2p_timeout_secs: 0,
        };
        assert_eq!(
            zero.connect_config().timeout_for(Level::P2p),
            Duration::from_secs(1)
        );
    }
}
