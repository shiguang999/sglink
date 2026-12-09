// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面（Rust + Slint）：设备首页 / 互联页。
//!
//! 设计稿见 docs/design/mockups/。本程序目前是 P1 骨架：
//! - 显示真实设备 ID（sglink-identity）
//! - 「启动互联」按钮驱动 sglink-interconnect 的监听状态（P1 只做状态展示）
//! - 后续接 QUIC/回环链路、镜像窗口

slint::include_modules!();

use std::sync::{Arc, Mutex};

fn main() -> Result<(), slint::PlatformError> {
    // 设备身份：用固定种子生成稳定 ID（P1 尚未接 sglink-ffi 的持久化身份）
    let seed = [7u8; 32];
    let key = sglink_identity::DeviceKey::from_seed(seed);
    let id_hex = key.device_id().to_hex();
    let short_id = format!(
        "{} {} {}",
        &id_hex[0..3].to_uppercase(),
        &id_hex[3..6].to_uppercase(),
        &id_hex[6..9].to_uppercase()
    );

    let window = MainWindow::new()?;
    window.set_local_id(short_id.as_str().into());

    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    // 启动/停止互联监听：P1 仅做状态切换与日志（真实监听在 P2 接 sglink-interconnect）
    {
        let window_weak = window.as_weak();
        let logs = logs.clone();
        window.on_toggle_listen(move || {
            let Some(ui) = window_weak.upgrade() else { return };
            let listening = !ui.get_listening();
            ui.set_listening(listening);
            if listening {
                ui.set_listen_port(19222);
                logs.lock().unwrap().push("互联监听已启动: TCP 19222".into());
            } else {
                ui.set_listen_port(0);
                logs.lock().unwrap().push("已停止互联监听".into());
            }
            sync_logs(&ui, &logs);
        });
    }
    {
        let window_weak = window.as_weak();
        let logs = logs.clone();
        window.on_allow_firewall(move || {
            logs.lock().unwrap().push(
                "防火墙：请在安装目录执行 enable-firewall.ps1（P1 仅提示）".into(),
            );
            if let Some(ui) = window_weak.upgrade() {
                sync_logs(&ui, &logs);
            }
        });
    }

    window.set_battery("86%".into());
    window.set_transport("局域网 · 5 GHz".into());
    window.run()
}

fn sync_logs(ui: &MainWindow, logs: &Arc<Mutex<Vec<String>>>) {
    let lines: Vec<LogLine> = logs
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .map(|text| LogLine { text: text.into() })
        .collect();
    let model = std::rc::Rc::new(slint::VecModel::from(lines));
    ui.set_logs(model.into());
}
