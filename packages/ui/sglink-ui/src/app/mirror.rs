// SPDX-License-Identifier: AGPL-3.0-or-later
//! 镜像窗口：指针 / 键盘 / 滚轮 / 画质 / 截图 / 相对鼠标回调，测试图案定时器与坐标换算。

use crate::{MainWindow, MirrorWindow};
use sglink_ui::frame;
use sglink_ui::link_service::LinkService;
use sglink_ui::remote_flow::RemoteFlowState;
use sglink_ui::remote_session::FlowInputChannel;
use sglink_ui::video;
use sglink_ui::{log_info, log_warn};
use slint::ComponentHandle as _;

use std::sync::Arc;

/// 注册镜像窗口的全部回调与启动时打开镜像窗口的自动化开关。
pub(super) fn register_callbacks(
    window: &MainWindow,
    mirror: &MirrorWindow,
    service: Arc<LinkService>,
    remote_state: RemoteFlowState,
    flow_input: FlowInputChannel,
) {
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

    // 录制 MP4（P2-6）：画面窗口「录制/停止录制」→ 置位录制请求（run_controller_session 每帧检查）。
    mirror.on_frame_record(move |on: bool| {
        sglink_ui::record::set_record_request(on);
        log_info!("[远程] 录制请求：{}", if on { "开始" } else { "停止" });
    });

    // 多显示器（P2-2）：点「显示器 n/N」→ InputEvent::SelectDisplay（被控端切换采集显示器）。
    {
        let flow_input = flow_input.clone();
        mirror.on_frame_display(move |index: i32| {
            if flow_input.is_active() {
                let _ = flow_input.send(sglink_interconnect::channel::InputEvent::SelectDisplay {
                    index: u32::try_from(index).unwrap_or(0),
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
