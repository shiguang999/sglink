// SPDX-License-Identifier: AGPL-3.0-or-later
//! 互联页（旧 `LinkService` 链路）：概览卡片、Tab、聊天、中继、监听与防火墙提示的回调。

use crate::MainWindow;
use sglink_ui::devices::DeviceArchive;
use sglink_ui::link_service::LinkService;
use sglink_ui::remote_flow::RemoteFlowState;
use slint::ComponentHandle as _;
use std::sync::Arc;

use super::refresh;

/// 注册互联页的全部回调（卡片排序/隐藏、聊天、旧中继、监听开关、传输方式）。
pub(super) fn register_callbacks(
    window: &MainWindow,
    service: Arc<LinkService>,
    remote_state: RemoteFlowState,
    device_archive: DeviceArchive,
    id_hex: String,
) {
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
}
