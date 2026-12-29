// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink Android **控制端**（Rust + Slint）。
//!
//! 入口是 [`android_main`]：由 `android-activity`（`android.app.NativeActivity`）启动，
//! 经 Slint 的 `backend-android-activity-06` 后端渲染界面。S10 / WP10b 起接入：
//!
//! ```text
//! 连接页（服务器地址 / 本机 ID / 对方 ID）
//!   └─ 后台线程：tokio current_thread runtime
//!        Endpoint::new(server, local_id).with_config(FlowConfig::default()).connect()
//!          → FlowClient::connect_peer_as_offerer(peer_id)  // L1→L2→L3→L4 回落
//!          → ControllerSession::new(connection)
//! 远程页
//!   ← 每 500 ms recv_frame_timeout：DecodedFrame.yuv → YUV420→RGBA → Slint Image
//!   → TouchArea 触摸 → InputEvent::{Tap,Swipe} → ControllerSession::send_input
//!   → 返回/主页键 → InputEvent::Key；断开 → session.close()
//! ```
//!
//! 网络与解码全部在后台线程；UI 线程只做 Slint 属性更新（`invoke_from_event_loop`）。
//! 帧向 UI 投递带「上一帧未消费则丢弃」的背压，避免慢 UI 时帧在事件队列里堆积。
//! 本地端到端用 `sglink-flow` 的 `web_host_stream` 示例（`--relay-only` 可走 L3 中继）。
//!
//! WP10d：被控端（Host）目前只有 `android_host` 模块里的 JNI 可行性探针（类加载 /
//! MediaProjection 授权 Intent / 无障碍只读查询），UI 上是连接页的「被控端探针」卡；
//! 不含采集管线与输入注入实现（见 docs/ai/调研-Android被控端.md）。

#![cfg_attr(not(target_os = "android"), allow(dead_code))]
#![deny(unsafe_code)]

// WP10d：Android 被控端（Host）探针（不改控制端现有逻辑）。
// WP10g：拆成 `android_host`（纯函数：状态 JSON → UI 摘要，宿主测试也编译）与
// `android_host::jni`（JNI 探针，仅 Android 目标编译；`android_host.rs` 末尾 `#[cfg(target_os = "android")] pub mod jni`）。
mod android_host;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sglink_flow::{Endpoint, FlowClient, FlowConfig, FlowError};
use sglink_interconnect::channel::InputEvent;
use sglink_media::YuvFrame;
use sglink_stream::{ControllerSession, DecodedFrame, StreamError};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, Weak};
use tokio::sync::mpsc;

slint::include_modules!();

/// 一次连接的总体上限（覆盖注册 + 四级回落 L1 2s / L2 5s / L3 5s / L4 8s + 建连开销）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 收帧超时：决定无帧时循环醒来的频率；收到命令会立刻打断 `select!`，不影响输入延迟。
const FRAME_TIMEOUT: Duration = Duration::from_millis(500);
/// 连接 / 断开的幂等关闭上限，避免对端消失时界面卡在「断开中」。
const CLOSE_TIMEOUT: Duration = Duration::from_millis(1500);
/// 默认本机设备 ID（9 位 [A-Z0-9]；与 `web_host_stream` 的 `RUSTHOST1` 不同即可）。
const DEFAULT_LOCAL_ID: &str = "ANDROID01";
/// 本机设备 ID 的格式：9 位大写字母或数字。
const DEVICE_ID_LEN: usize = 9;

// ---------------------------------------------------------------------------
// UI → 后台线程的命令
// ---------------------------------------------------------------------------

/// UI 线程发往后台网络线程的命令。
#[derive(Debug)]
enum Command {
    /// 发起一次连接（字段已在 UI 线程校验）。
    Connect {
        server: String,
        local_id: String,
        peer_id: String,
        connection_code: Option<String>,
    },
    /// 取消连接中 / 断开已建立的会话。
    Disconnect,
    /// 触摸 / 按键输入事件。
    Input(InputEvent),
}

/// 后台连接结果：成功时把 FlowClient（信令）与会话连接一起交回 worker。
struct Connected {
    client: FlowClient,
    connection: sglink_flow::Connection,
    label: &'static str,
}

/// 连接失败的可展示信息。
struct ConnectFailure {
    /// 状态胶囊文字（短）。
    state: &'static str,
    /// 状态卡第一行（粗体短句）。
    short: String,
    /// 状态卡详情（原因 / 技术细节）。
    detail: String,
}

/// 会话结束原因。
enum SessionEnd {
    /// 用户点了断开。
    Disconnected,
    /// 对端关闭了连接 / 流结束。
    PeerClosed,
    /// 收帧或发送输入出错。
    Error(String),
}

/// `connect_with_cancel` 的失败：用户取消，或真正的连接失败。
enum ConnectOutcome {
    /// 用户在连接中点了「取消连接」/ 应用退出。
    Cancelled,
    /// 注册、回落或建连失败。
    Failed(ConnectFailure),
}

// ---------------------------------------------------------------------------
// 校验 / 归一化（纯函数，宿主测试覆盖）
// ---------------------------------------------------------------------------

/// 设备 ID 是否为 9 位 `[A-Z0-9]`（本机与对端都按此格式提示）。
fn is_valid_device_id(value: &str) -> bool {
    value.len() == DEVICE_ID_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// 校验连接页输入；返回给用户看的中文错误说明。
fn validate_connect_inputs(server: &str, local_id: &str, peer_id: &str) -> Result<(), String> {
    let server = server.trim();
    if server.is_empty() {
        return Err("服务器地址不能为空（例如 10.0.2.2:9585 或 192.168.1.20:9585）。".to_string());
    }
    if server.chars().any(|character| character.is_whitespace()) {
        return Err("服务器地址不能包含空白字符。".to_string());
    }
    let local_id = local_id.trim();
    if !is_valid_device_id(local_id) {
        return Err(format!(
            "本机设备 ID 需为 9 位大写字母 / 数字 [A-Z0-9]，当前为「{local_id}」。"
        ));
    }
    let peer_id = peer_id.trim();
    if !is_valid_device_id(peer_id) {
        return Err(format!(
            "对方设备 ID 需为 9 位大写字母 / 数字 [A-Z0-9]，当前为「{peer_id}」。"
        ));
    }
    if local_id == peer_id {
        return Err("本机设备 ID 不能与对方设备 ID 相同。".to_string());
    }
    Ok(())
}

/// task-55（IME 校验读到空值）：连接表单取值的统一规则。
///
/// Slint 在 `edited` 回调与点击「连接」时把 `TextInput.text` 镜像到 `live-*` 属性；
/// 这里优先取镜像值，镜像为空（首帧 / 未进入该分支 / 兼容旧 UI）时退回双向绑定属性，
/// 最后统一 `trim`。纯函数，宿主 `cargo test` 直接覆盖。
fn live_or_bound(live: slint::SharedString, bound: slint::SharedString) -> String {
    let live = live.as_str();
    if live.is_empty() {
        bound.trim().to_string()
    } else {
        live.trim().to_string()
    }
}

/// 把 Slint 传来的归一化坐标收敛到 0.0–1.0（NaN → 0.0）。
fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// YUV420（I420, BT.601 limited range）→ RGBA
// ---------------------------------------------------------------------------

fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// 把一帧 I420（BT.601 limited range，Y 16–235 / C 16–240）转成紧凑 RGBA（每像素 4 字节，
/// alpha=255）。输出长度恒为 `width * height * 4`；平面数据缺失时按黑色（Y=16/C=128）补齐，不 panic。
///
/// 公式（与 BT.601 SD 一致，固定点实现）：
/// `R = (298·(Y−16) + 409·(V−128) + 128) >> 8`，
/// `G = (298·(Y−16) − 100·(U−128) − 208·(V−128) + 128) >> 8`，
/// `B = (298·(Y−16) + 516·(U−128) + 128) >> 8`。
///
/// 思路参考 `packages/ui/sglink-ui/src/frame.rs::i420_to_rgba`；Android 端独立实现，不依赖 `sglink-ui`。
fn yuv420_to_rgba(yuv: &YuvFrame) -> Vec<u8> {
    let width = yuv.width;
    let height = yuv.height;
    let mut rgba = vec![0u8; width.saturating_mul(height).saturating_mul(4)];
    if width == 0 || height == 0 {
        return rgba;
    }
    let chroma_width = width.div_ceil(2);
    let chroma_height = height.div_ceil(2);
    let _ = chroma_height; // 平面缺失时由 get() 兜底；保留维度说明
    for row in 0..height {
        let y_row = row * width;
        let uv_row = (row / 2) * chroma_width;
        for col in 0..width {
            let yy = i32::from(yuv.y.get(y_row + col).copied().unwrap_or(16));
            let uu = i32::from(yuv.u.get(uv_row + col / 2).copied().unwrap_or(128));
            let vv = i32::from(yuv.v.get(uv_row + col / 2).copied().unwrap_or(128));
            let c = yy - 16;
            let d = uu - 128;
            let e = vv - 128;
            let r = clamp_u8((298 * c + 409 * e + 128) >> 8);
            let g = clamp_u8((298 * c - 100 * d - 208 * e + 128) >> 8);
            let b = clamp_u8((298 * c + 516 * d + 128) >> 8);
            let index = (row * width + col) * 4;
            if let Some(pixel) = rgba.get_mut(index..index + 4) {
                pixel[0] = r;
                pixel[1] = g;
                pixel[2] = b;
                pixel[3] = 255;
            }
        }
    }
    rgba
}

/// 解码帧 → RGBA8 像素缓冲（`SharedPixelBuffer` 是 `Send`，可以投递到 UI 线程；
/// `slint::Image` 本身不是 `Send`，所以在 `invoke_from_event_loop` 里再包成 `Image`）。
fn frame_to_pixels(frame: &DecodedFrame) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let width = frame.width;
    let height = frame.height;
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = yuv420_to_rgba(&frame.yuv);
    if rgba.len() != width as usize * height as usize * 4 {
        return None;
    }
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
    Some(buffer)
}

// ---------------------------------------------------------------------------
// 失败信息（UI 文案）
// ---------------------------------------------------------------------------

fn connect_failure_from_flow(error: &FlowError) -> ConnectFailure {
    match error {
        FlowError::PeerOffline(peer) => ConnectFailure {
            state: "连接失败",
            short: format!("对方设备 {peer} 不在线"),
            detail: "对方尚未注册到信令服务器：请先在被控端启动 SgLink 被控端（accept_incoming）并确认设备 ID。"
                .to_string(),
        },
        FlowError::ConnectFailed(report) => {
            // L1 局域网直连在 Android 上未配置（lan_target 为空，立即失败），展示时略过它。
            let parts: Vec<String> = report
                .attempts
                .iter()
                .filter(|attempt| attempt.level.index() != 0)
                .map(|attempt| match &attempt.detail {
                    Some(detail) => format!(
                        "L{} {}：{}（{detail}）",
                        attempt.level.index() + 1,
                        attempt.level.label(),
                        attempt.outcome.label()
                    ),
                    None => format!(
                        "L{} {}：{}",
                        attempt.level.index() + 1,
                        attempt.level.label(),
                        attempt.outcome.label()
                    ),
                })
                .collect();
            ConnectFailure {
                state: "连接失败",
                short: "四级回落均未连通（L2 / L3 / L4）".to_string(),
                detail: format!(
                    "{}。请确认服务器地址、对方设备 ID 与被控端在线状态。",
                    if parts.is_empty() {
                        error.to_string()
                    } else {
                        parts.join("；")
                    }
                ),
            }
        }
        FlowError::Link(inner) => ConnectFailure {
            state: "连接失败",
            short: "信令 / 中继连接失败".to_string(),
            detail: format!("无法连接服务器（{inner}）。请检查地址、端口与网络。"),
        },
        FlowError::Rtc(inner) => ConnectFailure {
            state: "连接失败",
            short: "WebRTC 建连失败".to_string(),
            detail: format!("{inner}"),
        },
        FlowError::Tls(inner) => ConnectFailure {
            state: "连接失败",
            short: "TLS 配置 / 握手失败".to_string(),
            detail: inner.clone(),
        },
        FlowError::Protocol(inner) => ConnectFailure {
            state: "连接失败",
            short: "参数或协议错误".to_string(),
            detail: inner.clone(),
        },
        FlowError::Timeout { .. } => ConnectFailure {
            state: "连接失败",
            short: "操作超时".to_string(),
            detail: error.to_string(),
        },
        other => ConnectFailure {
            state: "连接失败",
            short: "连接失败".to_string(),
            detail: other.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// 后台 worker（tokio current_thread）
// ---------------------------------------------------------------------------

/// 在后台线程起 `tokio::runtime::Builder::new_current_thread().enable_all()` 并运行 worker。
///
/// 返回 `None` 表示线程创建失败（此时 UI 已就地显示错误，调用方回调会安静忽略命令）。
fn spawn_worker(ui: &AppWindow) -> Option<mpsc::UnboundedSender<Command>> {
    let (sender, receiver) = mpsc::unbounded_channel();
    let weak = ui.as_weak();
    let spawn_result = std::thread::Builder::new()
        .name("sglink-flow-worker".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    set_ui(&weak, move |ui| {
                        ui.set_busy(false);
                        ui.set_state_text("未连接".into());
                        ui.set_status_text("连接线程启动失败".into());
                        ui.set_status_detail(format!("Tokio runtime 初始化失败：{error}").into());
                    });
                    return;
                }
            };
            runtime.block_on(worker_loop(receiver, weak));
        });
    if let Err(error) = spawn_result {
        ui.set_busy(false);
        ui.set_state_text("未连接".into());
        ui.set_status_text("后台线程不可用".into());
        ui.set_status_detail(format!("无法创建连接线程：{error}").into());
        return None;
    }
    Some(sender)
}

/// 后台 worker 主循环：串行处理 Connect → 会话 → 断开，再等待下一条命令。
///
/// 每次连接都新建 `FlowClient`（`Endpoint::connect`），避免上轮失败残留的信令污染下一轮。
async fn worker_loop(mut commands: mpsc::UnboundedReceiver<Command>, ui: Weak<AppWindow>) {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Connect {
                server,
                local_id,
                peer_id,
                connection_code,
            } => {
                let outcome = connect_with_cancel(
                    &mut commands,
                    server,
                    local_id,
                    peer_id.clone(),
                    connection_code,
                )
                .await;
                let Connected {
                    mut client,
                    connection,
                    label,
                } = match outcome {
                    Ok(connected) => connected,
                    Err(ConnectOutcome::Cancelled) => {
                        // 连接过程中被取消：connect future 已丢弃，FlowClient 随之关闭。
                        set_ui(&ui, |ui| {
                            reset_to_idle(
                                ui,
                                "已取消连接",
                                "已取消本次连接；可修改地址 / 设备 ID 后重新连接。",
                            );
                        });
                        continue;
                    }
                    Err(ConnectOutcome::Failed(failure)) => {
                        set_ui(&ui, move |ui| {
                            ui.set_busy(false);
                            ui.set_connected(false);
                            ui.set_state_text(failure.state.into());
                            ui.set_status_text(failure.short.into());
                            ui.set_status_detail(failure.detail.into());
                        });
                        continue;
                    }
                };

                // 已连上：切到远程画面页。
                let connected_peer = peer_id.clone();
                set_ui(&ui, move |ui| {
                    ui.set_busy(false);
                    ui.set_connected(true);
                    ui.set_has_frame(false);
                    ui.set_remote_frame(Image::default());
                    ui.set_fps_text("等待画面".into());
                    ui.set_state_text("已连接".into());
                    ui.set_status_text(format!("已连接：{label}").into());
                    ui.set_status_detail(
                        format!("对端 {connected_peer} · 正在等待远程画面…").into(),
                    );
                });

                let mut session = match ControllerSession::new(connection) {
                    Ok(session) => session,
                    Err(error) => {
                        let detail = format!("H.264 解码器初始化失败：{error}");
                        let _ = tokio::time::timeout(CLOSE_TIMEOUT, client.close()).await;
                        set_ui(&ui, move |ui| {
                            reset_to_idle(ui, "会话启动失败", &detail);
                        });
                        continue;
                    }
                };

                let end = run_session(&ui, &mut session, &mut commands).await;
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, client.close()).await;
                set_ui(&ui, move |ui| match end {
                    SessionEnd::Disconnected => reset_to_idle(
                        ui,
                        "已断开连接",
                        "已主动断开连接；可修改地址 / 设备 ID 后重新连接。",
                    ),
                    SessionEnd::PeerClosed => {
                        reset_to_idle(ui, "对端已断开连接", "被控端结束了会话；可重新连接。")
                    }
                    SessionEnd::Error(detail) => {
                        reset_to_idle(ui, "连接中断", &detail);
                    }
                });
            }
            Command::Disconnect => {
                // 空闲时没有会话：保持未连接态（如果 UI 处于中间态则复位）。
            }
            Command::Input(_) => {
                // 没有会话时丢弃输入（远程页不可见时 UI 不会产生输入）。
            }
        }
    }
}

/// 发起连接，并在此期间继续响应「取消」（`Disconnect`）与总体超时。
async fn connect_with_cancel(
    commands: &mut mpsc::UnboundedReceiver<Command>,
    server: String,
    local_id: String,
    peer_id: String,
    connection_code: Option<String>,
) -> Result<Connected, ConnectOutcome> {
    let connect_future = async {
        let mut config = FlowConfig::default();
        if let Some(code) = connection_code.as_deref() {
            config = config.with_connection_code(code);
        }
        let mut client = Endpoint::new(server, local_id)
            .with_config(config)
            .connect()
            .await?;
        let connection = client.connect_peer_as_offerer(&peer_id).await?;
        let label = connection.transport_label();
        Ok::<_, FlowError>(Connected {
            client,
            connection,
            label,
        })
    };
    tokio::pin!(connect_future);
    let deadline = tokio::time::sleep(CONNECT_TIMEOUT);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            biased;
            command = commands.recv() => {
                match command {
                    Some(Command::Disconnect) | None => {
                        // 丢弃 connect_future（FlowClient 随之 drop，信令连接关闭）→ 取消。
                        return Err(ConnectOutcome::Cancelled);
                    }
                    Some(Command::Connect { .. }) => {
                        // 连接中再次点连接：忽略（按钮此时是「取消连接」）。
                    }
                    Some(Command::Input(_)) => {
                        // 连接中尚未显示画面：丢弃触摸输入。
                    }
                }
            }
            result = &mut connect_future => {
                return match result {
                    Ok(connected) => Ok(connected),
                    Err(error) => Err(ConnectOutcome::Failed(connect_failure_from_flow(&error))),
                };
            }
            () = &mut deadline => {
                return Err(ConnectOutcome::Failed(ConnectFailure {
                    state: "连接超时",
                    short: format!("连接超时（{} 秒）", CONNECT_TIMEOUT.as_secs()),
                    detail: "注册、四级回落或建连耗时超过上限。请确认服务器地址与对方设备在线，然后重试。"
                        .to_string(),
                }));
            }
        }
    }
}

/// 已连接后的会话循环：收帧 → RGBA → UI；触摸输入 → `send_input`；断开 / 对端关闭 / 错误结束。
///
/// `recv_frame_timeout` 是可取消安全的（超时返回 `StreamError::Timeout`，不丢已到达消息），
/// 所以反复 500 ms 超时等待不会丢帧；`commands.recv()` 在 `select!` 中会立刻打断等待，
/// 输入事件无需等满 500 ms。
async fn run_session(
    ui: &Weak<AppWindow>,
    session: &mut ControllerSession,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> SessionEnd {
    let frame_pending = Arc::new(AtomicBool::new(false));
    let mut frames_in_window: u32 = 0;
    let mut fps_window_start = Instant::now();
    let mut last_dimensions: Option<(u32, u32)> = None;

    loop {
        tokio::select! {
            biased;
            command = commands.recv() => {
                match command {
                    Some(Command::Disconnect) | None => return SessionEnd::Disconnected,
                    Some(Command::Connect { .. }) => {
                        // 已连接时忽略新的连接请求（需先断开）。
                    }
                    Some(Command::Input(event)) => {
                        if let Err(error) = session.send_input(&event).await {
                            // 单条输入失败不立刻断会话；把原因写到状态详情，继续收帧。
                            let detail = format!("输入发送失败：{error}");
                            set_ui(ui, move |ui| {
                                ui.set_status_detail(detail.into());
                            });
                        }
                    }
                }
            }
            result = session.recv_frame_timeout(FRAME_TIMEOUT) => {
                match result {
                    Ok(Some(frame)) => {
                        frames_in_window = frames_in_window.saturating_add(1);
                        let dimensions = (frame.width, frame.height);
                        last_dimensions = Some(dimensions);

                        // 每秒统计一次 fps，附在下一帧 / 超时唤醒时更新。
                        let mut fps_label = None;
                        let elapsed = fps_window_start.elapsed();
                        if elapsed >= Duration::from_secs(1) {
                            let fps = f64::from(frames_in_window) / elapsed.as_secs_f64();
                            fps_label = Some(format!(
                                "{fps:.1} fps · {}×{}",
                                dimensions.0, dimensions.1
                            ));
                            frames_in_window = 0;
                            fps_window_start = Instant::now();
                        }

                        // 背压：上一帧还在 UI 事件队列里未消费 → 丢弃本帧（不排队堆积内存）。
                        if frame_pending
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            let pixels = frame_to_pixels(&frame);
                            let weak = ui.clone();
                            let pending = Arc::clone(&frame_pending);
                            let aspect = if dimensions.0 > 0 && dimensions.1 > 0 {
                                dimensions.0 as f32 / dimensions.1 as f32
                            } else {
                                1.0
                            };
                            let label = fps_label.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = weak.upgrade() {
                                    if let Some(pixels) = pixels {
                                        let first_frame = !ui.get_has_frame();
                                        ui.set_remote_frame(Image::from_rgba8(pixels));
                                        ui.set_has_frame(true);
                                        ui.set_frame_aspect(aspect);
                                        if first_frame {
                                            // 首帧到达：占位文案换成「远程画面」说明，
                                            // 不再停留在连接时的「正在等待远程画面…」。
                                            ui.set_status_detail(
                                                format!(
                                                    "远程画面 · {}×{} · 触摸操作",
                                                    dimensions.0, dimensions.1
                                                )
                                                .into(),
                                            );
                                        }
                                    }
                                    if let Some(label) = label {
                                        ui.set_fps_text(label.into());
                                    }
                                }
                                pending.store(false, Ordering::Release);
                            });
                        } else if let Some(label) = fps_label {
                            // 本帧被丢弃时 fps 文本仍按时更新（不涉及帧内存）。
                            set_ui(ui, move |ui| {
                                ui.set_fps_text(label.into());
                            });
                        }
                    }
                    Ok(None) => return SessionEnd::PeerClosed,
                    Err(StreamError::Timeout { .. }) => {
                        // 无新帧（或对端暂停发送）：仍按 1s 窗口刷新 fps → 0。
                        let elapsed = fps_window_start.elapsed();
                        if elapsed >= Duration::from_secs(1) {
                            let fps = f64::from(frames_in_window) / elapsed.as_secs_f64();
                            frames_in_window = 0;
                            fps_window_start = Instant::now();
                            let label = match last_dimensions {
                                Some((width, height)) => {
                                    format!("{fps:.1} fps · {width}×{height}")
                                }
                                None => "等待画面".to_string(),
                            };
                            set_ui(ui, move |ui| {
                                ui.set_fps_text(label.into());
                            });
                        }
                    }
                    Err(error) => return SessionEnd::Error(format!("{error}")),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// UI 状态更新（后台线程 → Slint 事件循环）
// ---------------------------------------------------------------------------

/// 在 Slint 事件循环线程执行 UI 更新。
fn set_ui(ui: &Weak<AppWindow>, update: impl FnOnce(&AppWindow) + Send + 'static) {
    let weak = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            update(&ui);
        }
    });
}

/// 复位到未连接态（保留用户填写的地址 / 设备 ID）。
fn reset_to_idle(ui: &AppWindow, status_text: &str, status_detail: &str) {
    ui.set_connected(false);
    ui.set_busy(false);
    ui.set_has_frame(false);
    ui.set_remote_frame(Image::default());
    ui.set_frame_aspect(1.3333);
    ui.set_fps_text("等待画面".into());
    ui.set_state_text("未连接".into());
    ui.set_status_text(status_text.into());
    ui.set_status_detail(status_detail.into());
}

// ---------------------------------------------------------------------------
// Slint 回调接线
// ---------------------------------------------------------------------------

/// 把 Slint 回调接到后台 worker（返回的 sender 仅用于在 `android_main` 中保持所有权）。
fn install_ui_handlers(ui: &AppWindow) -> Option<mpsc::UnboundedSender<Command>> {
    let sender = spawn_worker(ui)?;
    let weak = ui.as_weak();

    // 连接 / 取消连接：连接中再点 = 取消。
    {
        let sender = sender.clone();
        let weak = weak.clone();
        ui.on_connect_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_busy() {
                let _ = sender.send(Command::Disconnect);
                return;
            }
            if ui.get_connected() {
                return;
            }
            // task-55（IME 校验读到空值）：以 Slint 在 `edited` / 点击时镜像的 TextInput 实时文本为准
            // （`live-*` 属性），`server-address` 等双向属性只作兜底。真机 IME 下双向绑定可能滞后，
            // 直接读 `get_peer_id()` 会得到旧值 / 空串，而界面文本框里明明有字。
            let server = live_or_bound(ui.get_live_server_address(), ui.get_server_address());
            let local_id = live_or_bound(ui.get_live_local_id(), ui.get_local_id());
            let peer_id = live_or_bound(ui.get_live_peer_id(), ui.get_peer_id());
            let raw_code = live_or_bound(ui.get_live_code_input(), ui.get_code_input());
            let connection_code = if raw_code.is_empty() {
                None
            } else {
                match sglink_identity::normalize_connection_code(&raw_code) {
                    Ok(code) => Some(code),
                    Err(_) => {
                        ui.set_busy(false);
                        ui.set_state_text("输入有误".into());
                        ui.set_status_text("连接码格式不对".into());
                        ui.set_status_detail(
                            "连接码是 6 位大写字母（不含 I/O）与数字 2-9；留空则不做连接码认证。"
                                .into(),
                        );
                        return;
                    }
                }
            };
            if let Err(message) = validate_connect_inputs(&server, &local_id, &peer_id) {
                ui.set_busy(false);
                ui.set_state_text("输入有误".into());
                ui.set_status_text("请检查连接信息".into());
                ui.set_status_detail(message.into());
                return;
            }
            ui.set_busy(true);
            ui.set_state_text("连接中".into());
            ui.set_status_text(format!("正在连接 {peer_id}…").into());
            ui.set_status_detail(
                "四级回落：L2 P2P → L3 TCP 中继 → L4 TURN（最长 30 秒）；连接中再点按钮可取消。"
                    .into(),
            );
            if sender
                .send(Command::Connect {
                    server,
                    local_id,
                    peer_id,
                    connection_code,
                })
                .is_err()
            {
                ui.set_busy(false);
                ui.set_state_text("未连接".into());
                ui.set_status_text("后台线程不可用".into());
                ui.set_status_detail("连接线程已退出，请重启应用。".into());
            }
        });
    }

    // 断开连接。
    {
        let sender = sender.clone();
        let weak = weak.clone();
        ui.on_disconnect_clicked(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_status_detail("正在断开连接…".into());
            }
            let _ = sender.send(Command::Disconnect);
        });
    }

    // 点击（归一化坐标）→ InputEvent::Tap。
    {
        let sender = sender.clone();
        ui.on_tap(move |x, y| {
            let _ = sender.send(Command::Input(InputEvent::Tap {
                x: unit(x),
                y: unit(y),
            }));
        });
    }

    // 拖动（归一化起点/终点 + 时长 ms）→ InputEvent::Swipe。
    {
        let sender = sender.clone();
        ui.on_swipe(move |from_x, from_y, to_x, to_y, duration_ms| {
            let _ = sender.send(Command::Input(InputEvent::Swipe {
                from_x: unit(from_x),
                from_y: unit(from_y),
                to_x: unit(to_x),
                to_y: unit(to_y),
                duration_ms: duration_ms.max(0) as u32,
            }));
        });
    }

    // 返回 / 主页按钮（Android keycode）→ InputEvent::Key down / up。
    {
        let sender = sender.clone();
        ui.on_key_event(move |code, down| {
            let Ok(code) = u32::try_from(code) else {
                return;
            };
            let _ = sender.send(Command::Input(InputEvent::Key { code, down }));
        });
    }

    Some(sender)
}

// ---------------------------------------------------------------------------
// Android 入口
// ---------------------------------------------------------------------------

/// WP10e / WP10g：把 HostAgent 的 `files/host_capture.json` 转成 UI 摘要（与 `android_host::summarize_capture_state`
/// 同一实现；宿主测试直接调它）。
#[cfg_attr(target_os = "android", allow(dead_code))]
fn host_capture_summary(json: &str, frame_present: bool) -> String {
    android_host::summarize_capture_state(json, frame_present)
}

/// Android 入口，由 NativeActivity 调用（`android.app.lib_name = sglink_android`）。
///
/// 注意：`android_main` 是 `cdylib` 的导出符号，必须 `#[unsafe(no_mangle)]`。
#[cfg(target_os = "android")]
#[allow(unsafe_code)] // 仅此处的 `#[unsafe(no_mangle)]` 导出 NativeActivity 入口所需
#[allow(improper_ctypes_definitions)] // Slint 官方约定：android_main(AndroidApp)，类型来自 android-activity
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: slint::android::AndroidApp) {
    // init 拿走 app 的所有权；clone 一份留给被控端探针回调（AndroidApp 是 Arc 句柄）。
    let host_app = app.clone();
    slint::android::init(app).expect("Slint Android 后端初始化失败");

    let ui = AppWindow::new().expect("创建主窗口失败");
    ui.set_server_address("10.0.2.2:9585".into());
    ui.set_local_id(DEFAULT_LOCAL_ID.into());
    ui.set_peer_id("RUSTHOST1".into());
    // 后台 worker 的 sender 必须在整个 UI 生命周期里存活（回调里各持有一份 clone）。
    let worker = install_ui_handlers(&ui);
    install_host_probe_handlers(&ui, &host_app);
    ui.run().expect("Slint 事件循环异常退出");
    drop(worker);
}

/// WP10d：把连接页的「被控端探针」按钮接到 `android_host`（JNI，仅 Android 目标）。
#[cfg(target_os = "android")]
fn install_host_probe_handlers(ui: &AppWindow, app: &slint::android::AndroidApp) {
    // 每个按钮各持有一份 Weak（与 install_ui_handlers 一样按块 clone）。
    let weak = ui.as_weak();
    {
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_probe_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_probe_status("探测中：加载 HostProbe DEX…".into());
            let app = app.clone();
            let weak_for_result = weak.clone();
            // JNI 调用放到短命线程，避免占用 Slint 事件循环线程（attach_current_thread）。
            if std::thread::Builder::new()
                .name("host-probe".into())
                .spawn(move || {
                    let result = android_host::jni::run_class_loader_probe(&app);
                    let text = match result {
                        Ok(()) => "类加载 OK：HostProbe → android.media.projection.MediaProjectionManager（Logcat: SgLinkHostProbe）".to_string(),
                        Err(e) => format!("类加载失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_probe_status(text.into()));
                })
                .is_err()
            {
                ui.set_host_probe_status("无法创建探针线程（资源不足）".into());
            }
        });
    }
    {
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_capture_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_probe_status("调用 createScreenCaptureIntent → startActivityForResult…".into());
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-capture".into())
                .spawn(move || {
                    let result = android_host::jni::request_screen_capture(&app);
                    let text = match result {
                        Ok(()) => "已请求系统录屏授权（startActivityForResult）。结果回调需要 onActivityResult —— android-activity 0.6 未提供，授权后无法继续采集。".to_string(),
                        Err(e) => format!("请求录屏授权失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_probe_status(text.into()));
                });
        });
    }
    {
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_frame_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_agent_status("拉起 HostAgent（AgentActivity → 系统录屏授权 → 抓 1 帧）…".into());
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-frame".into())
                .spawn(move || {
                    let text = match android_host::jni::start_host_capture(&app) {
                        Ok(()) => "已拉起 HostAgent：请在弹出的系统框点「Start now」。授权后自动抓 1 帧（存 host_frame.png），再点「读取抓帧结果」。".to_string(),
                        Err(e) => format!("拉起 HostAgent 失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_agent_status(text.into()));
                });
        });
    }
    {
        // WP10g（task-58）：抓 10 帧帧率探针——interval=0 = 「尽快」：异步 PNG + 尽快 acquire（测真实帧到达率）。
        const SEQUENCE_FRAMES: i32 = 10;
        const SEQUENCE_INTERVAL_MS: i32 = 0;
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_sequence_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_agent_status(
                format!(
                    "拉起 HostAgent（AgentActivity → 系统录屏授权 → 抓 {SEQUENCE_FRAMES} 帧，尽快/异步 PNG）…"
                )
                .into(),
            );
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-sequence".into())
                .spawn(move || {
                    let text = match android_host::jni::start_host_sequence(
                        &app,
                        SEQUENCE_FRAMES,
                        SEQUENCE_INTERVAL_MS,
                        false,
                    ) {
                        Ok(()) => format!(
                            "已拉起 HostAgent：请在弹出的系统框点「Start now」。授权后尽快抓 {SEQUENCE_FRAMES} 帧（异步 PNG，只存首帧），完成后再点「读取抓帧结果」。"
                        ),
                        Err(e) => format!("拉起 HostAgent 失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_agent_status(text.into()));
                });
        });
    }
    {
        // WP10g（task-58）：MediaCodec H.264 探针（VirtualDisplay → encoder input surface → drain）。
        // WP10h（task-59）：同时把编码输出落成 Annex-B 文件 files/host_encoded.h264（save_stream=true）。
        const CODEC_PROBE_MS: i32 = 3000;
        const CODEC_SAVE_STREAM: bool = true;
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_codec_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_agent_status(
                format!(
                    "拉起 HostAgent（MediaCodec video/avc 探针，{CODEC_PROBE_MS}ms，保存 Annex-B 码流）…"
                )
                .into(),
            );
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-codec".into())
                .spawn(move || {
                    let text = match android_host::jni::start_host_encoder_probe(
                        &app,
                        CODEC_PROBE_MS,
                        CODEC_SAVE_STREAM,
                    ) {
                        Ok(()) => "已拉起 HostAgent（encoder=avc，保存码流）：请在弹出的系统框点「Start now」。授权后自动编码 3 秒并写 files/host_encoded.h264，完成后再点「读取抓帧结果」看帧数/码率/码流大小。".to_string(),
                        Err(e) => format!("拉起 HostAgent 失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_agent_status(text.into()));
                });
        });
    }
    {
        let app = app.clone();
        let weak = weak.clone();
        ui.on_host_result_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_agent_status("读取 files/host_capture.json …".into());
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-result".into())
                .spawn(move || {
                    let text = match android_host::jni::read_host_capture(&app) {
                        Ok(t) => t,
                        Err(e) => format!("读取抓帧结果失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| {
                        ui.set_host_agent_status(text.into())
                    });
                });
        });
    }
    {
        let app = app.clone();
        ui.on_host_a11y_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_host_probe_status("查询已启用的无障碍服务…".into());
            let app = app.clone();
            let weak_for_result = weak.clone();
            let _ = std::thread::Builder::new()
                .name("host-a11y".into())
                .spawn(move || {
                    let text = match android_host::jni::enabled_accessibility_services(&app) {
                        Ok(list) if list.is_empty() => {
                            "本应用没有启用的 AccessibilityService（未声明无障碍服务；注入需要 Java Service + manifest）。".to_string()
                        }
                        Ok(list) => format!("已启用：{list}"),
                        Err(e) => format!("无障碍服务查询失败：{e}"),
                    };
                    set_ui(&weak_for_result, move |ui| ui.set_host_probe_status(text.into()));
                });
        });
    }
}

/// 应用版本（宿主测试可见，不依赖 Android 后端）。
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn version_is_set() {
        // 与 workspace 版本一致（随 Cargo.toml 的 version 走，不再硬编码旧版本号）
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
        assert!(!super::version().is_empty());
    }

    #[test]
    fn yuv_limited_range_black_and_white() {
        // Y=16 / C=128 → 黑；Y=235 / C=128 → 白。
        let black = YuvFrame {
            width: 2,
            height: 2,
            y: vec![16; 4],
            u: vec![128],
            v: vec![128],
        };
        assert_eq!(
            yuv420_to_rgba(&black),
            vec![0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
        );
        let white = YuvFrame {
            width: 2,
            height: 2,
            y: vec![235; 4],
            u: vec![128],
            v: vec![128],
        };
        assert_eq!(
            yuv420_to_rgba(&white),
            vec![
                255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
            ]
        );
    }

    #[test]
    fn yuv_bt601_red() {
        // BT.601 limited：Y=81, U=90, V=240 → 红。
        let red = YuvFrame {
            width: 2,
            height: 2,
            y: vec![81; 4],
            u: vec![90],
            v: vec![240],
        };
        let rgba = yuv420_to_rgba(&red);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(rgba.len(), 2 * 2 * 4);
    }

    #[test]
    fn yuv_handles_missing_planes_and_empty_dimensions() {
        let short = YuvFrame {
            width: 4,
            height: 2,
            y: vec![16],
            u: vec![],
            v: vec![],
        };
        let rgba = yuv420_to_rgba(&short);
        assert_eq!(rgba.len(), 4 * 2 * 4);
        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0, 255])
        );

        let empty = YuvFrame {
            width: 0,
            height: 0,
            y: vec![],
            u: vec![],
            v: vec![],
        };
        assert!(yuv420_to_rgba(&empty).is_empty());
    }

    #[test]
    fn device_id_must_be_nine_uppercase_alnum() {
        assert!(is_valid_device_id("ANDROID01"));
        assert!(is_valid_device_id("RUSTHOST1"));
        assert!(is_valid_device_id("A1B2C3D4E"));
        assert!(!is_valid_device_id("android01"));
        assert!(!is_valid_device_id("ANDROID0"));
        assert!(!is_valid_device_id("ANDROID012"));
        assert!(!is_valid_device_id("ANDROID-1"));
        assert!(!is_valid_device_id("ANDROID 1"));
        assert!(!is_valid_device_id(""));
    }

    #[test]
    fn connect_inputs_are_validated_with_readable_errors() {
        assert!(validate_connect_inputs("10.0.2.2:9585", "ANDROID01", "RUSTHOST1").is_ok());
        assert!(validate_connect_inputs(" 127.0.0.1:9585 ", "ANDROID01", "RUSTHOST1").is_ok());
        assert!(validate_connect_inputs("", "ANDROID01", "RUSTHOST1").is_err());
        assert!(validate_connect_inputs("10.0.2.2:9585", "android01", "RUSTHOST1").is_err());
        assert!(validate_connect_inputs("10.0.2.2:9585", "ANDROID01", "rusthost1").is_err());
        assert!(validate_connect_inputs("10.0.2.2:9585", "ANDROID01", "ANDROID01").is_err());
        assert!(validate_connect_inputs("10.0.2.2:9585", "ANDROID01", "RUSTHOST").is_err());
    }

    #[test]
    fn host_capture_state_summary_is_readable() {
        let ok =
            r#"{"status":"ok","width":1080,"height":2220,"png_bytes":123456,"non_black":2190000}"#;
        let summary = host_capture_summary(ok, true);
        assert!(summary.contains("抓帧成功：1080×2220"), "{summary}");
        assert!(summary.contains("PNG 123456 字节"), "{summary}");
        assert!(summary.contains("非黑像素 2190000"), "{summary}");
        assert!(summary.contains("已落盘"), "{summary}");
        assert!(host_capture_summary(ok, false).contains("缺失"));
        let failed = r#"{"status":"failed","detail":"用户取消授权 (RESULT_CANCELED)"}"#;
        let text = host_capture_summary(failed, false);
        assert!(
            text.contains("状态=failed") && text.contains("RESULT_CANCELED"),
            "{text}"
        );
        assert!(host_capture_summary("not json", false).contains("格式异常"));
    }

    #[test]
    fn host_capture_multi_frame_and_codec_summaries_are_readable() {
        let multi = r#"{"status":"ok","mode":"image","width":1080,"height":2220,"png_bytes":271000,"non_black":2264000,"frames":10,"requested_frames":10,"interval_ms":80,"fps":11.79,"fps_moving":0.00,"span_ms":763.0,"duplicate_frames":[1,2,3,4,5,6,7,8,9],"checksums":[7,7,7,7,7,7,7,7,7,7]}"#;
        let summary = host_capture_summary(multi, true);
        assert!(summary.contains("多帧抓取成功：1080×2220"), "{summary}");
        assert!(summary.contains("10/10 帧 · 11.79 fps"), "{summary}");
        assert!(summary.contains("画面变化 0.00 fps"), "{summary}");
        assert!(summary.contains("首帧 PNG 271000 字节"), "{summary}");
        assert!(summary.contains("重复帧 [1,2,3,4,5,6,7,8,9]"), "{summary}");
        assert!(host_capture_summary(multi, false).contains("缺失"));
        // WP10h（task-59）：带码流落盘字段的 avc 结果（含 encoded_bytes/nal_count/has_sps_pps）。
        let codec = r#"{"status":"ok","mode":"avc","codec":"c2.android.avc.encoder hw=false","width":1280,"height":1280,"target_bitrate":4000000,"encoded_frames":18,"key_frames":2,"total_bytes":300000,"kbps":800.0,"frames_per_sec":6.0,"encoded_path":"/data/user/0/com.sglink.android/files/host_encoded.h264","encoded_bytes":262144,"nal_count":22,"has_sps_pps":1}"#;
        let text = host_capture_summary(codec, false);
        assert!(
            text.contains("MediaCodec H.264 探针：18 帧 · 6.00 fps · 800 kbps"),
            "{text}"
        );
        assert!(text.contains("关键帧 2"), "{text}");
        assert!(text.contains("c2.android.avc.encoder"), "{text}");
        assert!(
            text.contains("码流 256.0 KB / 22 NAL / 18 帧 / SPS+PPS"),
            "{text}"
        );
        // 未开 save_stream（encoded_bytes=0）时不追加码流段。
        let no_stream = r#"{"status":"ok","mode":"avc","codec":"c2.android.avc.encoder hw=false","width":622,"height":1280,"target_bitrate":4000000,"encoded_frames":11,"key_frames":1,"total_bytes":120746,"kbps":321.0,"frames_per_sec":3.66,"encoded_path":"","encoded_bytes":0,"nal_count":0,"has_sps_pps":0}"#;
        let plain = host_capture_summary(no_stream, false);
        assert!(!plain.contains("码流"), "{plain}");
    }

    #[test]
    fn unit_clamps_and_maps_nan_to_zero() {
        assert_eq!(unit(0.5), 0.5);
        assert_eq!(unit(-0.2), 0.0);
        assert_eq!(unit(1.2), 1.0);
        assert_eq!(unit(f32::NAN), 0.0);
        assert_eq!(unit(f32::INFINITY), 0.0);
    }

    #[test]
    fn frame_to_pixels_uses_frame_dimensions() {
        let frame = DecodedFrame {
            yuv: YuvFrame {
                width: 2,
                height: 2,
                y: vec![235; 4],
                u: vec![128],
                v: vec![128],
            },
            width: 2,
            height: 2,
            keyframe: true,
            pts_ms: 0,
            codec: 1,
            payload_len: 0,
            sequence: 0,
        };
        let pixels = frame_to_pixels(&frame).expect("2x2 white frame");
        let image = Image::from_rgba8(pixels);
        let size = image.size();
        assert_eq!((size.width, size.height), (2, 2));
    }

    // ------------------------------------------------------------------
    // task-55（IME）宿主测试：无需 Android 的 Slint 组件级验证
    // ------------------------------------------------------------------
    #[test]
    fn live_or_bound_prefers_live_mirror_and_falls_back_to_bound() {
        use slint::SharedString;
        let s = |v: &str| SharedString::from(v);
        // 实时镜像优先（即使双向绑定属性仍是旧值 RUSTHOST1）。
        assert_eq!(live_or_bound(s("ABC234XYZ"), s("RUSTHOST1")), "ABC234XYZ");
        // 镜像为空（首帧 / 兼容旧 UI）退回绑定属性，并 trim。
        assert_eq!(live_or_bound(s(""), s("  ABC234  ")), "ABC234");
        // 两端都 trim；镜像为纯空白也按空串处理退回绑定。
        assert_eq!(live_or_bound(s("  ABC234  "), s("OLD")), "ABC234");
        // 都空 => 空（校验会报「当前为「」」）。
        assert_eq!(live_or_bound(s(""), s("  ")), "");
    }
}
