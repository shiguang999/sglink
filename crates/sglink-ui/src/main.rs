// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面（Rust + Slint）：设备首页 / 互联页。
//!
//! 设计稿见 docs/design/mockups/。本程序目前是 P1 骨架：
//! - 显示真实设备 ID（sglink-identity）
//! - 「启动互联」按钮驱动 sglink-interconnect 的监听状态（P1 只做状态展示）
//! - 后续接 QUIC/回环链路、镜像窗口

// Slint 生成代码不实现 Debug；workspace 的 missing_debug_implementations 会让 -D warnings 失败
#![allow(missing_debug_implementations)]

slint::include_modules!();

use sglink_ui::frame;
use sglink_ui::link_service::LinkService;
use sglink_ui::video;

use std::sync::Arc;

fn main() -> Result<(), slint::PlatformError> {
    // 设备身份：用固定种子生成稳定 ID（P1 尚未接 sglink-ffi 的持久化身份）
    let seed = [7u8; 32];
    let key = sglink_identity::DeviceKey::from_seed(seed);
    let id_hex = key.device_id().to_hex();
    let short_id = format!(
        "{} {} {}",
        id_hex[0..3].to_uppercase(),
        id_hex[3..6].to_uppercase(),
        id_hex[6..9].to_uppercase()
    );

    let window = MainWindow::new()?;
    window.set_local_id(short_id.as_str().into());

    // 互联监听：真正调用 sglink-interconnect（TCP 19222 + 帧通道）
    let service = Arc::new(LinkService::new());
    let device_id = id_hex.clone();
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        window.on_toggle_listen(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            if service.snapshot().listening {
                service.stop();
            } else {
                service.start(19222, device_id.clone());
            }
            refresh(&ui, &service);
        });
    }
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        window.on_allow_firewall(move || {
            service.log(
                "防火墙：请以管理员执行 enable-firewall.ps1（TCP 19222 / UDP 1716 / UDP 19223）",
            );
            if let Some(ui) = window_weak.upgrade() {
                refresh(&ui, &service);
            }
        });
    }
    // 定时刷新（Slint 属性只能在 UI 线程写，后台线程只更新内部状态）
    {
        let window_weak = window.as_weak();
        let service = service.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(400),
            move || {
                if let Some(ui) = window_weak.upgrade() {
                    refresh(&ui, &service);
                }
            },
        );
        std::mem::forget(timer);
    }

    // 镜像窗口：P1 先展示骨架（P2 接 MediaProjection → H.264 → QUIC）
    let mirror = MirrorWindow::new()?;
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
    // 网络收到的镜像帧优先于本地测试图案
    let service_for_mirror = service.clone();
    // 镜像窗口：验证完整编解码链路（YUV420 → H.264 编码 → 解码 → RGBA → Slint 图像）。
    // 真实链路（Android MediaProjection 采集）接入后，把「生成帧」换成「接收帧」即可。
    {
        let mirror_weak = mirror.as_weak();
        let fps_counter = std::rc::Rc::new(std::cell::RefCell::new(frame::FpsCounter::new()));
        let tick = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let encoder = std::rc::Rc::new(std::cell::RefCell::new(
            openh264::encoder::Encoder::new().ok(),
        ));
        let decoder = std::rc::Rc::new(std::cell::RefCell::new(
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
                let current = tick.get().wrapping_add(1);
                tick.set(current);
                let yuv = video::YuvFrame::test_pattern(320, 568, current);
                let _ = current;

                // 1) 优先使用对端通过链路上传的 H.264 帧
                if let Some(frame) = service_for_mirror.take_media() {
                    m.set_stat(format!("{}x{} · H.264", frame.width, frame.height).into());
                    let _ = frame.codec;
                    let mut guard = decoder.borrow_mut();
                    let Some(dec) = guard.as_mut() else { return };
                    if let Ok(Some(decoded)) = video::decode_frame(dec, &frame.payload) {
                        m.set_frame(frame::to_image(
                            &decoded.rgba,
                            decoded.width,
                            decoded.height,
                        ));
                        if let Some(fps) = fps_counter.borrow_mut().tick() {
                            m.set_fps(format!("{fps:.0} fps · 网络镜像").into());
                        }
                    }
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
                refresh(&ui, &service);
            }
        });
    }

    window.set_battery("86%".into());
    window.set_transport("局域网 · 5 GHz".into());
    window.run()
}

fn refresh(ui: &MainWindow, service: &LinkService) {
    let snapshot = service.snapshot();
    ui.set_listening(snapshot.listening);
    ui.set_listen_port(i32::from(snapshot.port));
    ui.set_connected(snapshot.connected);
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
}
