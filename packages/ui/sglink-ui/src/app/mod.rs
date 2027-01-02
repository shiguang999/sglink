// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面（Rust + Slint）：设备首页 / 互联页；应用装配（入口、状态初始化、回调接线与定时刷新）。
//!
//! 设计稿见 docs/design/mockups/。本程序目前是 P1 骨架：
//! - 显示真实设备 ID（sglink-identity）
//! - 「启动互联」按钮驱动 sglink-interconnect 的监听状态（P1 只做状态展示）
//! - 「远程 → ID 连接」走 `sglink-flow`（`/ws` 信令 + 四级回落）；IP 连接走
//!   `sglink-flow` 的 L1 局域网直连（9587/TCP + 6 位连接码握手），与被控端的
//!   `LanListener` 配对；两者成功后共用同一套 `ControllerSession` 收帧/输入循环
//! - 后续接 QUIC/回环链路、镜像窗口

mod accounts;
mod devices;
mod identity;
mod interconnect;
mod mirror;
mod remote;
mod session;
mod settings;

use crate::{ChatBubble, FileLine, LanIface, LogLine, MainWindow, MirrorWindow, RecentCard};
use sglink_ui::devices::{self as core_devices, DeviceArchive};
use sglink_ui::identity_store;
use sglink_ui::lan_ifaces;
use sglink_ui::link_service::{LinkService, local_lan_ip};
use sglink_ui::logging;
use sglink_ui::remote_flow::{self, RemoteFlowState};
use sglink_ui::remote_session::FlowInputChannel;
use sglink_ui::settings::{self as core_settings, NetworkSettings};
use sglink_ui::{log_info, log_warn};
use slint::ComponentHandle as _;
use std::sync::{Arc, Mutex};
use std::time::Instant;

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

/// 启动界面：初始化身份 / 设置 / 设备档案与后台线程，注册回调并进入 Slint 事件循环。
pub(crate) fn run() -> Result<(), slint::PlatformError> {
    // 文件日志（安装目录 `logs/`），供用户安装后实机验证时把日志目录发回。
    // 放在最前面：身份/配置读取失败等最早期的信息也要落到文件里。
    logging::init();
    // 设备身份：首次启动随机生成并持久化（~/.config/sglink）；不再是固定种子。
    let config_dir = sglink_ui::identity_store::config_dir();
    // 设置 → 网络（settings.json，与身份/连接码同目录）。文件缺失 = 默认值；
    // 损坏 / 非法字段由 NetworkSettings::load 记 warn 并回退默认值（合法字段保留）。
    let network_settings_path = core_settings::settings_path(&config_dir);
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
    devices::refresh_devices(&window, &device_archive);
    // IP 连接页的真实近期地址（空 = 空态）。
    devices::refresh_lan_recent(&window, &startup_settings);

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

    // 远程页本机身份回调（重新生成 / 复制 / 编辑连接码与密码）。
    identity::register_callbacks(
        &window,
        short_id.clone(),
        config_dir.clone(),
        lan_listener.clone(),
        presence.clone(),
    );
    // 设置页 / IP 连接页回调（仅观看、监听网卡/端口、网络设置保存/取消）。
    settings::register_callbacks(
        &window,
        network_settings.clone(),
        network_settings_path.clone(),
        flow_input.clone(),
        lan_listener.clone(),
        presence.clone(),
        interfaces.clone(),
    );
    // 互联页（旧 LinkService 链路）回调。
    interconnect::register_callbacks(
        &window,
        service.clone(),
        remote_state.clone(),
        device_archive.clone(),
        id_hex.clone(),
    );

    // 账号信息（P1：本地用户名 + 自建服务器地址；登录态在 P4 接账号服务）
    // 连接码：由设备 ID 派生 6 位数字（手机端填同一个即可经服务器跨网配对）
    let code_source: String = id_hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let code_seed = u32::from_str_radix(&code_source[..8.min(code_source.len())], 16).unwrap_or(0);
    window.set_relay_room(format!("{:06}", code_seed % 1_000_000).into());
    // 信令服务器 = 启动时生效值（SGLINK_SERVER_ADDRESS 或 settings.json；默认 api.sglink.jdouzi.net:9585）。
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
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
    let account_context = accounts::init(
        &window,
        config_dir.clone(),
        local_device_id.clone(),
        network_settings.clone(),
    );
    accounts::register_callbacks(&window, account_context);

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
    let connect_context = remote::ConnectContext {
        service: service.clone(),
        remote_state: remote_state.clone(),
        mirror: mirror.as_weak(),
        flow_input: flow_input.clone(),
        local_device_id: local_device_id.clone(),
        devices: device_archive.clone(),
        network_settings: network_settings.clone(),
        settings_path: network_settings_path.clone(),
    };
    remote::register_callbacks(
        &window,
        connect_context.clone(),
        remote_state.clone(),
        presence.clone(),
    );
    devices::register_callbacks(&window, device_archive.clone(), connect_context.clone());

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
                            devices::refresh_devices(&ui, &archive_for_timer);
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

    mirror::register_callbacks(
        &window,
        &mirror,
        service.clone(),
        remote_state.clone(),
        flow_input.clone(),
    );

    // 自动化/截图用：SGLINK_OPEN_REMOTE_TAB=1 启动即打开「远程 → IP 连接」。
    if let Ok(tab) = std::env::var("SGLINK_OPEN_REMOTE_TAB")
        && let Ok(tab) = tab.parse::<i32>()
    {
        window.set_remote_tab(tab);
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
            window.set_screen_wall_filter_index(core_devices::WALL_FILTER_TRUSTED);
            devices::refresh_devices(&window, &device_archive);
        }
    }

    window.set_battery("86%".into());
    window.set_transport("局域网 · 5 GHz".into());
    // 初始窗口大小：1180×740（逻辑像素）。show 时 Slint 按布局 preferred 设大小（精简文案后布局 preferred 变小 →
    // 会被 min-width 900 压窄），所以在事件循环启动后（首次 tick）显式设一次；之后用户仍可自由拖拽缩放。
    {
        let window_weak = window.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(80), move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.window()
                    .set_size(slint::WindowSize::Logical(slint::LogicalSize::new(
                        1180.0, 740.0,
                    )));
            }
        });
    }
    window.run()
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
    ui.set_public_enabled(remote_snapshot.presence_enabled);
    ui.set_public_online(remote_snapshot.presence_online);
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
    let now = core_devices::current_unix();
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
