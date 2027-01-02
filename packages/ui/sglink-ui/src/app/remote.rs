// SPDX-License-Identifier: AGPL-3.0-or-later
//! 远程连接：ID 模式（flow + 四级回落）/ IP 模式（L1 局域网直连）的连接流程与远程页回调。

use crate::{MainWindow, MirrorWindow};
use sglink_ui::devices::{self, DeviceArchive};
use sglink_ui::link_service::LinkService;
use sglink_ui::remote_flow::{self, FlowPrefs, FlowSessionToken, PresenceHandle, RemoteFlowState};
use sglink_ui::remote_session::FlowInputChannel;
use sglink_ui::settings::{self, NetworkSettings};
use sglink_ui::{log_error, log_info, log_warn};
use slint::ComponentHandle as _;
use slint::Model as _;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::devices::{refresh_devices, refresh_lan_recent};
use super::session::run_controller_session;

/// 控制端 UI 句柄集合（`spawn_flow_connect` 的参数打包，避免参数过多）。
#[derive(Clone)]
pub(super) struct FlowUi {
    pub(super) window: slint::Weak<MainWindow>,
    pub(super) mirror: slint::Weak<MirrorWindow>,
    pub(super) input: FlowInputChannel,
}

/// 一次 ID 模式连接请求（[`spawn_flow_connect`] 的参数打包，避免参数过多）。
struct FlowConnectRequest {
    token: FlowSessionToken,
    server: String,
    local_device_id: String,
    remote_device_id: String,
    /// 对方 6 位连接码（D09=B；L2/L3/L4 建连后的 challenge-response）。
    connection_code: String,
    /// 设置 → 网络 的连接方式 + L2 P2P 超时。
    prefs: FlowPrefs,
    devices: DeviceArchive,
}

/// 「连接」动作的共享上下文：远程页「连接」按钮与「我的设备」列表的「连接」
/// 共用 [`connect_from_input`]（同一套校验 / ID 走 flow / IP 走 LAN 直连），避免两处
/// 行为漂移；`devices` 用于连接成功后写最近连接时间。
#[derive(Clone)]
pub(super) struct ConnectContext {
    pub(super) service: Arc<LinkService>,
    pub(super) remote_state: RemoteFlowState,
    pub(super) mirror: slint::Weak<MirrorWindow>,
    pub(super) flow_input: FlowInputChannel,
    pub(super) local_device_id: String,
    pub(super) devices: DeviceArchive,
    /// 当前生效的网络设置（`on_net_save` 写、连接时读；设置表单的草稿不直接参与连接）。
    pub(super) network_settings: Arc<Mutex<NetworkSettings>>,
    /// `settings.json` 的路径（仅观看 / LAN 端口 / 近期 IP 记录写回用）。
    pub(super) settings_path: PathBuf,
}
/// 在后台线程里跑一次 IP 模式连接（L1 局域网直连 9587/TCP + 6 位连接码握手）：
/// `sglink_flow::lan_connect(target, code, local_device_id, "SgLink 电脑")` →
/// 成功复用 [`run_controller_session`]（与 ID 模式同一套收帧/镜像/输入循环）。
struct LanConnectArgs {
    ui: FlowUi,
    state: RemoteFlowState,
    service: Arc<LinkService>,
    token: FlowSessionToken,
    target: String,
    code: String,
    local_device_id: String,
    devices: DeviceArchive,
    network_settings: Arc<Mutex<NetworkSettings>>,
    settings_path: PathBuf,
}

/// 注册远程页切换 Tab、连接按钮、近期连接、账号设备连接与被控端断开的回调。
pub(super) fn register_callbacks(
    window: &MainWindow,
    connect_context: ConnectContext,
    remote_state: RemoteFlowState,
    presence: PresenceHandle,
) {
    // 远程页：ID/IP 模式切换与连接（P1 先做校验与提示，真实会话在 P2 接远程控制）
    {
        let window_weak = window.as_weak();
        window.on_switch_remote_tab(move |mode| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_remote_tab(mode);
                ui.set_remote_connect_result(
                    if mode == 0 {
                        "ID 连接：输入 9 位设备 ID（字母或数字）"
                    } else {
                        "IP 连接：输入 对方IP:9587 与 6 位连接码"
                    }
                    .into(),
                );
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_connect_remote(move || {
            if let Some(ui) = window_weak.upgrade() {
                connect_from_input(&ui, &connect_context);
            }
        });
    }
    // 近期连接（ID / IP）与账号设备：都复用同一个 `connect_from_input`，
    // 先填入目标再走统一校验（缺 6 位连接码时提示补码，不伪造连接）。
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_recent_device_connect(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(card) = ui.get_recent_cards().row_data(row) else {
                return;
            };
            let id = card.device_id.to_string();
            let Some(device_id) = remote_flow::canonical_device_id(&id) else {
                ui.set_remote_connect_result(format!("记录里的设备 ID 无法用于连接：{id}").into());
                return;
            };
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_page(0);
            ui.set_remote_connect_result(
                format!(
                    "已填入近期设备 {device_id}（{}）；请输入对方当前连接码",
                    card.title
                )
                .into(),
            );
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_recent_ip_connect(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(card) = ui.get_ip_recent_cards().row_data(row) else {
                return;
            };
            let address = card.address.to_string();
            ui.set_remote_id_input(address.as_str().into());
            ui.set_remote_tab(1);
            ui.set_page(0);
            ui.set_remote_connect_result(
                format!("已填入近期地址 {address}；请输入对方当前连接码").into(),
            );
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_account_device_connect(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(device) = ui.get_account_devices().row_data(row) else {
                return;
            };
            let id = device.device_id.to_string();
            let Some(device_id) = remote_flow::canonical_device_id(&id) else {
                ui.set_account_devices_status(format!("账号设备 ID 无法用于连接：{id}").into());
                return;
            };
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_page(0);
            ui.set_remote_connect_result(
                format!(
                    "已填入账号设备 {}（{}）；请输入该设备的 6 位连接码",
                    device.name, device_id
                )
                .into(),
            );
            connect_from_input(&ui, &connect_context);
        });
    }
    // 被控端「断开被控」：置位当前被控会话的停止标志；run_presence 的 select 会结束
    // 该 HostSession（drop 掉 Connection → 对端看到连接关闭），随后回到等待下一次入站。
    {
        let remote_state = remote_state.clone();
        let window_weak = window.as_weak();
        window.on_host_disconnect(move || {
            if remote_state.request_host_disconnect() {
                log_info!("[被控] 用户点击「断开被控」");
                if let Some(ui) = window_weak.upgrade() {
                    ui.set_remote_connect_result("正在断开被控会话…".into());
                }
            }
        });
    }
    // 公网连接「启动 / 停止」：停止后不注册信令、不接受 ID 入站（局域网 / IP 直连不受影响）。
    {
        let window_weak = window.as_weak();
        let remote_state = remote_state.clone();
        window.on_toggle_public(move || {
            let next = !presence.is_enabled();
            presence.set_enabled(next);
            remote_state.set_presence_enabled(next);
            if next {
                log_info!("[信令] 用户点击「启动」公网连接");
            } else {
                log_info!("[信令] 用户点击「停止」公网连接（ID 连接不可用）");
            }
            if let Some(ui) = window_weak.upgrade() {
                ui.set_public_enabled(next);
                ui.set_public_online(false);
            }
        });
    }
}

/// 用当前输入框内容发起一次连接（远程页「连接」按钮与「我的设备 → 连接」共用）。
///
/// - ID 模式（`remote-tab == 0`）：校验 9 位 canonical 设备 ID、非本机、6 位连接码 →
///   `spawn_flow_connect`（新信令 + 四级回落）。
/// - IP 模式：校验 `IP:端口` 与 6 位连接码 → `spawn_lan_connect`（L1 局域网直连
///   9587/TCP + 连接码握手；不走旧 `LinkService::connect_direct`）。
///
/// 所有结果都写入 `remote_connect_result`；调用方负责先把设备 ID / tab 填好。
pub(super) fn connect_from_input(ui: &MainWindow, context: &ConnectContext) {
    let value = ui.get_remote_id_input().to_string().trim().to_string();
    if value.is_empty() {
        log_warn!("[远程] 连接被拒：设备 ID / IP 为空");
        ui.set_remote_connect_result("请输入设备 ID 或 IP 后再连接".into());
        return;
    }
    if ui.get_remote_tab() == 0 {
        // 设备 ID：去空白/连字符、转大写后必须恰好 9 位 [A-Z0-9]。
        let Some(remote_device_id) = remote_flow::canonical_device_id(&value) else {
            log_warn!("[远程] 连接被拒：设备 ID 需要 9 位字母或数字（输入「{value}」）");
            ui.set_remote_connect_result("设备 ID 需要 9 位字母或数字".into());
            return;
        };
        if remote_device_id == context.local_device_id {
            log_warn!("[远程] 连接被拒：不能连接本机设备 ID {remote_device_id}");
            ui.set_remote_connect_result("不能连接本机设备 ID".into());
            return;
        }
        // D09=B：设备 ID + 6 位连接码。连接码校验的握手接入在下一步（M0 安全基线）。
        let code = ui.get_remote_code_input().to_string().trim().to_string();
        if !sglink_ui::identity_store::is_valid_code(&code) {
            // 连接码本身绝不写日志（只记「缺失/格式不对」这个事实）。
            log_warn!("[远程] 连接被拒：6 位连接码未填写或格式不正确（目标 {remote_device_id}）");
            ui.set_remote_connect_result("请输入对方显示的 6 位连接码".into());
            return;
        }
        // ID 模式：新信令 + sglink-flow 回落；回落计划 / L2 超时来自「设置 → 网络」的
        // 运行时生效值（不是表单草稿）。LanOnly/P2pOnly/RelayOnly 见 FlowPrefs::connect_config。
        let current = context
            .network_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let server = current.server_address.clone();
        let prefs = FlowPrefs::from(&current);
        let token = context.remote_state.begin();
        log_info!(
            "[远程] 开始 ID 连接：{} → {remote_device_id}（服务器 {server}；连接方式 {}；回落 {}；P2P 超时 {} 秒）",
            context.local_device_id,
            current.connect_mode.label(),
            prefs.plan_label(),
            prefs.p2p_timeout_secs
        );
        ui.set_remote_connect_result(format!("正在连接 {remote_device_id} …").into());
        spawn_flow_connect(
            FlowUi {
                window: ui.as_weak(),
                mirror: context.mirror.clone(),
                input: context.flow_input.clone(),
            },
            context.remote_state.clone(),
            context.service.clone(),
            FlowConnectRequest {
                token,
                server,
                local_device_id: context.local_device_id.clone(),
                remote_device_id,
                connection_code: code,
                prefs,
                devices: context.devices.clone(),
            },
        );
        return;
    }
    if !value.contains(':') {
        log_warn!("[远程] 连接被拒：「{value}」不是「IP:端口」格式");
        ui.set_remote_connect_result("IP 连接需要「IP:端口」格式".into());
        return;
    }

    // IP 模式 = L1 局域网直连（9587/TCP，连接码握手）：对端是启动了 LAN 监听的
    // SgLink 电脑；连接码是对方 6 位连接码，必须填写（握手需要）。
    let code = ui.get_remote_code_input().to_string().trim().to_string();
    if !sglink_ui::identity_store::is_valid_code(&code) {
        log_warn!("[远程] 连接被拒：6 位连接码未填写或格式不正确（目标 {value}）");
        ui.set_remote_connect_result("请输入对方显示的 6 位连接码".into());
        return;
    }
    let token = context.remote_state.begin();
    log_info!(
        "[远程] 开始 IP 连接：{} → {value}（IP 模式 = L1 局域网直连 9587/TCP）",
        context.local_device_id
    );
    ui.set_remote_connect_result(format!("正在通过局域网连接 {value} …").into());
    spawn_lan_connect(LanConnectArgs {
        ui: FlowUi {
            window: ui.as_weak(),
            mirror: context.mirror.clone(),
            input: context.flow_input.clone(),
        },
        state: context.remote_state.clone(),
        service: context.service.clone(),
        token,
        target: value,
        code,
        local_device_id: context.local_device_id.clone(),
        devices: context.devices.clone(),
        network_settings: context.network_settings.clone(),
        settings_path: context.settings_path.clone(),
    });
}

/// 把远程连接的 UI 状态写回 Slint 事件循环线程（Slint 属性只能在 UI 线程写）。
/// 写入前再核对一次会话代号，避免已取消/被替换的旧会话迟到覆盖新会话。
pub(super) fn update_remote_ui(
    window: &slint::Weak<MainWindow>,
    state: &RemoteFlowState,
    token: &FlowSessionToken,
    connected: bool,
    transport: &str,
    result: &str,
) {
    let window = window.clone();
    let state = state.clone();
    let token = token.clone();
    let transport = transport.to_string();
    let result = result.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if !state.is_current(&token) {
            return;
        }
        if let Some(ui) = window.upgrade() {
            ui.set_connected(connected);
            ui.set_transport(transport.into());
            ui.set_remote_connect_result(result.into());
        }
    });
}

/// 在后台线程里跑一次 ID 模式连接（`sglink-flow` 新信令 + 四级回落）：
/// 建连 → 更新 UI → [`run_controller_session`]（与 IP 模式的 LAN 直连共用）。
fn spawn_flow_connect(
    ui: FlowUi,
    state: RemoteFlowState,
    service: Arc<LinkService>,
    request: FlowConnectRequest,
) {
    let FlowConnectRequest {
        token,
        server,
        local_device_id,
        remote_device_id,
        connection_code,
        prefs,
        devices,
    } = request;
    let state_for_error = state.clone();
    let token_for_error = token.clone();
    let window_for_error = ui.window.clone();
    let service_for_error = service.clone();
    // 线程创建失败时闭包已被丢弃，日志要用预先克隆的目标 ID。
    let remote_id_for_error = remote_device_id.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("sglink-flow-{remote_device_id}"))
        .spawn(move || {
            let FlowUi {
                window,
                mirror,
                input,
            } = ui;
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let text = format!("连接失败：无法创建异步运行时（{error}）");
                    log_error!("[远程] {text}（目标 {remote_device_id}）");
                    service.log(format!("[远程] {text}"));
                    if state.mark_disconnected(&token) {
                        update_remote_ui(&window, &state, &token, false, "未连接", &text);
                    }
                    return;
                }
            };
            runtime.block_on(async move {
                // 观测：只用于日志的建连耗时（不参与任何连接决策）。
                let connect_started = Instant::now();
                let outcome = tokio::select! {
                    result = remote_flow::connect_flow_with(
                        &server,
                        &local_device_id,
                        &remote_device_id,
                        &connection_code,
                        &prefs,
                    ) => Some(result),
                    _ = remote_flow::wait_cancelled(token.cancel_flag()) => None,
                };
                let flow = match outcome {
                    // 已被新的连接请求 / IP 模式取消：旧会话不能覆盖新会话的 UI。
                    None => return,
                    Some(Err(error)) => {
                        let text = remote_flow::format_connect_failure(&error);
                        // 每级失败原因都在 `text` 里（L1…L4 逐级的 detail）。
                        log_error!(
                            "[远程] 连接失败（目标 {remote_device_id}，本机 {local_device_id}）：{text}"
                        );
                        service.log(format!("[远程] {text}"));
                        if state.mark_disconnected(&token) {
                            update_remote_ui(&window, &state, &token, false, "未连接", &text);
                        }
                        return;
                    }
                    Some(Ok(flow)) => flow,
                };

                let remote_flow::FlowConnection {
                    mut client,
                    connection,
                    message,
                    report_detail,
                } = flow;
                let transport = connection.transport_label();
                if state.mark_connected(&token, transport) {
                    log_info!(
                        "[远程] 连接成功：目标 {remote_device_id}，{message}，建连耗时 {} ms；各级：{report_detail}",
                        connect_started.elapsed().as_millis()
                    );
                    service.log(format!("[远程] {message}"));
                    update_remote_ui(&window, &state, &token, true, transport, &message);
                    // 连接成功 → 写「我的设备」最近连接时间并刷新列表
                    // （设备不在档案里时 store 自动补一条 name = 设备 ID 的最小记录）。
                    match devices.record_connection(&remote_device_id, devices::current_unix()) {
                        Ok(()) => {
                            let archive_for_ui = devices.clone();
                            let window_for_devices = window.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = window_for_devices.upgrade() {
                                    refresh_devices(&ui, &archive_for_ui);
                                }
                            });
                        }
                        Err(error) => {
                            log_warn!("[设备] {error}");
                            service.log(format!("[设备] {error}"));
                        }
                    }
                } else {
                    // 建连成功但会话已被取消：立即关闭，避免泄漏。
                    log_info!("[远程] 建连成功但会话已被取消，立即关闭（目标 {remote_device_id}）");
                    let mut connection = connection;
                    let _ = connection.close().await;
                    let _ = client.close().await;
                    return;
                }

                let device_name = remote_flow::display_device_id(&remote_device_id);
                run_controller_session(
                    FlowUi {
                        window,
                        mirror,
                        input,
                    },
                    state,
                    service,
                    token,
                    connection,
                    Some(client),
                    device_name,
                )
                .await;
            });
        });
    if let Err(error) = spawned {
        // 线程创建失败极少见；此时闭包已被丢弃，用预先克隆的句柄回退为「未连接」。
        let text = format!("连接失败：无法启动后台线程（{error}）");
        log_error!("[远程] {text}（目标 {remote_id_for_error}）");
        service_for_error.log(format!("[远程] {text}"));
        if state_for_error.mark_disconnected(&token_for_error) {
            update_remote_ui(
                &window_for_error,
                &state_for_error,
                &token_for_error,
                false,
                "未连接",
                &text,
            );
        }
    }
}
fn spawn_lan_connect(args: LanConnectArgs) {
    let LanConnectArgs {
        ui,
        state,
        service,
        token,
        target,
        code,
        local_device_id,
        devices,
        network_settings,
        settings_path,
    } = args;
    let state_for_error = state.clone();
    let token_for_error = token.clone();
    let window_for_error = ui.window.clone();
    let service_for_error = service.clone();
    // 线程创建失败时闭包已被丢弃，日志要用预先克隆的目标地址。
    let target_for_error = target.clone();
    log_info!(
        "[LAN] 开始 L1 局域网直连：{local_device_id} → {target}（9587/TCP + 6 位连接码握手）"
    );
    let spawned = std::thread::Builder::new()
        .name(format!("sglink-lan-{target}"))
        .spawn(move || {
            let FlowUi {
                window,
                mirror,
                input,
            } = ui;
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let text = format!("局域网连接失败：无法创建异步运行时（{error}）");
                    log_error!("[LAN] {text}（目标 {target}）");
                    service.log(format!("[LAN] {text}"));
                    if state.mark_disconnected(&token) {
                        update_remote_ui(&window, &state, &token, false, "未连接", &text);
                    }
                    return;
                }
            };
            runtime.block_on(async move {
                // 观测：只用于日志的建连耗时（不参与任何连接决策）。
                let connect_started = Instant::now();
                let outcome = tokio::select! {
                    result = sglink_flow::lan_connect(
                        &target,
                        &code,
                        &local_device_id,
                        remote_flow::LAN_DEVICE_NAME,
                    ) => Some(result),
                    _ = remote_flow::wait_cancelled(token.cancel_flag()) => None,
                };
                let connection = match outcome {
                    // 已被新的连接请求取消：旧会话不能覆盖新会话的 UI。
                    None => return,
                    Some(Err(error)) => {
                        let text = remote_flow::format_lan_failure(&error);
                        log_error!("[LAN] 连接失败：目标 {target}，{text}");
                        service.log(format!("[LAN] {text}（{target}）"));
                        if state.mark_disconnected(&token) {
                            update_remote_ui(&window, &state, &token, false, "未连接", &text);
                        }
                        return;
                    }
                    Some(Ok(connection)) => connection,
                };
                let transport = connection.transport_label();
                let message = remote_flow::format_lan_success(transport, &target);
                if state.mark_connected(&token, transport) {
                    log_info!(
                        "[LAN] 连接成功：目标 {target}，{message}，建连耗时 {} ms",
                        connect_started.elapsed().as_millis()
                    );
                    service.log(format!("[LAN] {message}"));
                    update_remote_ui(&window, &state, &token, true, transport, &message);
                    // 记录真实历史：IP 连接地址（settings.json 的 recent_lan）+
                    // 设备档案最近连接（LAN 握手 Hello 带对端 ID，可在「我的设备」看到）。
                    let peer_id = connection
                        .as_lan()
                        .map(|lan| lan.peer_id().to_string())
                        .filter(|peer| !peer.is_empty());
                    let now = devices::current_unix();
                    let mut history = network_settings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    settings::record_recent_lan(&mut history.recent_lan, &target, now);
                    match history.save(&settings_path) {
                        Ok(()) => {
                            *network_settings
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                history.clone();
                        }
                        Err(error) => log_warn!("[LAN] 记录近期 IP 失败：{error}"),
                    }
                    if let Some(peer) = peer_id.as_deref()
                        && let Err(error) = devices.record_connection(peer, now)
                    {
                        log_warn!("[LAN] {error}");
                    }
                    {
                        let window_for_history = window.clone();
                        let archive_for_history = devices.clone();
                        let settings_for_history = history.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = window_for_history.upgrade() {
                                refresh_devices(&ui, &archive_for_history);
                                refresh_lan_recent(&ui, &settings_for_history);
                            }
                        });
                    }
                } else {
                    // 建连成功但会话已被取消：立即关闭，避免泄漏。
                    log_info!("[LAN] 建连成功但会话已被取消，立即关闭（目标 {target}）");
                    let mut connection = connection;
                    let _ = connection.close().await;
                    return;
                }
                // 镜像窗口显示对端握手 Hello 里的名字（缺省回退到输入的地址）。
                let device_name = connection
                    .as_lan()
                    .map(|lan| lan.peer_name().to_string())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| target.clone());
                run_controller_session(
                    FlowUi {
                        window,
                        mirror,
                        input,
                    },
                    state,
                    service,
                    token,
                    connection,
                    None,
                    device_name,
                )
                .await;
            });
        });
    if let Err(error) = spawned {
        let text = format!("局域网连接失败：无法启动后台线程（{error}）");
        log_error!("[LAN] {text}（目标 {target_for_error}）");
        service_for_error.log(format!("[LAN] {text}"));
        if state_for_error.mark_disconnected(&token_for_error) {
            update_remote_ui(
                &window_for_error,
                &state_for_error,
                &token_for_error,
                false,
                "未连接",
                &text,
            );
        }
    }
}
