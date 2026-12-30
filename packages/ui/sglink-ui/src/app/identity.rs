// SPDX-License-Identifier: AGPL-3.0-or-later
//! 远程页：本机 ID / 连接码 / 固定密码 / 临时密码的复制与编辑回调。

use crate::MainWindow;
use sglink_ui::identity_store;
use sglink_ui::log_info;
use sglink_ui::remote_flow::{LanListenerHandle, PresenceHandle};
use slint::ComponentHandle as _;

use std::path::PathBuf;

/// 注册本机身份相关回调：重新生成固定/临时密码、复制本机 ID/地址/密码、编辑固定密码。
pub(super) fn register_callbacks(
    window: &MainWindow,
    short_id: String,
    config_dir: PathBuf,
    lan_listener: LanListenerHandle,
    presence: PresenceHandle,
) {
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
}

/// 复制文本到系统剪贴板（arboard）。失败返回可展示的中文原因（不 panic）。
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("剪贴板不可用（{error}）"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|error| format!("写入剪贴板失败（{error}）"))
}
