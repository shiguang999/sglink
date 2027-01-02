// SPDX-License-Identifier: AGPL-3.0-or-later
//! 远程会话的数据面接线：被控端 `HostSession` 启动 + 控制端输入通道。
//!
//! - [`FlowInputChannel`]：UI 线程 → 控制端会话任务的输入事件通道
//!   （`Arc<Mutex<Option<UnboundedSender<InputEvent>>>>`）。
//! - [`NoopInjector`]：无辅助功能权限时的降级注入器（接受并忽略事件，画面仍可传输）。
//! - [`HostInjector`]：`EnigoInjector` / `NoopInjector` 二选一（`HostSession` 的泛型
//!   参数需要单一具体类型）。
//! - [`run_host_session`]：入站连接 → `XcapFrameSource`（1280×720）→ `StreamSender`
//!   → `HostSession::run`（收 `InputEvent` → 映射 → 注入）。
//! - [`tap_event`] / [`key_events`]：镜像窗口回调 → `InputEvent`。
//!
//! 采集目标选 **1280×720**：`sglink-media` README 实测 xcap 2560×1440 单帧约 0.5 s
//! （转换约 0.8 s），降到 720p 可显著减轻采集/编码/带宽压力；输入映射仍用桌面
//! **原始像素**尺寸（`EnigoInjector::screen_size()`，失败时回退显示器枚举）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use sglink_flow::Connection;
use sglink_input::{DesktopInput, EnigoInjector, InputError, InputInjector};
use sglink_interconnect::channel::InputEvent;
use sglink_media::capture::list_monitors;
use sglink_media::{Resolution, VideoEncoderConfig, VideoSettings};
use sglink_stream::{HostSession, HostSessionConfig, StreamSender, XcapFrameSource};
use tokio::sync::mpsc::UnboundedSender;

/// 被控端采集/编码目标宽度（720p，见模块文档）。
pub const HOST_CAPTURE_WIDTH: u32 = 1280;
/// 被控端采集/编码目标高度（720p，见模块文档）。
pub const HOST_CAPTURE_HEIGHT: u32 = 720;
/// 被控端编码帧率（与采集目标一致）。
pub const HOST_FPS: u32 = 30;
/// 被控端采集的显示器下标（0 = 主显示器）。
pub const HOST_MONITOR_INDEX: usize = 0;

/// 控制端输入通道：UI 线程投递，控制端会话任务按帧/超时循环取出并 `send_input`。
///
/// `Connection` 由 `ControllerSession` 以 `&mut self` 串行使用，所以输入不直接由
/// UI 线程写连接，而是先入无界队列，由会话任务在两次 `recv_frame_timeout` 之间发送。
#[derive(Debug, Clone, Default)]
pub struct FlowInputChannel {
    sender: Arc<Mutex<Option<UnboundedSender<InputEvent>>>>,
    /// 「仅观看」：置位后控制端只接收画面，丢弃所有输入（不发送给被控端）。
    only_view: Arc<AtomicBool>,
}

impl FlowInputChannel {
    /// 新建空通道（尚未连接 flow 控制会话）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 控制端会话建立后登记发送端（覆盖旧会话）。
    pub fn install(&self, sender: UnboundedSender<InputEvent>) {
        *self.lock() = Some(sender);
    }

    /// UI 线程投递输入；没有 flow 控制会话（或会话已结束）时返回 `false`，
    /// 调用方据此回退旧 `LinkService` 输入路径。
    ///
    /// 「仅观看」置位时直接丢弃事件并返回 `false`（不会入队、不会发给对端）。
    pub fn send(&self, event: InputEvent) -> bool {
        if self.only_view() {
            return false;
        }
        match self.lock().as_ref() {
            Some(sender) => sender.send(event).is_ok(),
            None => false,
        }
    }

    /// 设置「仅观看」（可在会话中途切换：会话任务每轮都读这个原子标记）。
    pub fn set_only_view(&self, only_view: bool) {
        self.only_view.store(only_view, Ordering::SeqCst);
    }

    /// 当前是否处于「仅观看」。
    pub fn only_view(&self) -> bool {
        self.only_view.load(Ordering::SeqCst)
    }

    /// 当前是否登记了 flow 控制会话。
    pub fn is_active(&self) -> bool {
        self.lock().is_some()
    }

    /// 会话退出时清理：仅当登记的就是本会话的发送端，避免旧会话清掉新会话的通道。
    pub fn clear_if_current(&self, sender: &UnboundedSender<InputEvent>) {
        let mut guard = self.lock();
        if guard
            .as_ref()
            .is_some_and(|current| current.same_channel(sender))
        {
            *guard = None;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<UnboundedSender<InputEvent>>> {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// 镜像窗口点击 → `InputEvent::Tap`（归一化坐标，钳制到 `0.0..=1.0`）。
pub fn tap_event(x: f32, y: f32) -> InputEvent {
    InputEvent::Tap {
        x: clamp_unit(x),
        y: clamp_unit(y),
    }
}

/// 鼠标移动到（归一化坐标）→ `InputEvent::Move`（桌面被控端的拖动/悬停）。
pub fn move_event(x: f32, y: f32) -> InputEvent {
    InputEvent::Move {
        x: clamp_unit(x),
        y: clamp_unit(y),
    }
}

/// 鼠标按键 → `InputEvent::Button`（0 = 左键，1 = 右键，2 = 中键）。
pub fn button_event(button: u8, down: bool) -> InputEvent {
    InputEvent::Button { button, down }
}

/// 滚轮：Slint 的像素增量 → enigo 的滚轮刻度（一次 15° 刻度；这里按 40px ≈ 1 刻度换算，
/// 非零但不足一格的按 ±1 处理）。两轴都为 0 时返回 `None`。
pub fn wheel_event(delta_x: f32, delta_y: f32) -> Option<InputEvent> {
    fn notches(delta: f32) -> i32 {
        if delta == 0.0 || delta.is_nan() {
            return 0;
        }
        let n = (delta / 40.0).round() as i32;
        if n == 0 {
            if delta > 0.0 { 1 } else { -1 }
        } else {
            n
        }
    }
    let delta_x = notches(delta_x);
    let delta_y = notches(delta_y);
    if delta_x == 0 && delta_y == 0 {
        None
    } else {
        Some(InputEvent::Wheel { delta_x, delta_y })
    }
}

/// 键盘按键名 → `InputEvent::KeyName`（`name` 见 [`key_name_from_text`]）。
pub fn key_name_event(name: &str, down: bool) -> InputEvent {
    InputEvent::KeyName {
        name: name.to_string(),
        down,
    }
}

/// 把 Slint `KeyEvent.text` 映射为 DOM 风格键名：`KeyA`/`Digit1`/`Enter`/`Tab`/`Backspace`/`Escape`/
/// `Delete`/`Space`/标点键；控制字符 0x01–0x1A 视为 Ctrl+字母（`KeyA`…`KeyZ`）。非单字符返回 `None`。
pub fn key_name_from_text(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let name = match c {
        '\n' | '\r' => "Enter".to_string(),
        '\t' => "Tab".to_string(),
        '\u{8}' => "Backspace".to_string(),
        '\u{7f}' => "Delete".to_string(),
        '\u{1b}' => "Escape".to_string(),
        c if c.is_control() => {
            let n = c as u32;
            if (1..=26).contains(&n) {
                format!("Key{}", (b'A' + (n as u8 - 1)) as char)
            } else {
                return None;
            }
        }
        c if c.is_ascii_lowercase() => format!("Key{}", c.to_ascii_uppercase()),
        c if c.is_ascii_uppercase() => format!("Key{c}"),
        c if c.is_ascii_digit() => format!("Digit{c}"),
        ' ' => "Space".to_string(),
        '-' => "Minus".to_string(),
        '=' => "Equal".to_string(),
        '[' => "BracketLeft".to_string(),
        ']' => "BracketRight".to_string(),
        '\\' => "Backslash".to_string(),
        ';' => "Semicolon".to_string(),
        '\'' => "Quote".to_string(),
        '`' => "Backquote".to_string(),
        ',' => "Comma".to_string(),
        '.' => "Period".to_string(),
        '/' => "Slash".to_string(),
        _ => return None,
    };
    Some(name)
}

/// 镜像窗口系统按键 → 按下 + 抬起两条 `InputEvent::Key`。
///
/// 只发 `down: true` 会让对端 `HostSession`（enigo）一直按住该键；这里成对发送。
pub fn key_events(code: i32) -> [InputEvent; 2] {
    let code = u32::try_from(code).unwrap_or(0);
    [
        InputEvent::Key { code, down: true },
        InputEvent::Key { code, down: false },
    ]
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// 无输入注入权限（或后端不可用）时的降级注入器：接受并忽略所有事件。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopInjector;

impl InputInjector for NoopInjector {
    fn inject(&mut self, _event: &DesktopInput) -> Result<(), InputError> {
        Ok(())
    }
}

/// 被控端注入器：优先真实 enigo；无辅助功能权限时降级为 [`NoopInjector`]。
#[derive(Debug)]
pub enum HostInjector {
    /// 真实 enigo 注入（macOS 需要辅助功能权限）。
    Enigo(Box<EnigoInjector>),
    /// 无权限/后端不可用：画面照常传输，输入事件被忽略。
    Noop(NoopInjector),
}

impl InputInjector for HostInjector {
    fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError> {
        match self {
            Self::Enigo(injector) => injector.inject(event),
            Self::Noop(injector) => injector.inject(event),
        }
    }
}

/// 跑一次被控会话：`connection` 归 `HostSession` 所有，结束后关闭并返回。
///
/// 顺序处理：会话运行期间不再 `accept_incoming`，结束后由 presence 循环继续等待。
pub async fn run_host_session<F: Fn(String)>(connection: Connection, peer: &str, log: &F) {
    let transport = connection.transport_label();
    // 清晰度：屏幕宽度 ≥ 1920 时采集/编码 1080p（码率预算 8.5 Mbps），否则 720p。
    let monitors = list_monitors().unwrap_or_default();
    let (capture_width, capture_height, resolution) = choose_capture_resolution(&monitors);
    let source = match XcapFrameSource::with_target_size(
        HOST_MONITOR_INDEX,
        capture_width,
        capture_height,
    ) {
        Ok(source) => source,
        Err(error) => {
            log(format!(
                "[被控] 屏幕采集初始化失败：{error}；关闭来自 {peer} 的连接"
            ));
            let mut connection = connection;
            let _ = connection.close().await;
            return;
        }
    };
    // 1080p30：预算 8.5 Mbps（目标）/ 10 Mbps（上限）；720p30：4 / 5 Mbps —— 与采集目标尺寸一致。
    let resolved = VideoSettings::default()
        .with_resolution(resolution)
        .with_fps(HOST_FPS)
        .resolve();
    let sender = match StreamSender::from_config(VideoEncoderConfig::from_resolved(&resolved)) {
        Ok(sender) => sender,
        Err(error) => {
            log(format!(
                "[被控] 编码器初始化失败：{error}；关闭来自 {peer} 的连接"
            ));
            let mut connection = connection;
            let _ = connection.close().await;
            return;
        }
    };
    let (injector, screen_size) = build_injector(log);
    let session = match HostSession::new(connection, sender, source, injector, screen_size) {
        Ok(session) => session
            .with_config(host_session_config())
            .with_clipboard(Box::new(ArboardClipboard::new())),
        Err(error) => {
            log(format!("[被控] 会话初始化失败（{peer}）：{error}"));
            return;
        }
    };
    // P2-4 音频（对讲 / 系统声音）：被控端输入设备采集 → Opus → 控制端播放。
    // 系统声音 loopback：`SGLINK_AUDIO_INPUT` 指定虚拟声卡（macOS BlackHole / Windows VB-CABLE / Linux monitor）
    // 作为输入设备即可（不依赖平台 loopback API）；未设置 = 系统默认输入（麦克风）。
    let mut session = session;
    let selected = audio_input_device();
    match open_audio_input().and_then(|mut capture| {
        let name = capture.device_name().to_string();
        capture.start().map(|()| (capture, name))
    }) {
        Ok((capture, name)) => {
            let mut audio_config = host_session_config();
            audio_config.audio = Some(sglink_stream::HostAudioConfig::default());
            session = session
                .with_config(audio_config)
                .with_audio_source(Box::new(MicAudioSource { capture }));
            let source = if selected.is_some() {
                "SGLINK_AUDIO_INPUT 指定"
            } else {
                "默认输入设备"
            };
            log(format!("[被控] 已启用音频输入：{name}（{source}）"));
        }
        Err(error) => {
            log(format!("[被控] 音频输入不可用，跳过音频：{error}"));
            log(format!(
                "[被控] 可用输入设备：{}",
                audio_input_device_names()
            ));
        }
    }
    log(format!(
        "[被控] 开始向 {peer} 发送画面（{transport}，{capture_width}×{capture_height}@{HOST_FPS}，输入映射 {}×{}）",
        screen_size.0, screen_size.1
    ));
    match session.run().await {
        Ok(summary) => log(format!(
            "[被控] 与 {peer} 的会话结束：发送 {} 帧（跳过 {}），接收 {} 条输入（注入 {} 条），原因 {:?}",
            summary.frames_sent,
            summary.frames_skipped,
            summary.input_events,
            summary.desktop_events,
            summary.stop_reason
        )),
        Err(error) => log(format!("[被控] 与 {peer} 的会话异常结束：{error}")),
    }
    let _ = session.close().await;
}

/// 创建被控端注入器并返回输入映射用的桌面像素尺寸。
///
/// `EnigoInjector::new()` 成功就用（macOS 缺权限时可能弹系统授权提示）；失败只记日志
/// 并降级 [`NoopInjector`]，不放弃画面传输。输入映射尺寸优先取 enigo 报告的主屏像素
/// 尺寸（输入坐标系），失败时回退 xcap 显示器枚举，再回退采集目标尺寸。
/// 采集分辨率选择（按主显示器宽度）：≥ 1920 → 1080p（更清晰），否则 720p。
///
/// 返回 `(宽, 高, Resolution)`：前两者给 `XcapFrameSource::with_target_size`，
/// `Resolution` 给 `VideoSettings`（决定编码分辨率与码率预算）。
fn choose_capture_resolution(
    monitors: &[sglink_media::capture::MonitorInfo],
) -> (u32, u32, Resolution) {
    let width = monitors
        .get(HOST_MONITOR_INDEX)
        .map(|monitor| monitor.width)
        .unwrap_or(0);
    if width >= 1920 {
        (1920, 1080, Resolution::R1920x1080)
    } else {
        (
            HOST_CAPTURE_WIDTH,
            HOST_CAPTURE_HEIGHT,
            Resolution::R1280x720,
        )
    }
}

fn build_injector<F: Fn(String)>(log: &F) -> (HostInjector, (u32, u32)) {
    match EnigoInjector::new() {
        Ok(injector) => {
            let screen_size = match injector.screen_size() {
                Ok((width, height)) if width > 0 && height > 0 => (width, height),
                Ok((width, height)) => {
                    log(format!(
                        "[被控] 输入注入器报告的屏幕尺寸非法（{width}×{height}），改用显示器枚举"
                    ));
                    fallback_desktop_size(log)
                }
                Err(error) => {
                    log(format!(
                        "[被控] 查询输入屏幕尺寸失败：{error}，改用显示器枚举"
                    ));
                    fallback_desktop_size(log)
                }
            };
            (HostInjector::Enigo(Box::new(injector)), screen_size)
        }
        Err(error) => {
            log(format!(
                "[被控] 输入注入不可用：{error}；画面仍可传输（鼠标/键盘事件将被忽略）"
            ));
            (HostInjector::Noop(NoopInjector), fallback_desktop_size(log))
        }
    }
}

fn fallback_desktop_size<F: Fn(String)>(log: &F) -> (u32, u32) {
    match list_monitors() {
        Ok(monitors) => {
            if let Some(monitor) = monitors.first()
                && monitor.width > 0
                && monitor.height > 0
            {
                return (monitor.width, monitor.height);
            }
            log("[被控] 未找到可用显示器，输入映射尺寸回退为 1280×720".to_string());
        }
        Err(error) => log(format!(
            "[被控] 枚举显示器失败：{error}；输入映射尺寸回退为 1280×720"
        )),
    }
    (HOST_CAPTURE_WIDTH, HOST_CAPTURE_HEIGHT)
}

/// 被控端音频输入设备（环境变量 `SGLINK_AUDIO_INPUT`：设备名或设备 ID；未设置 = 系统默认输入）。
///
/// 系统声音 loopback 走虚拟声卡：macOS 用 BlackHole 2ch（系统输出 → BlackHole，多输出设备），
/// Windows 用 VB-CABLE（播放设备设为 CABLE Input），Linux 用 PulseAudio/PipeWire 的 monitor 源。
fn audio_input_device() -> Option<String> {
    audio_input_device_from(std::env::var("SGLINK_AUDIO_INPUT").ok())
}

/// [`audio_input_device`] 的纯函数部分（可单测）：空串/纯空白 → `None`。
fn audio_input_device_from(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 打开被控端音频输入（默认输入设备，或 `SGLINK_AUDIO_INPUT` 指定的设备）。
fn open_audio_input() -> Result<sglink_audio::MicCapture, sglink_audio::AudioError> {
    match audio_input_device() {
        Some(device) => sglink_audio::MicCapture::with_config(sglink_audio::CaptureConfig {
            device: Some(device),
            ..Default::default()
        }),
        None => sglink_audio::MicCapture::new(),
    }
}

/// 输入设备列表摘要（打日志用，帮助用户选 `SGLINK_AUDIO_INPUT`）。
fn audio_input_device_names() -> String {
    match sglink_audio::enumerate_inputs() {
        Ok(devices) => devices
            .iter()
            .map(|device| {
                if device.is_default {
                    format!("{}（默认）", device.name)
                } else {
                    device.name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("、"),
        Err(_) => "（枚举失败）".to_string(),
    }
}

/// 被控端的麦克风音频源（P2-4）：`sglink_audio::MicCapture` 适配成 `sglink_stream::AudioSource`。
struct MicAudioSource {
    capture: sglink_audio::MicCapture,
}

impl sglink_stream::AudioSource for MicAudioSource {
    fn next_audio(&mut self) -> Result<Option<sglink_audio::PcmFrame>, sglink_stream::StreamError> {
        // 阻塞到下一帧（默认 20ms 一帧）；采集错误按 StreamError::Audio 上抛，HostSession 会结束音频。
        match self.capture.recv_frame() {
            Ok(frame) => Ok(Some(frame)),
            Err(error) => Err(sglink_stream::StreamError::Audio(error)),
        }
    }
}

/// 被控端的剪贴板桥：控制端发来的 `InputEvent::Clipboard` → 写本机剪贴板（`arboard`）。
struct ArboardClipboard {
    clipboard: Option<arboard::Clipboard>,
}

impl ArboardClipboard {
    fn new() -> Self {
        Self { clipboard: None }
    }
}

impl sglink_stream::ClipboardBridge for ArboardClipboard {
    fn set_text(&mut self, text: &str) {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        match self.clipboard.as_mut() {
            Some(clipboard) => {
                if let Err(error) = clipboard.set_text(text.to_string()) {
                    crate::log_warn!("[被控] 写入剪贴板失败：{error}");
                }
            }
            None => crate::log_warn!("[被控] 剪贴板不可用，未写入控制端发来的文本"),
        }
    }

    fn get_text(&mut self) -> Option<String> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()?.get_text().ok()
    }
}

/// 被控会话配置：默认 `HostSessionConfig`（`max_frames = None`、`input_grace = 500ms`）。
pub fn host_session_config() -> HostSessionConfig {
    HostSessionConfig::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn input_channel_is_inactive_until_installed_and_clears_only_its_own_sender() {
        let channel = FlowInputChannel::new();
        assert!(!channel.is_active());
        assert!(!channel.send(tap_event(0.5, 0.5)));

        let (first, mut first_rx) = unbounded_channel();
        channel.install(first.clone());
        assert!(channel.is_active());
        assert!(channel.send(tap_event(0.25, 0.75)));
        assert_eq!(
            first_rx.try_recv().expect("first tap"),
            InputEvent::Tap { x: 0.25, y: 0.75 }
        );

        // 新会话覆盖通道；旧会话退出时不能清掉新通道。
        let (second, mut second_rx) = unbounded_channel();
        channel.install(second.clone());
        channel.clear_if_current(&first);
        assert!(channel.is_active());
        assert!(channel.send(tap_event(0.1, 0.2)));
        assert!(first_rx.try_recv().is_err());
        assert_eq!(
            second_rx.try_recv().expect("second tap"),
            InputEvent::Tap { x: 0.1, y: 0.2 }
        );

        channel.clear_if_current(&second);
        assert!(!channel.is_active());
        assert!(!channel.send(tap_event(0.5, 0.5)));
    }

    #[test]
    fn only_view_drops_input_events_even_when_a_session_is_installed() {
        let channel = FlowInputChannel::new();
        let (sender, mut receiver) = unbounded_channel();
        channel.install(sender);
        assert!(channel.send(tap_event(0.4, 0.6)));
        assert!(receiver.try_recv().is_ok());

        channel.set_only_view(true);
        assert!(channel.only_view());
        assert!(channel.is_active(), "仅观看不应断开输入通道");
        assert!(!channel.send(tap_event(0.4, 0.6)), "仅观看必须拒绝发送");
        assert!(!channel.send(key_events(4)[0].clone()));
        assert!(receiver.try_recv().is_err(), "事件不应入队");

        // 取消「仅观看」后恢复发送（可在会话中途切换）。
        channel.set_only_view(false);
        assert!(channel.send(tap_event(0.1, 0.2)));
        assert_eq!(
            receiver.try_recv().expect("恢复后的点击"),
            InputEvent::Tap { x: 0.1, y: 0.2 }
        );

        // 默认不是仅观看。
        assert!(!FlowInputChannel::new().only_view());
    }

    #[test]
    fn wheel_pixels_convert_to_notches() {
        assert_eq!(
            wheel_event(0.0, 40.0),
            Some(InputEvent::Wheel {
                delta_x: 0,
                delta_y: 1
            })
        );
        assert_eq!(
            wheel_event(0.0, -80.0),
            Some(InputEvent::Wheel {
                delta_x: 0,
                delta_y: -2
            })
        );
        assert_eq!(
            wheel_event(5.0, 0.0),
            Some(InputEvent::Wheel {
                delta_x: 1,
                delta_y: 0
            })
        );
        assert_eq!(wheel_event(0.0, 0.0), None);
        assert_eq!(wheel_event(f32::NAN, 0.0), None);
    }

    #[test]
    fn key_text_maps_to_dom_style_key_names() {
        assert_eq!(key_name_from_text("a"), Some("KeyA".to_string()));
        assert_eq!(key_name_from_text("Z"), Some("KeyZ".to_string()));
        assert_eq!(key_name_from_text("7"), Some("Digit7".to_string()));
        assert_eq!(key_name_from_text("\n"), Some("Enter".to_string()));
        assert_eq!(key_name_from_text("\t"), Some("Tab".to_string()));
        assert_eq!(key_name_from_text("\u{1b}"), Some("Escape".to_string()));
        assert_eq!(key_name_from_text("\u{3}"), Some("KeyC".to_string()));
        assert_eq!(key_name_from_text("-"), Some("Minus".to_string()));
        assert_eq!(key_name_from_text("ab"), None);
        assert_eq!(key_name_from_text("中"), None);
    }

    #[test]
    fn tap_event_clamps_coordinates_into_unit_range() {
        assert_eq!(tap_event(0.5, 0.25), InputEvent::Tap { x: 0.5, y: 0.25 });
        assert_eq!(tap_event(-1.0, 2.0), InputEvent::Tap { x: 0.0, y: 1.0 });
        assert_eq!(
            tap_event(f32::NAN, f32::INFINITY),
            InputEvent::Tap { x: 0.0, y: 1.0 }
        );
        assert_eq!(
            tap_event(f32::NEG_INFINITY, f32::NAN),
            InputEvent::Tap { x: 0.0, y: 0.0 }
        );
    }

    #[test]
    fn key_events_send_press_then_release_for_the_same_keycode() {
        assert_eq!(
            key_events(4),
            [
                InputEvent::Key {
                    code: 4,
                    down: true
                },
                InputEvent::Key {
                    code: 4,
                    down: false
                },
            ]
        );
        assert_eq!(
            key_events(187),
            [
                InputEvent::Key {
                    code: 187,
                    down: true
                },
                InputEvent::Key {
                    code: 187,
                    down: false
                },
            ]
        );
        // 负值不会回绕成巨大 keycode。
        assert_eq!(
            key_events(-1),
            [
                InputEvent::Key {
                    code: 0,
                    down: true
                },
                InputEvent::Key {
                    code: 0,
                    down: false
                },
            ]
        );
    }

    #[test]
    fn noop_injector_accepts_events_without_side_effects() {
        let mut noop = NoopInjector;
        let events =
            sglink_input::map_interconnect_event(&InputEvent::Tap { x: 0.5, y: 0.5 }, 1280, 720);
        assert_eq!(events.len(), 3);
        noop.inject_all(&events).expect("noop injector never fails");
        let mut host = HostInjector::Noop(NoopInjector);
        host.inject_all(&events).expect("host noop never fails");
    }

    #[test]
    fn host_session_config_has_no_frame_limit() {
        let config = host_session_config();
        assert_eq!(config.max_frames, None);
        assert_eq!(config.input_grace, std::time::Duration::from_millis(500));
    }

    #[test]
    fn capture_resolution_uses_1080p_for_wide_monitors() {
        let monitor = |width: u32, height: u32| sglink_media::capture::MonitorInfo {
            id: 0,
            name: "m".to_string(),
            width,
            height,
            x: None,
            y: None,
            scale_factor: None,
            rotation: None,
            is_primary: Some(true),
            is_builtin: None,
        };
        assert_eq!(
            choose_capture_resolution(&[monitor(2560, 1440)]),
            (1920, 1080, Resolution::R1920x1080)
        );
        assert_eq!(
            choose_capture_resolution(&[monitor(1280, 720)]),
            (
                HOST_CAPTURE_WIDTH,
                HOST_CAPTURE_HEIGHT,
                Resolution::R1280x720
            )
        );
        // 没有显示器枚举信息 → 回退 720p。
        assert_eq!(
            choose_capture_resolution(&[]),
            (
                HOST_CAPTURE_WIDTH,
                HOST_CAPTURE_HEIGHT,
                Resolution::R1280x720
            )
        );
    }

    #[test]
    fn audio_input_device_env_is_trimmed_and_blank_means_default() {
        assert_eq!(audio_input_device_from(None), None);
        assert_eq!(audio_input_device_from(Some(String::new())), None);
        assert_eq!(audio_input_device_from(Some("   ".to_string())), None);
        assert_eq!(
            audio_input_device_from(Some("  BlackHole 2ch ".to_string())),
            Some("BlackHole 2ch".to_string())
        );
    }
}
