// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设置页（网络 / 仅观看）与 IP 连接页（监听网卡 / 端口）的回调。

use crate::MainWindow;
use sglink_ui::lan_ifaces;
use sglink_ui::link_service::local_lan_ip;
use sglink_ui::remote_flow::{self, LanListenerHandle, PresenceHandle};
use sglink_ui::remote_session::FlowInputChannel;
use sglink_ui::settings::{self, ConnectMode, NetworkSettings};
use sglink_ui::{log_info, log_warn};
use slint::ComponentHandle as _;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 注册「仅观看」、LAN 监听网卡/端口、设置 → 网络 的保存/取消回调。
pub(super) fn register_callbacks(
    window: &MainWindow,
    network_settings: Arc<Mutex<NetworkSettings>>,
    network_settings_path: PathBuf,
    flow_input: FlowInputChannel,
    lan_listener: LanListenerHandle,
    presence: PresenceHandle,
    interfaces: Vec<lan_ifaces::LanIface>,
) {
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
}
