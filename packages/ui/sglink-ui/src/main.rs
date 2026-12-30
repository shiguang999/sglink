// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面（Rust + Slint）：设备首页 / 互联页。
//!
//! 设计稿见 docs/design/mockups/。本程序目前是 P1 骨架：
//! - 显示真实设备 ID（sglink-identity）
//! - 「启动互联」按钮驱动 sglink-interconnect 的监听状态（P1 只做状态展示）
//! - 「远程 → ID 连接」走 `sglink-flow`（`/ws` 信令 + 四级回落）；IP 连接走
//!   `sglink-flow` 的 L1 局域网直连（9587/TCP + 6 位连接码握手），与被控端的
//!   `LanListener` 配对；两者成功后共用同一套 `ControllerSession` 收帧/输入循环
//! - 后续接 QUIC/回环链路、镜像窗口

// Slint 生成代码不实现 Debug；workspace 的 missing_debug_implementations 会让 -D warnings 失败
#![allow(missing_debug_implementations)]

slint::include_modules!();

use sglink_flow::{Connection, FlowClient};
use sglink_stream::{ControllerSession, StreamError};
use sglink_ui::account;
use sglink_ui::devices::{self, DeviceArchive};
use sglink_ui::frame;
use sglink_ui::identity_store;
use sglink_ui::lan_ifaces;
use sglink_ui::link_service::{LinkService, local_lan_ip};
use sglink_ui::logging;
use sglink_ui::remote_flow::{self, FlowPrefs, FlowSessionToken, RemoteFlowState};
use sglink_ui::remote_session::FlowInputChannel;
use sglink_ui::settings::{self, ConnectMode, NetworkSettings};
use sglink_ui::video;
use sglink_ui::{log_error, log_info, log_warn};
use slint::Model as _;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 生效的信令服务器地址：
/// - `SGLINK_SERVER_ADDRESS`（调试/测试覆盖，非空时优先）；
/// - 否则用「设置 → 网络」保存的 `settings.json`（默认 `api.sglink.jdouzi.net:9585`）。
fn effective_server_address(saved: &NetworkSettings) -> String {
    std::env::var("SGLINK_SERVER_ADDRESS")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| saved.server_address.clone())
}

/// 控制端 UI 句柄集合（`spawn_flow_connect` 的参数打包，避免参数过多）。
#[derive(Clone)]
struct FlowUi {
    window: slint::Weak<MainWindow>,
    mirror: slint::Weak<MirrorWindow>,
    input: FlowInputChannel,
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
struct ConnectContext {
    service: Arc<LinkService>,
    remote_state: RemoteFlowState,
    mirror: slint::Weak<MirrorWindow>,
    flow_input: FlowInputChannel,
    local_device_id: String,
    devices: DeviceArchive,
    /// 当前生效的网络设置（`on_net_save` 写、连接时读；设置表单的草稿不直接参与连接）。
    network_settings: Arc<Mutex<NetworkSettings>>,
    /// `settings.json` 的路径（仅观看 / LAN 端口 / 近期 IP 记录写回用）。
    settings_path: PathBuf,
}

/// 账号登录/注册/设备列表的共享上下文（全部 HTTP 在后台线程里做，结果回 UI 线程）。
#[derive(Clone)]
struct AccountContext {
    window: slint::Weak<MainWindow>,
    /// 当前本地会话（`None` = 未登录）。
    state: Arc<Mutex<Option<account::StoredAccount>>>,
    /// `<config_dir>/account.json` 的路径。
    path: PathBuf,
    local_device_id: String,
    local_device_name: String,
    network_settings: Arc<Mutex<NetworkSettings>>,
    /// 同一时刻只跑一个账号请求（登录 / 同步设备）。
    busy: Arc<AtomicBool>,
}

fn main() -> Result<(), slint::PlatformError> {
    // 文件日志（安装目录 `logs/`），供用户安装后实机验证时把日志目录发回。
    // 放在最前面：身份/配置读取失败等最早期的信息也要落到文件里。
    logging::init();
    // 设备身份：首次启动随机生成并持久化（~/.config/sglink）；不再是固定种子。
    let config_dir = sglink_ui::identity_store::config_dir();
    // 设置 → 网络（settings.json，与身份/连接码同目录）。文件缺失 = 默认值；
    // 损坏 / 非法字段由 NetworkSettings::load 记 warn 并回退默认值（合法字段保留）。
    let network_settings_path = settings::settings_path(&config_dir);
    let saved_network = NetworkSettings::load(&network_settings_path);
    let startup_server = effective_server_address(&saved_network);
    log_info!(
        "[设置] 已加载网络设置：{}（服务器 {}；连接方式 {}；P2P 超时 {} 秒）",
        network_settings_path.display(),
        saved_network.server_address,
        saved_network.connect_mode.label(),
        saved_network.p2p_timeout_secs
    );
    if startup_server != saved_network.server_address {
        log_info!(
            "[设置] SGLINK_SERVER_ADDRESS 覆盖信令服务器：{startup_server}（settings.json 里是 {}）",
            saved_network.server_address
        );
    }
    // 运行时生效值：服务器用（可能被环境变量覆盖的）启动值，连接方式 / P2P 超时用已保存值。
    // on_net_save 成功后写这里 + window.relay-address；连接时读这里（表单草稿不参与连接）。
    let network_settings = Arc::new(Mutex::new(NetworkSettings {
        server_address: startup_server.clone(),
        ..saved_network
    }));
    let key = match sglink_ui::identity_store::load_or_create_key(&config_dir) {
        Ok(key) => {
            log_info!(
                "[身份] 已加载设备身份：{}",
                config_dir.join("identity.key").display()
            );
            key
        }
        Err(error) => {
            log_warn!("[identity] 读取设备身份失败（{error}），本次使用临时身份");
            sglink_identity::DeviceKey::generate()
        }
    };
    let id_hex = key.device_id().to_hex();
    let short_id = format!(
        "{} {} {}",
        id_hex[0..3].to_uppercase(),
        id_hex[3..6].to_uppercase(),
        id_hex[6..9].to_uppercase()
    );
    // 新信令/flow 使用的 canonical device ID：9 位大写字母数字、无空格（`BD93603B6`）。
    // 显示仍用带空格的 short_id；旧 link_service 仍使用完整 id_hex，
    // flow（ID 模式）与 L1 局域网直连（IP 模式）使用 canonical device ID。
    let local_device_id = short_id.replace(' ', "");
    debug_assert_eq!(
        remote_flow::canonical_device_id(&local_device_id).as_deref(),
        Some(local_device_id.as_str())
    );

    // startup 日志（版本 / OS / 日志文件 / 配置目录 / canonical 设备 ID），
    // 用户报问题时可据此定位「哪台设备、哪次启动、日志写到了哪里」。
    log_info!(
        "启动 sglink-ui {}（{} {}）；设备 ID：{local_device_id}；配置目录：{}；日志：{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        config_dir.display(),
        logging::log_target_label()
    );

    let access_code = match sglink_ui::identity_store::load_or_create_code(&config_dir) {
        Ok(code) => {
            // 连接码本身绝不写日志（只记「读取成功」这个事实）。
            log_info!(
                "[身份] 已加载连接码：{}（值不写日志）",
                config_dir.join("access.code").display()
            );
            code
        }
        Err(error) => {
            log_warn!("[identity] 读取连接码失败（{error}），本次使用临时连接码");
            sglink_ui::identity_store::random_code()
        }
    };
    // 临时密码：每次启动换新（`access.temp`），与固定密码相互独立；界面上可点「刷新」再换。
    let temp_code = match identity_store::regenerate_temp_code(&config_dir) {
        Ok(code) => {
            log_info!(
                "[身份] 已生成临时密码：{}（值不写日志）",
                config_dir.join("access.temp").display()
            );
            code
        }
        Err(error) => {
            log_warn!("[身份] 生成临时密码失败（{error}），本次使用内存中的临时码");
            identity_store::random_code()
        }
    };

    // 「我的设备」本机档案：与 identity 同配置目录的 devices.json（支持
    // SGLINK_CONFIG_DIR）。只读加载：文件不存在 = 空档案（页面空态）；
    // 损坏 / 未来版本不覆盖原文件，空态里显示原因。
    let device_archive = DeviceArchive::load_default();
    if let Some(error) = device_archive.load_error() {
        log_warn!(
            "[devices] 读取设备档案失败（{}）：{error}；保留原文件，本次不写入",
            device_archive.path().display()
        );
    }

    let window = MainWindow::new()?;
    window.set_local_id(short_id.as_str().into());
    window.set_local_password(access_code.as_str().into());
    window.set_local_temp_password(temp_code.as_str().into());
    // 设置页显示日志目录（用户反馈问题时按此路径打包日志）。
    window.set_log_dir(logging::log_dir_label().into());
    // 本机 IP 列表：真实枚举所有 IPv4 网卡（多个网卡都显示，不只是默认路由那一个）。
    // 监听地址来自 settings.json：空 = 所有网卡（0.0.0.0），否则绑定到选中的网卡 IP。
    let startup_settings = network_settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let interfaces = lan_ifaces::lan_interfaces();
    let lan_ifaces_model: Vec<LanIface> = interfaces
        .iter()
        .map(|item| LanIface {
            name: item.name.as_str().into(),
            ip: item.ip.as_str().into(),
        })
        .collect();
    window.set_lan_interfaces(std::rc::Rc::new(slint::VecModel::from(lan_ifaces_model)).into());
    window.set_lan_selected_ip(startup_settings.lan_listen_ip.as_str().into());
    window.set_lan_port_input(startup_settings.lan_port.to_string().into());
    window.set_only_view(startup_settings.only_view);
    // IP 页「本机地址」：选中的监听 IP（空则取第一个可用网卡）+ 监听端口。
    let display_lan_ip = if startup_settings.lan_listen_ip.is_empty() {
        interfaces
            .first()
            .map(|item| item.ip.clone())
            .unwrap_or_else(local_lan_ip)
    } else {
        startup_settings.lan_listen_ip.clone()
    };
    window.set_local_address(format!("{display_lan_ip}:{}", startup_settings.lan_port).into());
    // 真实档案 → 「我的设备」模型（默认 全部 + 空搜索）。
    refresh_devices(&window, &device_archive);
    // IP 连接页的真实近期地址（空 = 空态）。
    refresh_lan_recent(&window, &startup_settings);

    // 旧的 LinkService（互联页 19222 / 聊天）与 flow 连接状态：提前创建，让
    // 「重新生成连接码」也能同步到 L1 LAN 监听器（见下）。
    let service = Arc::new(LinkService::new());
    // ID 模式的 flow 连接状态：定时刷新用它覆盖 LinkService 的 connected/transport，
    // 否则旧的 LinkService 快照会把 flow 连接状态每 400ms 覆盖回「未连接」。
    let remote_state = RemoteFlowState::new();
    // 输入通道：仅观看状态先按 settings 初始化（会话建立前就生效）。
    let flow_input = FlowInputChannel::new();
    flow_input.set_only_view(startup_settings.only_view);
    // 被控端 L1 局域网监听（9587/TCP）：用本机连接码做握手，accept 后跑 HostSession。
    // 与 ID 信令 `spawn_presence` 是两个独立线程/循环，可并存；绑定失败只记日志并重试。
    let lan_listener = {
        let log_service = service.clone();
        remote_flow::spawn_lan_listener(
            access_code.clone(),
            remote_flow::lan_listen_addr(
                &startup_settings.lan_listen_ip,
                startup_settings.lan_port,
            ),
            local_device_id.clone(),
            remote_state.clone(),
            move |text| {
                // 观测：被控端 LAN 监听 / 入站会话同时写文件日志（消息里没有连接码）。
                log_info!("{text}");
                log_service.log(text);
            },
        )
    };

    // 启动即用新 `/ws` 信令 `register(device_id)` 保持设备在线（取代旧 HTTP 目录注册；
    // 旧的 register_to_server / spawn_registration_keepalive 走 sglink-relay 协议，
    // 与新 Rust 服务器不兼容，已不再调用）。断线后由后台线程自动重连。
    // 被控端认证接受「固定密码」或「临时密码」（L2/L3/L4；L1 仍只认固定密码）。
    let presence = {
        let log_service = service.clone();
        log_info!("[信令] 启动在线保活与入站接入：{startup_server}（设备 ID {local_device_id}）");
        remote_flow::spawn_presence(
            startup_server.clone(),
            local_device_id.clone(),
            access_code.clone(),
            temp_code.clone(),
            startup_settings.lan_port,
            remote_state.clone(),
            move |text| {
                // 观测：在线注册 / 入站接受 / 被控会话同时写文件日志（消息里没有连接码）。
                log_info!("{text}");
                log_service.log(text);
            },
        )
    };

    // 远程页：重新生成连接码（F01：固定可改、随机生成）
    {
        let window_weak = window.as_weak();
        let config_dir = config_dir.clone();
        let lan_listener = lan_listener.clone();
        let presence = presence.clone();
        window.on_regenerate_code(move || {
            match sglink_ui::identity_store::regenerate_code(&config_dir) {
                Ok(code) => {
                    // 被控端 LAN 监听用同一个连接码握手：重新生成后立即换码并重绑监听。
                    lan_listener.update_code(&code);
                    // 信令入站认证（L2/L3/L4）的固定码同步更新（presence 立即重连）。
                    presence.update_code(&code);
                    if let Some(ui) = window_weak.upgrade() {
                        ui.set_local_password(code.as_str().into());
                        ui.set_copy_notice("已生成新的固定密码（旧固定密码立即失效）".into());
                    }
                }
                Err(error) => {
                    if let Some(ui) = window_weak.upgrade() {
                        ui.set_copy_notice(format!("生成固定密码失败：{error}").into());
                    }
                }
            }
        });
    }

    // 远程页 v2：临时密码刷新 / 剪贴板复制（本机 ID、当前显示的密码）。
    {
        let window_weak = window.as_weak();
        let config_dir = config_dir.clone();
        let presence = presence.clone();
        window.on_refresh_temp_code(move || {
            match identity_store::regenerate_temp_code(&config_dir) {
                Ok(code) => {
                    // 被控端流认证的临时码同步更新（presence 立即重连）。
                    presence.update_temp_code(&code);
                    if let Some(ui) = window_weak.upgrade() {
                        ui.set_local_temp_password(code.as_str().into());
                        ui.set_copy_notice("已生成新的临时密码（旧临时密码立即失效）".into());
                    }
                }
                Err(error) => {
                    if let Some(ui) = window_weak.upgrade() {
                        ui.set_copy_notice(format!("生成临时密码失败：{error}").into());
                    }
                }
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let local_id = short_id.clone();
        window.on_copy_local_id(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            match copy_to_clipboard(&local_id) {
                Ok(()) => ui.set_copy_notice("已复制本机 ID".into()),
                Err(error) => ui.set_copy_notice(format!("复制失败：{error}").into()),
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_copy_local_address(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let address = ui.get_local_address().to_string();
            match copy_to_clipboard(&address) {
                Ok(()) => ui.set_copy_notice(format!("已复制本机地址 {address}").into()),
                Err(error) => ui.set_copy_notice(format!("复制失败：{error}").into()),
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_copy_password(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            // password-kind：0 = 固定密码，1 = 临时密码（与界面下拉一致）。
            let (label, value) = if ui.get_password_kind() == 1 {
                ("临时密码", ui.get_local_temp_password().to_string())
            } else {
                ("固定密码", ui.get_local_password().to_string())
            };
            match copy_to_clipboard(&value) {
                Ok(()) => ui.set_copy_notice(format!("已复制{label}").into()),
                Err(error) => ui.set_copy_notice(format!("复制失败：{error}").into()),
            }
        });
    }

    // 自定义固定密码（弹层输入 → 校验 → 持久化 access.code → 同步 LAN / 信令认证）。
    {
        let window_weak = window.as_weak();
        window.on_open_code_edit(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_code_edit_draft(ui.get_local_password());
                ui.set_code_edit_error("".into());
                ui.set_code_edit_open(true);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_code_edit_cancel(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_code_edit_open(false);
                ui.set_code_edit_error("".into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let config_dir = config_dir.clone();
        let lan_listener = lan_listener.clone();
        let presence = presence.clone();
        window.on_code_edit_submit(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            match identity_store::set_fixed_code(&config_dir, &ui.get_code_edit_draft()) {
                Ok(code) => {
                    lan_listener.update_code(&code);
                    presence.update_code(&code);
                    ui.set_local_password(code.as_str().into());
                    ui.set_code_edit_open(false);
                    ui.set_code_edit_error("".into());
                    ui.set_copy_notice("已保存固定密码（本机显示之外的地方需同步新密码）".into());
                    log_info!("[身份] 固定密码已由用户自定义（值不写日志）");
                }
                Err(error) => {
                    ui.set_code_edit_error(error.into());
                }
            }
        });
    }

    // 「仅观看」：开关状态写回 settings.json 并立即作用于控制端输入通道。
    {
        let window_weak = window.as_weak();
        let network_settings = network_settings.clone();
        let settings_path = network_settings_path.clone();
        let flow_input = flow_input.clone();
        window.on_only_view_changed(move |only_view| {
            flow_input.set_only_view(only_view);
            let mut candidate = network_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            candidate.only_view = only_view;
            let result = candidate.save(&settings_path);
            if result.is_ok() {
                *network_settings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = candidate;
            }
            if let Some(ui) = window_weak.upgrade() {
                ui.set_only_view(only_view);
                match result {
                    Ok(()) => ui.set_copy_notice(
                        if only_view {
                            "仅观看已开启：不发送鼠标 / 键盘输入（画面照常传输）"
                        } else {
                            "仅观看已关闭：恢复发送鼠标 / 键盘输入"
                        }
                        .into(),
                    ),
                    Err(error) => {
                        ui.set_copy_notice(format!("仅观看已生效，但保存设置失败：{error}").into())
                    }
                }
            }
        });
    }

    // IP 连接页：多网卡「切换 IP」与「修改端口」（持久化到 settings.json 并重绑 LAN 监听）。
    {
        let window_weak = window.as_weak();
        let network_settings = network_settings.clone();
        let settings_path = network_settings_path.clone();
        let lan_listener = lan_listener.clone();
        let interfaces_for_ui = interfaces.clone();
        window.on_lan_select_ip(move |raw_ip| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let ip = raw_ip.trim().to_string();
            let ip = if ip == "-" { String::new() } else { ip };
            match settings::validate_lan_listen_ip(&ip) {
                Ok(ip) => {
                    let mut candidate = network_settings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    candidate.lan_listen_ip = ip.clone();
                    match candidate.save(&settings_path) {
                        Ok(()) => {
                            *network_settings
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                candidate.clone();
                            lan_listener.update_listen(&remote_flow::lan_listen_addr(
                                &candidate.lan_listen_ip,
                                candidate.lan_port,
                            ));
                            let display_ip = if ip.is_empty() {
                                interfaces_for_ui
                                    .first()
                                    .map(|item| item.ip.clone())
                                    .unwrap_or_else(local_lan_ip)
                            } else {
                                ip.clone()
                            };
                            ui.set_lan_selected_ip(ip.as_str().into());
                            ui.set_local_address(
                                format!("{display_ip}:{}", candidate.lan_port).into(),
                            );
                            ui.set_lan_save_result(
                                if ip.is_empty() {
                                    format!(
                                        "已切换：监听所有网卡（0.0.0.0:{}）",
                                        candidate.lan_port
                                    )
                                } else {
                                    format!("已切换：仅监听 {ip}:{}", candidate.lan_port)
                                }
                                .into(),
                            );
                        }
                        Err(error) => {
                            ui.set_lan_save_result(format!("切换监听 IP 失败：{error}").into());
                        }
                    }
                }
                Err(error) => ui.set_lan_save_result(format!("切换监听 IP 被拒：{error}").into()),
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let network_settings = network_settings.clone();
        let settings_path = network_settings_path.clone();
        let lan_listener = lan_listener.clone();
        let presence = presence.clone();
        let interfaces_for_ui = interfaces.clone();
        window.on_lan_apply_port(move |raw_port| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let port = match settings::parse_lan_port_input(&raw_port) {
                Ok(port) => port,
                Err(error) => {
                    ui.set_lan_save_result(format!("端口未保存：{error}").into());
                    return;
                }
            };
            let mut candidate = network_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            candidate.lan_port = port;
            match candidate.save(&settings_path) {
                Ok(()) => {
                    *network_settings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = candidate.clone();
                    lan_listener.update_listen(&remote_flow::lan_listen_addr(
                        &candidate.lan_listen_ip,
                        candidate.lan_port,
                    ));
                    // 信令入站通告的 lan_candidate 端口也要同步（否则对端 L1 会拨 9587）。
                    presence.update_lan_port(candidate.lan_port);
                    let display_ip = if candidate.lan_listen_ip.is_empty() {
                        interfaces_for_ui
                            .first()
                            .map(|item| item.ip.clone())
                            .unwrap_or_else(local_lan_ip)
                    } else {
                        candidate.lan_listen_ip.clone()
                    };
                    ui.set_lan_port_input(port.to_string().into());
                    ui.set_local_address(format!("{display_ip}:{port}").into());
                    ui.set_lan_save_result(
                        format!("端口已保存：{port}（LAN 监听已重绑，接入方填 对方IP:{port}）")
                            .into(),
                    );
                    log_info!(
                        "[LAN] 监听端口已改为 {port}（{}），信令 lan_candidate 同步更新",
                        remote_flow::lan_listen_addr(&candidate.lan_listen_ip, port)
                    );
                }
                Err(error) => {
                    ui.set_lan_save_result(format!("保存端口失败：{error}").into());
                }
            }
        });
    }

    // 设置 → 网络 的「保存 / 取消」。
    // 保存：校验（服务器地址复用 sglink-link 的解析器；P2P 超时 1..=120）→
    // settings.json 原子写 → 更新运行时设置 + relay-address（新的 ID 连接立即生效）。
    {
        let window_weak = window.as_weak();
        let network_settings = network_settings.clone();
        let settings_path = network_settings_path.clone();
        window.on_net_save(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let fail = |ui: &MainWindow, message: String| {
                log_warn!("[设置] 保存网络设置被拒：{message}");
                ui.set_net_save_ok(false);
                ui.set_net_save_result(format!("未保存：{message}").into());
            };
            let server = match settings::validate_server_address(&ui.get_net_server_address()) {
                Ok(server) => server,
                Err(error) => {
                    fail(&ui, error);
                    return;
                }
            };
            let timeout = match settings::parse_p2p_timeout_input(&ui.get_net_p2p_timeout_secs()) {
                Ok(secs) => secs,
                Err(error) => {
                    fail(&ui, error);
                    return;
                }
            };
            let Some(connect_mode) = ConnectMode::from_index(ui.get_net_connect_mode()) else {
                fail(&ui, "连接方式无效（应为 4 档之一）".to_string());
                return;
            };
            // 保留其它字段（仅观看 / LAN 端口 / 监听 IP / 近期 IP 记录），只改网络表单三项。
            let mut candidate = network_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            candidate.server_address = server.clone();
            candidate.connect_mode = connect_mode;
            candidate.p2p_timeout_secs = timeout;
            match candidate.save(&settings_path) {
                Ok(()) => {
                    *network_settings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = candidate;
                    ui.set_relay_address(server.as_str().into());
                    ui.set_net_server_address(server.as_str().into());
                    ui.set_net_p2p_timeout_secs(timeout.to_string().into());
                    ui.set_net_mode_open(false);
                    ui.set_net_save_ok(true);
                    ui.set_net_save_result("已保存 · 新的 ID 连接立即生效".into());
                    log_info!(
                        "[设置] 已保存网络设置：{}（服务器 {server}；连接方式 {}；P2P 超时 {timeout} 秒）",
                        settings_path.display(),
                        connect_mode.label()
                    );
                }
                Err(error) => {
                    log_warn!(
                        "[设置] 保存网络设置失败（{}）：{error}",
                        settings_path.display()
                    );
                    ui.set_net_save_ok(false);
                    ui.set_net_save_result(format!("保存失败：{error}").into());
                }
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let network_settings = network_settings.clone();
        window.on_net_cancel(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let saved = network_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            ui.set_net_server_address(saved.server_address.as_str().into());
            ui.set_net_connect_mode(saved.connect_mode.index());
            ui.set_net_p2p_timeout_secs(saved.p2p_timeout_secs.to_string().into());
            ui.set_net_mode_open(false);
            ui.set_net_save_ok(true);
            ui.set_net_save_result("已恢复已保存的设置".into());
        });
    }

    // 互联页：Tab 切换 + 概览卡片排序/隐藏（P2，顺序先存内存，P3 落配置文件）
    let order = std::rc::Rc::new(std::cell::RefCell::new((0..6).collect::<Vec<i32>>()));
    let hidden = std::rc::Rc::new(std::cell::RefCell::new(vec![false; 6]));
    {
        let window_weak = window.as_weak();
        window.on_ic_switch_tab(move |tab| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_ic_tab(tab);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_overview_toggle_edit(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_overview_edit(!ui.get_overview_edit());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let order = order.clone();
        window.on_card_move(move |index, delta| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let mut order = order.borrow_mut();
            let Some(position) = order.iter().position(|value| *value == index) else {
                return;
            };
            let target = position as i32 + delta;
            if target < 0 || target as usize >= order.len() {
                return;
            }
            order.swap(position, target as usize);
            ui.set_card_order(std::rc::Rc::new(slint::VecModel::from(order.clone())).into());
        });
    }
    {
        let window_weak = window.as_weak();
        let hidden = hidden.clone();
        window.on_card_hide(move |index| {
            if let Some(ui) = window_weak.upgrade() {
                let mut flags = hidden.borrow_mut();
                if let Some(slot) = flags.get_mut(index as usize) {
                    *slot = true;
                }
                ui.set_card_hidden(std::rc::Rc::new(slint::VecModel::from(flags.clone())).into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let hidden = hidden.clone();
        window.on_card_restore(move |index| {
            if let Some(ui) = window_weak.upgrade() {
                let mut flags = hidden.borrow_mut();
                if let Some(slot) = flags.get_mut(index as usize) {
                    *slot = false;
                }
                ui.set_card_hidden(std::rc::Rc::new(slint::VecModel::from(flags.clone())).into());
            }
        });
    }

    // 账号信息（P1：本地用户名 + 自建服务器地址；登录态在 P4 接账号服务）
    // 连接码：由设备 ID 派生 6 位数字（手机端填同一个即可经服务器跨网配对）
    let code_source: String = id_hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let code_seed = u32::from_str_radix(&code_source[..8.min(code_source.len())], 16).unwrap_or(0);
    window.set_relay_room(format!("{:06}", code_seed % 1_000_000).into());
    // 信令服务器 = 启动时生效值（SGLINK_SERVER_ADDRESS 或 settings.json；默认 api.sglink.jdouzi.net:9585）。
    window.set_relay_address(startup_server.as_str().into());
    // 设置 → 网络 表单初值（已保存值 / 当前生效服务器）。
    {
        let current = network_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        window.set_net_server_address(current.server_address.as_str().into());
        window.set_net_connect_mode(current.connect_mode.index());
        window.set_net_p2p_timeout_secs(current.p2p_timeout_secs.to_string().into());
        window.set_net_config_path(network_settings_path.display().to_string().into());
    }

    // 蓝牙可用性（仅用于配对/唤醒提示；蓝牙不承载视频流）
    window.set_ble_status(sglink_ble::availability().label().into());
    window.set_account_id(short_id.as_str().into());

    // ---- 账号登录（真实 sglink-server v0.7.0 HTTP API；token 存 account.json 0600）----
    // 本地已有未过期会话 → 先用缓存显示（不阻塞启动），随后后台 /api/auth/me 校验并同步设备。
    let account_path = account::account_path(&config_dir);
    let account_state: Arc<Mutex<Option<account::StoredAccount>>> =
        Arc::new(Mutex::new(account::load_account(&account_path)));
    let account_context = AccountContext {
        window: window.as_weak(),
        state: account_state.clone(),
        path: account_path.clone(),
        local_device_id: local_device_id.clone(),
        local_device_name: local_host_name(),
        network_settings: network_settings.clone(),
        busy: Arc::new(AtomicBool::new(false)),
    };
    {
        let mut guard = account_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stored) = guard.clone() {
            if stored.is_expired(devices::current_unix()) {
                log_info!("[账号] 本地会话已过期，清理 token（请重新登录）");
                let _ = account::clear_account(&account_path);
                *guard = None;
            } else {
                apply_account_to_ui(&window, &stored);
            }
        }
    }
    if account_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some()
    {
        // 校验 token + 上报本机设备 + 拉账号设备列表。
        spawn_account_sync(&account_context);
    } else {
        apply_signed_out_to_ui(&window, "");
    }

    // 登录 / 注册提交（后台线程 HTTP；busy 期间拒绝重复提交）。
    {
        let ctx = account_context.clone();
        window.on_account_auth_submit(move || {
            let Some(ui) = ctx.window.upgrade() else {
                return;
            };
            let mode = ui.get_account_auth_mode();
            let identifier = ui.get_account_identifier().to_string();
            let email = ui.get_account_email_input().to_string();
            let username = ui.get_account_username_input().to_string();
            let password = ui.get_account_password_input().to_string();
            ui.set_account_auth_error("".into());
            ui.set_account_auth_notice("".into());
            if password.is_empty() {
                ui.set_account_auth_error("请输入密码".into());
                return;
            }
            if mode == 0 && identifier.trim().is_empty() {
                ui.set_account_auth_error("请输入邮箱或用户名".into());
                return;
            }
            if mode == 1 && (email.trim().is_empty() || username.trim().is_empty()) {
                ui.set_account_auth_error("注册需要邮箱与用户名".into());
                return;
            }
            if mode == 1 && password.len() < 8 {
                ui.set_account_auth_error("密码至少 8 位".into());
                return;
            }
            spawn_account_auth(&ctx, mode, identifier, email, username, password);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_account_auth_switch(move |mode| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_account_auth_mode(if mode == 1 { 1 } else { 0 });
                ui.set_account_auth_error("".into());
                ui.set_account_auth_notice("".into());
            }
        });
    }
    {
        let ctx = account_context.clone();
        window.on_account_refresh_devices(move || {
            spawn_account_sync(&ctx);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_open_account_page(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_page(4);
            }
        });
    }
    // 个人中心：退出登录 = 调 POST /api/auth/logout（尽力而为）+ 清本地 token/状态。
    {
        let ctx = account_context.clone();
        window.on_sign_out(move || {
            spawn_account_logout(&ctx);
        });
    }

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
    // 互联监听：真正调用 sglink-interconnect（TCP 19222 + 帧通道）
    // 镜像窗口提前创建：ID 连接成功后的控制端会话要直接向它写帧。
    let mirror = MirrorWindow::new()?;
    // 自动化/无头验证用：SGLINK_AUTOSTART_LINK=1 启动即监听，SGLINK_OPEN_MIRROR=1 直接打开镜像窗口
    if std::env::var("SGLINK_AUTOSTART_LINK").as_deref() == Ok("1") {
        let port = std::env::var("SGLINK_LINK_PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(19222);
        service.start(port, id_hex.clone());
    }
    // 连接上下文：「远程页连接按钮」与「我的设备 → 连接」共用 `connect_from_input`
    // （同一套校验、ID 模式 flow 连接、IP 模式回退），避免两处逻辑漂移。
    let connect_context = ConnectContext {
        service: service.clone(),
        remote_state: remote_state.clone(),
        mirror: mirror.as_weak(),
        flow_input: flow_input.clone(),
        local_device_id: local_device_id.clone(),
        devices: device_archive.clone(),
        network_settings: network_settings.clone(),
        settings_path: network_settings_path.clone(),
    };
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

    // 「我的设备」页：真实档案的筛选 / 搜索 / 连接 / 管理提示。
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_filter_changed(move |filter| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_device_filter(filter);
                refresh_devices(&ui, &archive);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_search_changed(move |_query| {
            if let Some(ui) = window_weak.upgrade() {
                refresh_devices(&ui, &archive);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_device_connect(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(record) = ui.get_device_records().row_data(row) else {
                return;
            };
            let device_id = record.device_id.to_string();
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_device_notice(format!("已填入设备 ID：{device_id}（{}）", record.name).into());
            // 与「连接」按钮完全相同的流程：缺 6 位连接码时切到 ID 连接页并提示补码，
            // 用户填写后点「连接」（或重新点设备「连接」）即可继续。
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_device_more(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(record) = ui.get_device_records().row_data(row) else {
                return;
            };
            // ⋯ 打开设备菜单（重命名 / 改分组 / 信任切换 / 删除），
            // 具体写入由 device-more-action / device-more-submit 落到档案。
            ui.set_device_more_name(record.name.clone());
            ui.set_device_more_id(record.device_id.clone());
            ui.set_device_more_group(record.group.clone());
            ui.set_device_more_trusted(record.trusted);
            ui.set_device_more_stage(0);
            ui.set_device_more_draft("".into());
            ui.set_device_more_error("".into());
            ui.set_device_more_open(true);
        });
    }
    // 设备「…」菜单：关闭 / 动作 / 提交（v0.2.1 起接线；之前 Slint 声明了回调但 Rust 没接，
    // 点「关闭」没反应 → 弹窗关不掉）。
    {
        let window_weak = window.as_weak();
        window.on_device_more_close(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_device_more_open(false);
                ui.set_device_more_stage(0);
                ui.set_device_more_error("".into());
                ui.set_device_more_draft("".into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_more_action(move |action| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let id = ui.get_device_more_id().to_string();
            match action {
                0 | 1 => {
                    // 重命名 / 改分组 → 进入输入 stage（draft 预填当前名称/分组）
                    ui.set_device_more_stage(if action == 0 { 1 } else { 2 });
                    ui.set_device_more_draft(if action == 0 {
                        ui.get_device_more_name()
                    } else {
                        ui.get_device_more_group()
                    });
                    ui.set_device_more_error("".into());
                }
                2 => {
                    // 信任切换
                    let trusted = !ui.get_device_more_trusted();
                    match archive.set_device_trusted(&id, trusted) {
                        Ok((_, now_trusted)) => {
                            ui.set_device_more_trusted(now_trusted);
                            refresh_devices(&ui, &archive);
                        }
                        Err(error) => ui.set_device_more_error(error.into()),
                    }
                }
                3 => {
                    ui.set_device_more_stage(3);
                    ui.set_device_more_error("".into());
                }
                4 => match archive.remove_device(&id) {
                    Ok(_) => {
                        ui.set_device_more_open(false);
                        ui.set_device_more_stage(0);
                        refresh_devices(&ui, &archive);
                    }
                    Err(error) => ui.set_device_more_error(error.into()),
                },
                _ => {}
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_more_submit(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let id = ui.get_device_more_id().to_string();
            let draft = ui.get_device_more_draft().to_string();
            let stage = ui.get_device_more_stage();
            let result = if stage == 1 {
                archive.rename_device(&id, &draft).map(|(_, name)| name)
            } else if stage == 2 {
                archive
                    .set_device_group(&id, &draft)
                    .map(|(_, group)| group)
            } else {
                return;
            };
            match result {
                Ok(value) => {
                    if stage == 1 {
                        ui.set_device_more_name(value.into());
                    } else {
                        ui.set_device_more_group(value.into());
                    }
                    ui.set_device_more_stage(0);
                    ui.set_device_more_error("".into());
                    refresh_devices(&ui, &archive);
                }
                Err(error) => ui.set_device_more_error(error.into()),
            }
        });
    }
    // 「添加设备」表单：关闭 / 提交
    {
        let window_weak = window.as_weak();
        window.on_add_device_close(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_add_device_open(false);
                ui.set_add_device_error("".into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_add_device_submit(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let input = devices::NewDevice {
                name: ui.get_add_device_name().to_string(),
                id: ui.get_add_device_id().to_string(),
                group: ui.get_add_device_group().to_string(),
                trusted: ui.get_add_device_trusted(),
            };
            match archive.add_device(&input) {
                Ok(view) => {
                    ui.set_add_device_open(false);
                    ui.set_add_device_error("".into());
                    ui.set_device_notice(
                        format!("已添加设备：{}（{}）", view.name, view.id).into(),
                    );
                    refresh_devices(&ui, &archive);
                }
                Err(error) => ui.set_add_device_error(error.into()),
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_add_device(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            // 打开「添加设备」表单（字段留空；信任默认开）。
            ui.set_add_device_name("".into());
            ui.set_add_device_id("".into());
            ui.set_add_device_group("".into());
            ui.set_add_device_trusted(devices::DEFAULT_TRUSTED);
            ui.set_add_device_error("".into());
            ui.set_add_device_open(true);
        });
    }

    // 屏幕墙：真实档案卡片 → 点击填入 ID 并复用 `connect_from_input`；
    // 筛选（全部 / 已信任）由 Rust 重算 `screen-wall-tiles`；其余工具按钮先做提示。
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_screen_wall_tile_open(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(tile) = ui.get_screen_wall_tiles().row_data(row) else {
                return;
            };
            let Some(device_id) = remote_flow::canonical_device_id(&tile.device_id) else {
                ui.set_screen_wall_notice(
                    format!(
                        "设备「{}」的 ID 无法用于连接（{}）",
                        tile.name, tile.device_id
                    )
                    .into(),
                );
                return;
            };
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_screen_wall_notice(
                format!("已填入设备 ID：{device_id}（{}）", tile.name).into(),
            );
            // 与「我的设备 → 连接」「连接」按钮完全相同的流程：缺 6 位连接码时切到 ID
            // 连接页并提示补码，用户填写后点「连接」即可继续。
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_screen_wall_filter(move |filter| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let filter = devices::normalize_wall_filter(filter);
            ui.set_screen_wall_filter_index(filter);
            refresh_devices(&ui, &archive);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_compact(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "精简模式：屏幕墙目前只显示档案卡片，暂不支持切换（会话列表接入后生效）".into(),
                );
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_fullscreen(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "全屏：屏幕墙暂无实时会话可全屏（连接设备后生效）".into(),
                );
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_select(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "多选：屏幕墙暂不支持批量操作；点击卡片可直接填写设备 ID 并发起连接".into(),
                );
            }
        });
    }

    // 聊天：纯文本，走互联链路（未连接时提示）
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let remote_state = remote_state.clone();
        let archive_for_chat = device_archive.clone();
        window.on_chat_send(move |text| {
            let text = text.to_string();
            if text.trim().is_empty() {
                return;
            }
            let sent = service.send_chat(text.trim());
            if let Some(ui) = window_weak.upgrade() {
                ui.set_chat_draft("".into());
                if !sent {
                    service.log("发送失败：请先在「远程」或「互联」页连接手机");
                }
                refresh(&ui, &service, &remote_state, &archive_for_chat);
            }
        });
    }

    // 跨网中继：桌面端也作为「PC 侧」加入房间，另一端（手机）用同一房间号加入即可
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let local_id = id_hex.clone();
        let remote_state = remote_state.clone();
        window.on_connect_relay(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let address = ui.get_relay_address().to_string();
            let room = ui.get_relay_room().to_string();
            if room.trim().is_empty() {
                ui.set_remote_connect_result("请先填写房间号（两端必须一致）".into());
                return;
            }
            // 旧中继与 flow 是两套连接状态：开始旧中继前取消正在进行的 flow 会话。
            remote_state.cancel();
            ui.set_remote_connect_result(format!("正在经中继连接 {address} / {room} …").into());
            service.start_via_relay(address, room, local_id.clone());
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_open_relay_input(move || {
            if let Some(ui) = window_weak.upgrade() {
                // P2：输入弹窗暂以示例值填充，正式输入框在后续版本补齐
                // 重新生成连接码（手机端需重新填写）
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|value| value.subsec_nanos())
                    .unwrap_or(0);
                ui.set_relay_room(format!("{:06}", seed % 1_000_000).into());
            }
        });
    }
    let device_id = id_hex.clone();
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let remote_state = remote_state.clone();
        let archive_for_refresh = device_archive.clone();
        window.on_toggle_listen(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            if service.snapshot().listening {
                service.stop();
            } else {
                service.start(19222, device_id.clone());
            }
            refresh(&ui, &service, &remote_state, &archive_for_refresh);
        });
    }
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let remote_state = remote_state.clone();
        let archive_for_refresh = device_archive.clone();
        window.on_allow_firewall(move || {
            service.log(
                "防火墙：客户端出站 TCP 9585（信令+中继）、UDP 9585/9586（STUN/TURN）；被控端入站 TCP+UDP 9587（局域网直连）",
            );
            if let Some(ui) = window_weak.upgrade() {
                refresh(&ui, &service, &remote_state, &archive_for_refresh);
            }
        });
    }
    // 定时刷新（Slint 属性只能在 UI 线程写，后台线程只更新内部状态）
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let remote_state = remote_state.clone();
        let archive_for_timer = device_archive.clone();
        // 被控状态变化（None → Some / Some → None）时写一次 remote_connect_result；
        // 本地发起的 flow 连接（active）优先，不覆盖其连接文案。
        let last_host_peer = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        // 「我的设备」的相对时间（2 分钟前…）每 30s 重算一次；页面可见时才刷新。
        let last_device_refresh = std::rc::Rc::new(std::cell::RefCell::new(Instant::now()));
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(400),
            move || {
                if let Some(ui) = window_weak.upgrade() {
                    refresh(&ui, &service, &remote_state, &archive_for_timer);
                    if ui.get_remote_tab() == 3 {
                        let mut last = last_device_refresh.borrow_mut();
                        if last.elapsed() >= std::time::Duration::from_secs(30) {
                            refresh_devices(&ui, &archive_for_timer);
                            *last = Instant::now();
                        }
                    }
                    let snapshot = remote_state.snapshot();
                    if !snapshot.active {
                        let peer = snapshot.host_peer;
                        let mut last = last_host_peer.borrow_mut();
                        if *last != peer {
                            match peer.as_deref() {
                                Some(peer) => ui.set_remote_connect_result(
                                    format!("被控中：来自 {peer}").into(),
                                ),
                                None if last.is_some() => {
                                    ui.set_remote_connect_result("被控会话已结束".into());
                                }
                                None => {}
                            }
                            *last = peer;
                        }
                    }
                }
            },
        );
        std::mem::forget(timer);
    }

    // 镜像窗口：P1 先展示骨架（P2 接 MediaProjection → H.264 → QUIC）
    let mirror_weak = mirror.as_weak();
    {
        let window_weak = window.as_weak();
        window.on_open_mirror(move || {
            if let Some(ui) = window_weak.upgrade()
                && let Some(m) = mirror_weak.upgrade()
            {
                m.set_device_name(ui.get_device_name());
                m.set_mirroring(true);
                let _ = m.show();
            }
        });
    }
    // 反向控制：镜像窗口指针事件（按下/移动/抬起）→ 归一化坐标 → flow 控制会话。
    // 按下 = Move + 左键 Button down；移动 = Move；抬起 = Button up → 被控端可拖动窗口/选中文字。
    // 无 flow 会话时回退旧链路（只支持点击）。
    // Slint 画面是 ImageFit.contain：先按帧尺寸与实际画面区算出真实绘制区域，再归一化。
    {
        let service = service.clone();
        let flow_input = flow_input.clone();
        let mirror_weak = mirror.as_weak();
        mirror.on_frame_pointer(
            move |fx: f32, fy: f32, aw: f32, ah: f32, phase: i32, button: i32| {
                let (fw, fh) = mirror_weak
                    .upgrade()
                    .map(|m| {
                        (
                            m.get_frame_width().max(0) as f32,
                            m.get_frame_height().max(0) as f32,
                        )
                    })
                    .unwrap_or((0.0, 0.0));
                let (x, y) = contain_to_unit(fx, fy, aw, ah, fw, fh);
                let button = u8::try_from(button).unwrap_or(0);
                if flow_input.is_active() {
                    match phase {
                        0 => {
                            let _ = flow_input.send(sglink_ui::remote_session::move_event(x, y));
                            let _ = flow_input
                                .send(sglink_ui::remote_session::button_event(button, true));
                        }
                        1 => {
                            let _ = flow_input.send(sglink_ui::remote_session::move_event(x, y));
                        }
                        2 => {
                            let _ = flow_input.send(sglink_ui::remote_session::move_event(x, y));
                            let _ = flow_input
                                .send(sglink_ui::remote_session::button_event(button, false));
                        }
                        _ => {}
                    }
                } else if phase == 2
                    && button == 0
                    && !service.send_input_tap(x, y)
                    && !flow_input.only_view()
                {
                    log_warn!("[远程] 点击未发送：当前没有可用的远程连接");
                }
            },
        );
    }

    // 截图到剪贴板（P2-6）：把画面窗口当前的图（Slint Image，RGB8）转成 RGBA8 → arboard 写入本机剪贴板。
    {
        let mirror_weak = mirror.as_weak();
        mirror.on_frame_screenshot(move || {
            let Some(m) = mirror_weak.upgrade() else {
                return;
            };
            let Some(buffer) = m.get_frame().to_rgba8() else {
                log_warn!("[远程] 截图：当前没有可用的画面");
                return;
            };
            let (width, height) = (buffer.width() as usize, buffer.height() as usize);
            if width == 0 || height == 0 {
                log_warn!("[远程] 截图：画面为空");
                return;
            }
            let data = arboard::ImageData {
                width,
                height,
                bytes: std::borrow::Cow::Owned(buffer.as_bytes().to_vec()),
            };
            let result = arboard::Clipboard::new().and_then(|mut cb| cb.set_image(data));
            match result {
                Ok(()) => log_info!("[远程] 已截图到剪贴板（{width}x{height}）"),
                Err(error) => log_warn!("[远程] 截图写入剪贴板失败：{error}"),
            }
        });
    }

    // 相对鼠标（P1-6）：画面窗口「相对鼠标」开关打开时，指针移动发相对位移 → InputEvent::MoveRel
    // （归一化到远端屏幕宽高；被控端 enigo Coordinate::Rel 注入）。
    {
        let flow_input = flow_input.clone();
        let mirror_weak = mirror.as_weak();
        mirror.on_frame_pointer_rel(move |dx: f32, dy: f32, aw: f32, ah: f32| {
            let (fw, fh) = mirror_weak
                .upgrade()
                .map(|m| {
                    (
                        m.get_frame_width().max(0) as f32,
                        m.get_frame_height().max(0) as f32,
                    )
                })
                .unwrap_or((0.0, 0.0));
            // 与 contain_to_unit 相同的绘制区域换算：位移像素 / 实际绘制宽高 = 归一化增量。
            let (drawn_w, drawn_h) = if fw > 0.0 && fh > 0.0 && aw > 0.0 && ah > 0.0 {
                let scale = (aw / fw).min(ah / fh);
                (fw * scale, fh * scale)
            } else {
                (aw, ah)
            };
            if drawn_w > 0.0 && drawn_h > 0.0 {
                let _ = flow_input.send(sglink_interconnect::channel::InputEvent::MoveRel {
                    dx: dx / drawn_w,
                    dy: dy / drawn_h,
                });
            }
        });
    }

    // 画质档位（P2-1）：点「流畅/均衡/高清」→ InputEvent::VideoSettings（被控端运行时改编码器 fps/码率）。
    {
        let flow_input = flow_input.clone();
        mirror.on_frame_quality(move |level: i32| {
            let (fps, bitrate_bps) = match level {
                0 => (15u32, 1_500_000u32),
                2 => (30u32, 8_000_000u32),
                _ => (30u32, 4_000_000u32),
            };
            if flow_input.is_active() {
                let _ = flow_input.send(sglink_interconnect::channel::InputEvent::VideoSettings {
                    fps,
                    bitrate_bps,
                });
            }
        });
    }

    // 滚轮：Slint 像素增量 → 刻度 → InputEvent::Wheel（被控端 enigo 滚动）。
    {
        let flow_input = flow_input.clone();
        mirror.on_frame_scroll(move |delta_x: f32, delta_y: f32| {
            if let Some(event) = sglink_ui::remote_session::wheel_event(delta_x, delta_y) {
                let _ = flow_input.send(event);
            }
        });
    }

    // 键盘：FocusScope 的 key-pressed / key-released → 远端。
    // - 可打印字符（无 Ctrl/Alt/Meta）→ InputEvent::Text（支持中文/输入法）；
    // - 控制字符（\n \t \u{8} \u{1b} …）或带修饰键的快捷键 → InputEvent::KeyName；
    // - 快捷键（Ctrl+C 等）在按下时合成：修饰键 down → 键 down/up → 修饰键 up。
    {
        let flow_input = flow_input.clone();
        let service = service.clone();
        mirror.on_frame_key(
            move |text: slint::SharedString,
                  _shift: bool,
                  ctrl: bool,
                  alt: bool,
                  meta: bool,
                  down: bool| {
                let text = text.to_string();
                if text.is_empty() {
                    return;
                }
                let chord = ctrl || alt || meta;
                let name = sglink_ui::remote_session::key_name_from_text(&text);
                let printable =
                    text.chars().count() == 1 && !text.chars().next().is_some_and(char::is_control);
                if !flow_input.is_active() {
                    // 旧链路（无 flow 会话）：只支持系统按键的 Key 事件（Android keycode），不在这里发。
                    let _ = &service;
                    return;
                }
                if chord {
                    if down {
                        for (flag, modifier) in
                            [(ctrl, "ControlLeft"), (alt, "AltLeft"), (meta, "MetaLeft")]
                        {
                            if flag {
                                let _ = flow_input.send(sglink_ui::remote_session::key_name_event(
                                    modifier, true,
                                ));
                            }
                        }
                        if let Some(name) = &name {
                            let _ = flow_input
                                .send(sglink_ui::remote_session::key_name_event(name, true));
                            let _ = flow_input
                                .send(sglink_ui::remote_session::key_name_event(name, false));
                        }
                        for (flag, modifier) in
                            [(ctrl, "ControlLeft"), (alt, "AltLeft"), (meta, "MetaLeft")]
                        {
                            if flag {
                                let _ = flow_input.send(sglink_ui::remote_session::key_name_event(
                                    modifier, false,
                                ));
                            }
                        }
                    }
                } else if printable {
                    if down {
                        let _ = flow_input.send(sglink_interconnect::channel::InputEvent::Text {
                            text: text.clone(),
                        });
                    }
                } else if let Some(name) = &name {
                    let _ = flow_input.send(sglink_ui::remote_session::key_name_event(name, down));
                } else if down {
                    let _ = flow_input.send(sglink_interconnect::channel::InputEvent::Text {
                        text: text.clone(),
                    });
                }
            },
        );
    }

    // 自动化/联调用：SGLINK_OPEN_MIRROR=1 启动即打开镜像窗口并开始接收帧
    if std::env::var("SGLINK_OPEN_MIRROR").as_deref() == Ok("1") {
        log_info!("[sglink-ui] SGLINK_OPEN_MIRROR=1：打开镜像窗口");
        mirror.set_device_name(window.get_device_name());
        mirror.set_mirroring(true);
        match mirror.show() {
            Ok(()) => log_info!("[sglink-ui] mirror.show() ok"),
            Err(error) => log_warn!("[sglink-ui] mirror.show() 失败: {error}"),
        }
    }

    // 网络收到的镜像帧优先于本地测试图案
    let service_for_mirror = service.clone();
    let remote_state_for_mirror = remote_state.clone();
    // 镜像窗口：验证完整编解码链路（YUV420 → H.264 编码 → 解码 → RGBA → Slint 图像）。
    // 真实链路（Android MediaProjection 采集）接入后，把「生成帧」换成「接收帧」即可。
    {
        let mirror_weak = mirror.as_weak();
        let fps_counter = std::rc::Rc::new(std::cell::RefCell::new(frame::FpsCounter::new()));
        let tick = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let seen_network = std::rc::Rc::new(std::cell::Cell::new(false));
        let encoder = std::rc::Rc::new(std::cell::RefCell::new(
            openh264::encoder::Encoder::new().ok(),
        ));
        let decoder = std::rc::Rc::new(std::cell::RefCell::new(
            openh264::decoder::Decoder::new().ok(),
        ));
        let net_decoder = std::rc::Rc::new(std::cell::RefCell::new(
            openh264::decoder::Decoder::new().ok(),
        ));
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(66),
            move || {
                let Some(m) = mirror_weak.upgrade() else {
                    return;
                };
                if !m.get_mirroring() {
                    return;
                }
                if remote_state_for_mirror.snapshot().connected {
                    // flow 控制端会话正在推帧：不要用本地测试图案覆盖远程画面。
                    return;
                }
                let current = tick.get().wrapping_add(1);
                tick.set(current);
                let yuv = video::YuvFrame::test_pattern(320, 568, current);
                let _ = current;

                // 1) 优先使用对端通过链路上传的 H.264 帧
                if let Some(frame) = service_for_mirror.take_media() {
                    seen_network.set(true);
                    m.set_stat(format!("{}x{} · 网络流", frame.width, frame.height).into());
                    let mut guard = net_decoder.borrow_mut();
                    if let Some(dec) = guard.as_mut()
                        && let Ok(Some(decoded)) = video::decode_frame(dec, &frame.payload)
                    {
                        m.set_frame(frame::to_image(
                            &decoded.rgba,
                            decoded.width,
                            decoded.height,
                        ));
                    }
                    drop(guard);
                    // 帧率按「收到的网络帧」统计，与解码是否成功无关
                    if let Some(fps) = fps_counter.borrow_mut().tick() {
                        m.set_fps(format!("{fps:.0} fps · 网络镜像").into());
                    }
                    return;
                }
                if seen_network.get() {
                    // 已经收到过手机帧：网络空闲时保持最后一帧，不再回退本地测试图案
                    return;
                }
                let bitstream = {
                    let mut guard = encoder.borrow_mut();
                    let Some(enc) = guard.as_mut() else { return };
                    match video::encode_frame(enc, &yuv) {
                        Ok(bytes) => bytes,
                        Err(_) => return,
                    }
                };
                let decoded = {
                    let mut guard = decoder.borrow_mut();
                    let Some(dec) = guard.as_mut() else { return };
                    match video::decode_frame(dec, &bitstream) {
                        Ok(Some(rgba)) => rgba,
                        _ => return,
                    }
                };
                m.set_frame(frame::to_image(
                    &decoded.rgba,
                    decoded.width,
                    decoded.height,
                ));
                if let Some(fps) = fps_counter.borrow_mut().tick() {
                    m.set_fps(format!("{fps:.0} fps · H.264 软编解").into());
                }
            },
        );
        std::mem::forget(timer);
    }
    {
        let mirror_weak = mirror.as_weak();
        mirror.on_stop(move || {
            if let Some(m) = mirror_weak.upgrade() {
                m.set_mirroring(false);
                m.hide().ok();
            }
        });
    }
    // 传输方式选择（P1 记录优先级，实际链路切换在 P4）
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let remote_state = remote_state.clone();
        let archive_for_refresh = device_archive.clone();
        window.on_transport_changed(move |mode| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_transport_mode(mode);
                let name = match mode {
                    0 => "局域网直连",
                    1 => "移动网中继",
                    _ => "蓝牙",
                };
                service.log(format!("传输优先级切换为：{name}"));
                ui.set_transport(name.into());
                refresh(&ui, &service, &remote_state, &archive_for_refresh);
            }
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

    if std::env::var("SGLINK_OPEN_CHAT").as_deref() == Ok("1") {
        window.set_page(1);
        window.set_ic_tab(6);
    }

    // 自动化/截图用：SGLINK_OPEN_DEVICES=1 启动即打开「远程 → 我的设备」。
    if std::env::var("SGLINK_OPEN_DEVICES").as_deref() == Ok("1") {
        window.set_page(0);
        window.set_remote_tab(3);
    }

    if std::env::var("SGLINK_OPEN_PROFILE").as_deref() == Ok("1") {
        window.set_page(4);
    }

    // 自动化/截图用：SGLINK_OPEN_SETTINGS=1 启动即打开「设置 → 网络」。
    if std::env::var("SGLINK_OPEN_SETTINGS").as_deref() == Ok("1") {
        window.set_page(3);
        window.set_settings_tab(0);
    }

    // 自动化/截图用：SGLINK_OPEN_WALL=1（或 2 = 只看已信任）启动即打开「远程 → 屏幕墙」。
    if let Ok(open_wall) = std::env::var("SGLINK_OPEN_WALL")
        && !open_wall.trim().is_empty()
    {
        window.set_page(0);
        window.set_remote_tab(2);
        if open_wall.trim() == "2" {
            window.set_screen_wall_filter_index(devices::WALL_FILTER_TRUSTED);
            refresh_devices(&window, &device_archive);
        }
    }

    window.set_battery("86%".into());
    window.set_transport("局域网 · 5 GHz".into());
    window.run()
}

/// 用当前输入框内容发起一次连接（远程页「连接」按钮与「我的设备 → 连接」共用）。
///
/// - ID 模式（`remote-tab == 0`）：校验 9 位 canonical 设备 ID、非本机、6 位连接码 →
///   `spawn_flow_connect`（新信令 + 四级回落）。
/// - IP 模式：校验 `IP:端口` 与 6 位连接码 → `spawn_lan_connect`（L1 局域网直连
///   9587/TCP + 连接码握手；不走旧 `LinkService::connect_direct`）。
///
/// 所有结果都写入 `remote_connect_result`；调用方负责先把设备 ID / tab 填好。
fn connect_from_input(ui: &MainWindow, context: &ConnectContext) {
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
fn update_remote_ui(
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

/// 连接成功后的公共控制端会话（ID 模式与 IP/LAN 模式共用）：
/// `ControllerSession` 收帧 → YUV→RGBA → `MirrorWindow`；镜像窗口输入经
/// `FlowInputChannel` 发回对端；直到对端关闭/出错/取消。
///
/// `client`：ID 模式的 `FlowClient`（保活 `/ws` 信令，结束时关闭）；LAN 模式为 `None`。
/// `device_name`：镜像窗口显示的对端名称。
async fn run_controller_session(
    ui: FlowUi,
    state: RemoteFlowState,
    service: Arc<LinkService>,
    token: FlowSessionToken,
    connection: Connection,
    client: Option<FlowClient>,
    device_name: String,
) {
    let FlowUi {
        window,
        mirror,
        input,
    } = ui;
    // 日志用：对端名称在下面会被 move 进镜像窗口回调。
    let device_name_for_log = device_name.clone();
    // 数据面：ControllerSession 拥有 Connection，收帧与发输入以 &mut self 串行。
    let transport_for_log = connection.transport_label();
    let mut session = match ControllerSession::new(connection) {
        Ok(session) => session,
        Err(error) => {
            let text = format!("连接失败：无法初始化解码器（{error}）");
            log_error!("[远程] {text}（对端 {device_name_for_log}）");
            service.log(format!("[远程] {text}"));
            if let Some(mut client) = client {
                let _ = client.close().await;
            }
            if state.mark_disconnected(&token) {
                update_remote_ui(&window, &state, &token, false, "未连接", &text);
            }
            return;
        }
    };
    // UI 线程 → 会话任务的输入通道（镜像窗口点击/按键）。
    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel();
    input.install(input_tx.clone());

    // 连接成功：准备镜像窗口（第一帧到达时才 show，避免空窗口闪出）。
    {
        let mirror = mirror.clone();
        let transport_for_ui = transport_for_log;
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(m) = mirror.upgrade() {
                m.set_device_name(device_name.into());
                m.set_mirroring(true);
                m.set_fps("0 fps · 远程".into());
                m.set_transport(transport_for_ui.into());
                m.set_frame_width(0);
                m.set_frame_height(0);
            }
        });
    }

    let mut disconnect_reason = None;
    let mut fps_counter = frame::FpsCounter::new();
    let mut shown = false;
    // 剪贴板文本同步（控制端 → 被控端）：每 500ms 读一次本机剪贴板，文本变了就发 InputEvent::Clipboard。
    let mut clipboard_poll_at = Instant::now() + Duration::from_millis(500);
    let mut clipboard: Option<arboard::Clipboard> = None;
    let mut last_clipboard: Option<String> = None;
    log_info!("[远程] 会话已就绪，开始等待首帧（对端 {device_name_for_log}，{transport_for_log}）");
    // 观测：会话时长与收帧数只写日志（不参与任何会话决策）。
    let session_started = Instant::now();
    let mut frames_received: u64 = 0;
    loop {
        if token.is_cancelled() {
            break;
        }
        // 剪贴板文本同步（控制端 → 被控端）：本机剪贴板文本变化 → InputEvent::Clipboard（走 input 通道，
        // 「仅观看」时自动被丢弃；500ms 轮询，避免频繁读系统剪贴板）。
        if !input.only_view() && Instant::now() >= clipboard_poll_at {
            clipboard_poll_at = Instant::now() + Duration::from_millis(500);
            if clipboard.is_none() {
                clipboard = arboard::Clipboard::new().ok();
            }
            if let Some(cb) = clipboard.as_mut()
                && let Ok(text) = cb.get_text()
                && !text.is_empty()
                && last_clipboard.as_deref() != Some(text.as_str())
            {
                last_clipboard = Some(text.clone());
                let _ = input.send(sglink_interconnect::channel::InputEvent::Clipboard { text });
            }
        }
        // 先发送积压的输入；Connection 由 ControllerSession 串行使用。
        let mut input_failed = false;
        while let Ok(event) = input_rx.try_recv() {
            // 「仅观看」：丢弃输入事件（画面照常接收）；可在会话中途打开/关闭。
            if input.only_view() {
                continue;
            }
            if let Err(error) = session.send_input(&event).await {
                disconnect_reason = Some(format!("发送输入失败：{error}"));
                input_failed = true;
                break;
            }
        }
        if input_failed {
            break;
        }
        // 500ms 超时轮询：超时继续（以便检查取消 / 发送输入 / 剪贴板）。
        // 用 next_message_timeout 而不是 recv_frame_timeout：需要同时看到「其它消息」——
        // 被控端发来的 LinkMessage::Event(ClipboardText) 就是剪贴板反向同步（P1-5）。
        match session
            .next_message_timeout(Duration::from_millis(500))
            .await
        {
            Ok(Some(sglink_stream::Incoming::Video(frame))) => {
                frames_received = frames_received.saturating_add(1);
                if !shown {
                    log_info!(
                        "[远程] 收到首帧：{}x{}（对端 {device_name_for_log}，{}，距会话开始 {:.1}s）",
                        frame.width,
                        frame.height,
                        transport_for_log,
                        session_started.elapsed().as_secs_f64()
                    );
                }
                let render_start = Instant::now();
                let rgba = frame::yuv420_to_rgba(&frame.yuv);
                // `slint::Image` 不是 Send：YUV→RGBA 在后台线程做，RGBA 缓冲
                // 送回 UI 线程后再 `frame::to_image` + `set_frame`。
                let convert_ms = render_start.elapsed().as_secs_f64() * 1000.0;
                let width = frame.width;
                let height = frame.height;
                let fps_text = fps_counter.tick().map(|fps| format!("{fps:.0} fps · 远程"));
                let stat = format!("{width}x{height} · 远程流");
                shown = true;
                let mirror = mirror.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(m) = mirror.upgrade() {
                        if !m.get_mirroring() {
                            // 用户已点「停止镜像」：保持隐藏，不因新帧弹回。
                            return;
                        }
                        let image_start = Instant::now();
                        let image = frame::to_image(&rgba, width, height);
                        let render_ms = convert_ms + image_start.elapsed().as_secs_f64() * 1000.0;
                        m.set_frame(image);
                        m.set_frame_width(i32::try_from(width).unwrap_or(0));
                        m.set_frame_height(i32::try_from(height).unwrap_or(0));
                        m.set_stat(stat.into());
                        m.set_latency(format!("{render_ms:.1} ms").into());
                        if let Some(fps) = fps_text {
                            m.set_fps(fps.into());
                        }
                        let _ = m.show();
                    }
                });
            }
            Ok(Some(sglink_stream::Incoming::Other(
                sglink_interconnect::channel::LinkMessage::Event(
                    sglink_interconnect::InterconnectEvent::ClipboardText(text),
                ),
            ))) => {
                // 被控端 → 控制端 剪贴板文本同步：写入本机剪贴板；记下 last_clipboard 防回声。
                if clipboard.is_none() {
                    clipboard = arboard::Clipboard::new().ok();
                }
                if let Some(cb) = clipboard.as_mut()
                    && let Err(error) = cb.set_text(text.clone())
                {
                    log_warn!("[远程] 写入本机剪贴板失败：{error}");
                }
                last_clipboard = Some(text);
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                disconnect_reason = Some("对端已关闭连接".to_string());
                break;
            }
            Err(StreamError::Timeout { .. }) => continue,
            Err(error) => {
                disconnect_reason = Some(format!("连接异常：{error}"));
                break;
            }
        }
    }
    // 取消/断开：清理输入通道（仅清本会话登记的发送端）。
    input.clear_if_current(&input_tx);
    drop(input_rx);
    let _ = session.close().await;
    if let Some(mut client) = client {
        let _ = client.close().await;
    }
    // 无论是否仍是当前会话（被新连接接管时 mark_disconnected 为 false）都记一条，
    // 便于现场判断「连上了但没画面」是收不到帧还是被取消。
    log_info!(
        "[远程] 会话结束（对端 {device_name_for_log}，{}，时长 {:.1}s，收到 {} 帧）：{}",
        transport_for_log,
        session_started.elapsed().as_secs_f64(),
        frames_received,
        disconnect_reason
            .as_deref()
            .unwrap_or("被取消或被新连接接管")
    );

    if state.mark_disconnected(&token) {
        let text = match disconnect_reason {
            Some(reason) => format!("连接已断开：{reason}"),
            None => "连接已断开".to_string(),
        };
        log_info!(
            "[远程] {text}（对端 {device_name_for_log}，会话时长 {:.1} 秒，收到 {frames_received} 帧）",
            session_started.elapsed().as_secs_f64()
        );
        service.log(format!("[远程] {text}"));
        update_remote_ui(&window, &state, &token, false, "未连接", &text);
        // 本会话显示过远程画面：结束/取消时关闭镜像窗口，避免残留旧画面或
        // 回退成测试图案。新会话已接管（mark_disconnected=false）时不碰窗口。
        if shown {
            let mirror = mirror.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(m) = mirror.upgrade() {
                    m.set_mirroring(false);
                    let _ = m.hide();
                }
            });
        }
    }
}

/// ImageFit.contain 的点击换算：`fx/fy` 是画面区里的像素，`aw/ah` 是画面区尺寸，
/// `fw/fh` 是当前帧尺寸；返回 0..1 归一化坐标（落在留黑边处会 clamp 到边缘）。
fn contain_to_unit(fx: f32, fy: f32, aw: f32, ah: f32, fw: f32, fh: f32) -> (f32, f32) {
    if fw > 0.0 && fh > 0.0 && aw > 0.0 && ah > 0.0 {
        let scale = (aw / fw).min(ah / fh);
        let drawn_w = fw * scale;
        let drawn_h = fh * scale;
        let off_x = (aw - drawn_w) / 2.0;
        let off_y = (ah - drawn_h) / 2.0;
        ((fx - off_x) / drawn_w, (fy - off_y) / drawn_h)
    } else if aw > 0.0 && ah > 0.0 {
        (fx / aw, fy / ah)
    } else {
        (0.0, 0.0)
    }
}

/// 复制文本到系统剪贴板（arboard）。失败返回可展示的中文原因（不 panic）。
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("剪贴板不可用（{error}）"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|error| format!("写入剪贴板失败（{error}）"))
}

/// 本机主机名（注册账号设备时上报；取不到时用默认名）。
fn local_host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "SgLink 电脑".to_string())
}

/// 当前账号 API 基地址（跟随「设置 → 网络」的服务器地址；`SGLINK_API_BASE` 可覆盖）。
fn account_api_base(network_settings: &Arc<Mutex<NetworkSettings>>) -> String {
    let server = network_settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .server_address
        .clone();
    account::effective_api_base(&server)
}

/// 把已登录会话写进 UI 属性。
fn apply_account_to_ui(ui: &MainWindow, account: &account::StoredAccount) {
    ui.set_account_logged_in(true);
    ui.set_account_name(account.display_name().into());
    ui.set_account_server(format!("已登录 · {}", account.api_base).into());
    ui.set_account_email(account.email.as_str().into());
    ui.set_account_user_id(account.user_id.to_string().into());
    ui.set_account_auth_busy(false);
    ui.set_account_auth_error("".into());
    ui.set_account_password_input("".into());
}

/// 把「未登录」写进 UI 属性，并清空账号设备模型。
fn apply_signed_out_to_ui(ui: &MainWindow, message: &str) {
    ui.set_account_logged_in(false);
    ui.set_account_name("未登录".into());
    ui.set_account_server("点此登录".into());
    ui.set_account_email("".into());
    ui.set_account_user_id("".into());
    ui.set_account_auth_busy(false);
    ui.set_account_password_input("".into());
    ui.set_account_devices(std::rc::Rc::new(slint::VecModel::from(Vec::new())).into());
    ui.set_account_devices_status("未登录 · 登录后同步账号设备".into());
    if !message.is_empty() {
        ui.set_account_auth_error(message.into());
    }
}

/// 把 `GET /api/devices` 的结果写入 Slint 模型（状态文案如实反映在线 / 失败）。
fn apply_account_devices_to_ui(ui: &MainWindow, devices: &[account::AccountDevice]) {
    let now = devices::current_unix();
    let rows: Vec<AccountDevice> = devices
        .iter()
        .map(|device| {
            let display_id = remote_flow::canonical_device_id(&device.device_id)
                .map(|canonical| remote_flow::display_device_id(&canonical))
                .unwrap_or_else(|| device.device_id.clone());
            AccountDevice {
                name: if device.name.trim().is_empty() {
                    display_id.clone().into()
                } else {
                    device.name.clone().into()
                },
                device_id: display_id.into(),
                platform: if device.platform.trim().is_empty() {
                    "未知平台".into()
                } else {
                    device.platform.clone().into()
                },
                online: device.online,
                last_seen: if device.last_seen_at == 0 {
                    "从未上报".into()
                } else {
                    devices::format_last_seen(Some(device.last_seen_at), now).into()
                },
            }
        })
        .collect();
    ui.set_account_devices_status(
        format!(
            "{} 台账号设备 · {} 台在线",
            rows.len(),
            rows.iter().filter(|row| row.online).count()
        )
        .into(),
    );
    ui.set_account_devices(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

/// 后台执行登录 / 注册（HTTP 可能阻塞 15 秒，不能放 UI 线程）；成功后上报本机并拉设备。
fn spawn_account_auth(
    context: &AccountContext,
    mode: i32,
    identifier: String,
    email: String,
    username: String,
    password: String,
) {
    if context.busy.swap(true, Ordering::SeqCst) {
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("正在处理上一个账号请求，请稍候".into());
        }
        return;
    }
    if let Some(ui) = context.window.upgrade() {
        ui.set_account_auth_busy(true);
        ui.set_account_auth_error("".into());
        ui.set_account_auth_notice("".into());
    }
    let ctx = context.clone();
    let api_base = account_api_base(&ctx.network_settings);
    let spawned = std::thread::Builder::new()
        .name("sglink-account-auth".to_string())
        .spawn(move || {
            let result = if mode == 1 {
                account::register(&api_base, &email, &username, &password)
            } else {
                account::login(&api_base, &identifier, &password)
            };
            let account = match result {
                Ok(account) => account,
                Err(error) => {
                    ctx.busy.store(false, Ordering::SeqCst);
                    log_warn!(
                        "[账号] {}失败：{error}",
                        if mode == 1 { "注册" } else { "登录" }
                    );
                    let window = ctx.window.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = window.upgrade() {
                            ui.set_account_auth_busy(false);
                            ui.set_account_auth_error(format!("{error}").into());
                        }
                    });
                    return;
                }
            };
            if let Err(error) = account::save_account(&ctx.path, &account) {
                log_warn!("[账号] {error}");
            }
            *ctx.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
            log_info!(
                "[账号] 已登录：{}（API {}；token 已保存，值不写日志）",
                account.display_name(),
                account.api_base
            );
            // 服务端不会在信令注册时自动建行：登录成功后立即用本机 ID 上报设备。
            if let Err(error) = account::upsert_device(
                &account.api_base,
                &account.token,
                &ctx.local_device_id,
                &ctx.local_device_name,
                std::env::consts::OS,
                env!("CARGO_PKG_VERSION"),
            ) {
                log_warn!("[账号] 上报本机设备失败：{error}");
            }
            let devices = account::fetch_devices(&account.api_base, &account.token);
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    apply_account_to_ui(&ui, &account);
                    ui.set_account_auth_notice(if mode == 1 {
                        "注册成功，已自动登录".into()
                    } else {
                        "登录成功".into()
                    });
                    match devices {
                        Ok(list) => apply_account_devices_to_ui(&ui, &list),
                        Err(error) => ui.set_account_devices_status(
                            format!("设备列表加载失败：{error}").into(),
                        ),
                    }
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_busy(false);
            ui.set_account_auth_error("无法启动账号请求线程".into());
        }
    }
}

/// 后台校验 token（`/api/auth/me`）、上报本机设备（`POST /api/devices`）并刷新设备列表。
fn spawn_account_sync(context: &AccountContext) {
    if context.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let ctx = context.clone();
    let spawned = std::thread::Builder::new()
        .name("sglink-account-sync".to_string())
        .spawn(move || {
            let current = ctx
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let Some(mut account) = current else {
                ctx.busy.store(false, Ordering::SeqCst);
                return;
            };
            // 1) /me：校验 token 并刷新账号名；401 → 清会话。
            let me = account::fetch_me(&account.api_base, &account.token);
            let mut failure: Option<account::AccountError> = None;
            match me {
                Ok(user) => {
                    account.username = user.username;
                    account.email = user.email;
                    account.user_id = user.id;
                    *ctx.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
                    if let Err(error) = account::save_account(&ctx.path, &account) {
                        log_warn!("[账号] {error}");
                    }
                }
                Err(error) => failure = Some(error),
            }
            if let Some(error) = failure {
                ctx.busy.store(false, Ordering::SeqCst);
                let session_invalid = matches!(error, account::AccountError::Unauthorized(_));
                if session_invalid {
                    *ctx.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    let _ = account::clear_account(&ctx.path);
                    log_warn!("[账号] 本地会话已失效，已清除：{error}");
                } else {
                    log_warn!("[账号] 校验登录态失败：{error}");
                }
                let window = ctx.window.clone();
                let text = if session_invalid {
                    "登录已失效，请重新登录".to_string()
                } else {
                    format!("账号校验失败：{error}")
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = window.upgrade() {
                        if session_invalid {
                            apply_signed_out_to_ui(&ui, &text);
                        } else {
                            ui.set_account_devices_status(text.into());
                        }
                    }
                });
                return;
            }
            // 2) 上报本机（刷新 last_seen / online；服务端不会自动创建设备行）。
            if let Err(error) = account::upsert_device(
                &account.api_base,
                &account.token,
                &ctx.local_device_id,
                &ctx.local_device_name,
                std::env::consts::OS,
                env!("CARGO_PKG_VERSION"),
            ) {
                log_warn!("[账号] 上报本机设备失败：{error}");
            }
            // 3) 拉账号设备列表。
            let devices_result = account::fetch_devices(&account.api_base, &account.token);
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    match devices_result {
                        Ok(list) => {
                            apply_account_to_ui(&ui, &account);
                            apply_account_devices_to_ui(&ui, &list);
                        }
                        Err(error) => {
                            let session_invalid =
                                matches!(error, account::AccountError::Unauthorized(_));
                            if session_invalid {
                                apply_signed_out_to_ui(&ui, "登录已失效，请重新登录");
                            } else {
                                ui.set_account_devices_status(
                                    format!("设备列表加载失败：{error}").into(),
                                );
                            }
                        }
                    }
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
    }
}

/// 后台退出登录：`POST /api/auth/logout`（尽力而为）→ 清本地 token / 会话状态。
fn spawn_account_logout(context: &AccountContext) {
    if context.busy.swap(true, Ordering::SeqCst) {
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("正在处理上一个账号请求，请稍候".into());
        }
        return;
    }
    let ctx = context.clone();
    let spawned = std::thread::Builder::new()
        .name("sglink-account-logout".to_string())
        .spawn(move || {
            let account = ctx
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(account) = account
                && let Err(error) = account::logout(&account.api_base, &account.token)
            {
                log_warn!("[账号] 退出登录请求失败（仍清除本地会话）：{error}");
            }
            if let Err(error) = account::clear_account(&ctx.path) {
                log_warn!("[账号] {error}");
            }
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    apply_signed_out_to_ui(&ui, "");
                    ui.set_account_auth_notice("已退出登录".into());
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("无法启动退出登录线程".into());
        }
    }
}

fn refresh(
    ui: &MainWindow,
    service: &LinkService,
    remote: &RemoteFlowState,
    archive: &DeviceArchive,
) {
    let snapshot = service.snapshot();
    ui.set_listening(snapshot.listening);
    let remote_snapshot = remote.snapshot();
    ui.set_host_controlled(remote_snapshot.host_peer.is_some());
    if remote_snapshot.active {
        // flow 连接（连接中 / 已连接）优先于旧的 LinkService 状态。
        ui.set_transport(remote_snapshot.transport.as_str().into());
        ui.set_connected(remote_snapshot.connected);
    } else if let Some(peer) = remote_snapshot.host_peer.as_deref() {
        // 被控端入站会话（本机被远程控制）优先于旧 LinkService 快照。
        ui.set_transport(format!("被控端 · 来自 {peer}").into());
        ui.set_connected(true);
    } else {
        if !snapshot.transport.is_empty() {
            ui.set_transport(snapshot.transport.as_str().into());
        }
        ui.set_connected(snapshot.connected);
    }
    ui.set_listen_port(i32::from(snapshot.port));
    ui.set_event_count(i32::try_from(snapshot.event_count).unwrap_or(i32::MAX));
    let lines: Vec<LogLine> = snapshot
        .logs
        .iter()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|text| LogLine {
            text: text.as_str().into(),
        })
        .collect();
    let model = std::rc::Rc::new(slint::VecModel::from(lines));
    ui.set_logs(model.into());

    let file_lines: Vec<FileLine> = snapshot
        .files
        .iter()
        .map(|file| FileLine {
            text: format!("{} · {} KB · {}", file.name, file.size / 1024, file.path).into(),
        })
        .collect();
    let file_model = std::rc::Rc::new(slint::VecModel::from(file_lines));
    ui.set_files(file_model.into());

    // 近期连接卡片：只来自真实设备档案（连接过的设备，按最近连接时间倒序，最多 3 张）。
    // 没有连接记录 = 空模型（页面显示空态），不再注入「未使用设备 N」占位数据。
    // 档案不记录在线状态，因此不做「在线/离线」的断言；status 只陈述「最近连接」。
    let now = devices::current_unix();
    let cards: Vec<RecentCard> = archive
        .recent(now, 3)
        .into_iter()
        .map(|item| RecentCard {
            title: item.name.as_str().into(),
            subtitle: format!("{} · {}", item.display_id, item.last_seen).into(),
            status: "最近连接".into(),
            thumb: slint::Image::default(),
            has_thumb: false,
            device_id: item.id.as_str().into(),
            online: false,
        })
        .collect();
    ui.set_recent_cards(std::rc::Rc::new(slint::VecModel::from(cards)).into());

    let chat_bubbles: Vec<ChatBubble> = snapshot
        .chats
        .iter()
        .map(|line| ChatBubble {
            text: line.body.as_str().into(),
            outgoing: line.outgoing,
            meta: line.sender.as_str().into(),
        })
        .collect();
    ui.set_chat_bubbles(std::rc::Rc::new(slint::VecModel::from(chat_bubbles)).into());
}

/// 刷新「IP 连接」页的真实近期地址（来自 `settings.json` 的 `recent_lan`）。
fn refresh_lan_recent(ui: &MainWindow, settings: &NetworkSettings) {
    let now = devices::current_unix();
    let cards: Vec<IpRecentCard> = settings
        .recent_lan
        .iter()
        .map(|item| IpRecentCard {
            address: item.address.as_str().into(),
            time_label: devices::format_last_seen(Some(item.last_connected_at), now).into(),
        })
        .collect();
    ui.set_ip_recent_cards(std::rc::Rc::new(slint::VecModel::from(cards)).into());
}

/// 用真实设备档案重算「我的设备」列表：过滤/搜索 → Slint `DeviceRecord` 模型，
/// 同时更新档案总数、已信任数、档案路径与加载错误（空态显示用），并联动刷新
/// 「屏幕墙」（[`refresh_screen_wall`]）。
///
/// `device-records` 只是当前过滤/搜索的命中结果；`device-total-count` 与
/// `trusted-device-count` 始终来自整份档案（不受过滤影响）。
fn refresh_devices(ui: &MainWindow, archive: &DeviceArchive) {
    let filter = ui.get_device_filter();
    let query = ui.get_device_search_query().to_string();
    let page = archive.page(filter, query.as_str(), devices::current_unix());
    let records: Vec<DeviceRecord> = page
        .items
        .iter()
        .map(|item| DeviceRecord {
            name: item.name.as_str().into(),
            device_id: item.display_id.as_str().into(),
            group: item.group_label.as_str().into(),
            last_seen: item.last_seen.as_str().into(),
            trusted: item.trusted,
            kind: item.kind,
        })
        .collect();
    ui.set_device_records(std::rc::Rc::new(slint::VecModel::from(records)).into());
    ui.set_device_total_count(i32::try_from(page.total).unwrap_or(i32::MAX));
    ui.set_trusted_device_count(i32::try_from(page.trusted).unwrap_or(i32::MAX));
    ui.set_device_store_path(archive.display_path().into());
    ui.set_device_load_error(archive.load_error().unwrap_or("").into());
    refresh_screen_wall(ui, archive);
}

/// 用真实设备档案重算「屏幕墙」模型与文案：筛选后的卡片 → Slint
/// `ScreenWallTile` 模型，指标只陈述档案事实（台数 / 已信任 / 从未连接）。
///
/// 在线 / 链路 / 时延 / 只读等会话字段不在档案里，因此不写入模型：卡片只显示
/// 档案名称、展示 ID、分组、信任标记与占位画面（`tint` 由头像类型决定）。
fn refresh_screen_wall(ui: &MainWindow, archive: &DeviceArchive) {
    let filter = devices::normalize_wall_filter(ui.get_screen_wall_filter_index());
    let page = archive.wall(filter, devices::current_unix());
    let tiles: Vec<ScreenWallTile> = page
        .tiles
        .iter()
        .map(|tile| ScreenWallTile {
            name: tile.name.as_str().into(),
            device_id: tile.display_id.as_str().into(),
            group: tile.group_label.as_str().into(),
            trusted: tile.trusted,
            kind: tile.kind,
            tint: wall_tint(tile.tint),
        })
        .collect();
    ui.set_screen_wall_tiles(std::rc::Rc::new(slint::VecModel::from(tiles)).into());
    ui.set_screen_wall_filter_index(page.filter);
    ui.set_screen_wall_filter_label(
        devices::WALL_FILTER_LABELS[usize::from(page.filter == devices::WALL_FILTER_TRUSTED)]
            .into(),
    );
    ui.set_screen_wall_status(page.status.as_str().into());
    ui.set_screen_wall_metrics(page.metrics.as_str().into());
}

/// 屏幕墙占位画面色调（按头像类型）：手机 / 桌面 / 笔记本 / 平板。
fn wall_tint(tint: i32) -> slint::Color {
    match tint {
        1 => slint::Color::from_rgb_u8(0xDB, 0xEA, 0xFE),
        2 => slint::Color::from_rgb_u8(0xE0, 0xE7, 0xFF),
        3 => slint::Color::from_rgb_u8(0xD1, 0xFA, 0xE5),
        _ => slint::Color::from_rgb_u8(0xFE, 0xF3, 0xC7),
    }
}
