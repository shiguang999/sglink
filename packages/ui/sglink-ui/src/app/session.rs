// SPDX-License-Identifier: AGPL-3.0-or-later
//! 控制端会话循环：`ControllerSession` 收帧 → 镜像窗口；镜像输入经通道回传。

use sglink_flow::{Connection, FlowClient};
use sglink_stream::{ControllerSession, StreamError};
use sglink_ui::frame;
use sglink_ui::link_service::LinkService;
use sglink_ui::remote_flow::{FlowSessionToken, RemoteFlowState};
use sglink_ui::{log_error, log_info, log_warn};
use slint::ComponentHandle as _;

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::remote::{FlowUi, update_remote_ui};

/// 连接成功后的公共控制端会话（ID 模式与 IP/LAN 模式共用）：
/// `ControllerSession` 收帧 → YUV→RGBA → `MirrorWindow`；镜像窗口输入经
/// `FlowInputChannel` 发回对端；直到对端关闭/出错/取消。
///
/// `client`：ID 模式的 `FlowClient`（保活 `/ws` 信令，结束时关闭）；LAN 模式为 `None`。
/// `device_name`：镜像窗口显示的对端名称。
pub(super) async fn run_controller_session(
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
    // P2-4 音频：被控端麦克风 → Opus → 控制端扬声器播放（扬声器不可用时跳过）。
    let playback: Option<sglink_audio::SpeakerPlayback> = match sglink_audio::SpeakerPlayback::new()
    {
        Ok(playback) => Some(playback),
        Err(error) => {
            log_warn!("[远程] 扬声器不可用，跳过音频播放：{error}");
            None
        }
    };
    let mut opus_decoder: Option<sglink_audio::OpusDecoder> = None;
    // P2-6 录制 MP4：按钮请求录制时，把当前帧用 OpenH264 重编码为 Annex-B → Mp4Recorder。
    let mut record_encoder: Option<openh264::encoder::Encoder> = None;
    let mut recorder: Option<sglink_ui::record::Mp4Recorder> = None;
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
                // P2-6 录制 MP4：录制中 → 重编码当前帧并写入；停止 → 收尾。
                if sglink_ui::record::is_record_requested() {
                    if record_encoder.is_none() {
                        record_encoder = openh264::encoder::Encoder::new().ok();
                    }
                    if let Some(encoder) = record_encoder.as_mut() {
                        let yuv = sglink_ui::video::YuvFrame {
                            width: frame.yuv.width,
                            height: frame.yuv.height,
                            y: frame.yuv.y.clone(),
                            u: frame.yuv.u.clone(),
                            v: frame.yuv.v.clone(),
                        };
                        if let Ok(annexb) = sglink_ui::video::encode_frame(encoder, &yuv) {
                            if recorder.is_none()
                                && let Some((sps, pps)) = sglink_ui::record::find_sps_pps(&annexb)
                            {
                                let path = sglink_ui::record::default_record_path();
                                match sglink_ui::record::Mp4Recorder::create(
                                    &path,
                                    u16::try_from(frame.width).unwrap_or(0),
                                    u16::try_from(frame.height).unwrap_or(0),
                                    30,
                                    &sps,
                                    &pps,
                                ) {
                                    Ok(created) => {
                                        log_info!("[远程] 开始录制：{}", path.display());
                                        recorder = Some(created);
                                    }
                                    Err(error) => {
                                        log_warn!("[远程] 录制启动失败：{error}");
                                        sglink_ui::record::set_record_request(false);
                                    }
                                }
                            }
                            if let Some(active) = recorder.as_mut() {
                                let _ = active
                                    .push_annexb(&annexb, sglink_ui::record::contains_idr(&annexb));
                            }
                        }
                    }
                } else if let Some(active) = recorder.take() {
                    match active.finish() {
                        Ok(frames) => log_info!("[远程] 录制结束：{frames} 帧"),
                        Err(error) => log_warn!("[远程] 录制收尾失败：{error}"),
                    }
                    record_encoder = None;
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
                sglink_interconnect::channel::LinkMessage::Displays(displays),
            ))) => {
                // P2-2 多显示器：被控端发来的显示器列表 → 画面窗口「显示器 n/N」按钮。
                let count = i32::try_from(displays.len()).unwrap_or(1).max(1);
                log_info!("[远程] 对端显示器列表：{} 个", displays.len());
                let mirror = mirror.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(m) = mirror.upgrade() {
                        m.set_display_count(count);
                        m.set_display_index(0);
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
            Ok(Some(sglink_stream::Incoming::Audio(frame))) => {
                // P2-4 音频：Opus 包 → 解码 PCM → 入队扬声器。
                if opus_decoder.is_none() {
                    opus_decoder = sglink_audio::OpusDecoder::new(frame.config).ok();
                }
                if let Some(decoder) = opus_decoder.as_mut() {
                    let out_len = frame.config.samples_per_frame();
                    match decoder.decode(Some(&frame.packet), out_len) {
                        Ok(samples) => match sglink_audio::PcmFrame::new(frame.config, samples) {
                            Ok(pcm) => {
                                if let Some(playback) = playback.as_ref()
                                    && let Err(error) = playback.enqueue_frame(&pcm)
                                {
                                    log_warn!("[远程] 音频入队失败：{error}");
                                }
                            }
                            Err(error) => log_warn!("[远程] 音频帧尺寸不符：{error}"),
                        },
                        Err(error) => log_warn!("[远程] 音频解码失败：{error}"),
                    }
                }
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
    // 会话结束：录制中则收尾。
    if let Some(active) = recorder.take() {
        match active.finish() {
            Ok(frames) => log_info!("[远程] 录制结束（会话断开）：{frames} 帧"),
            Err(error) => log_warn!("[远程] 录制收尾失败：{error}"),
        }
        sglink_ui::record::set_record_request(false);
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
