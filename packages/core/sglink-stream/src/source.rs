// SPDX-License-Identifier: AGPL-3.0-or-later
//! 帧源：把测试图案 / xcap 屏幕采集适配成 [`crate::HostSession`] 的输入。
//!
//! [`FrameSource::next_frame`] 每次返回下一帧 I420（[`YuvFrame`]）；`Ok(None)` 表示
//! **帧源耗尽**（例如 [`TestPatternSource`] 的 N 帧已发完）。持续采集的帧源
//! （如 [`XcapFrameSource`]）永远不会返回 `Ok(None)`，由会话的
//! `max_frames` / 连接关闭 / 调用方取消结束。
//!
//! 帧尺寸必须与 `VideoEncoder` 的配置一致；`HostSession` 会把不匹配的帧交给
//! 编码器，由编码器返回 [`StreamError::Media`]（不会悄悄缩放）。

use sglink_media::YuvFrame;
use sglink_media::capture::ScreenCapture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::error::StreamError;

/// 会话的帧来源：每次调用取下一帧 I420 画面。
///
/// 这是一个**同步** trait（屏幕采集 / 测试图案都在本地同步生成帧）；异步发送、
/// 帧率节奏与输入处理由 [`crate::HostSession::run`] 负责。
///
/// 约定：
///
/// - `Ok(Some(frame))`：拿到下一帧；
/// - `Ok(None)`：帧源耗尽（一次性的测试图案 / 预录帧）；
/// - `Err(_)`：帧源失败（采集权限、设备错误、测试源参数非法等）。
///
/// trait 要求 `Send`，这样 `HostSession` 可以放进 `tokio::spawn` 的任务中
/// （`HostSession` 本身不强制 `Send`；需要跨任务时由调用方保证）。
pub trait FrameSource: Send {
    /// 取下一帧；`Ok(None)` 表示没有更多帧（会话将进入结束流程）。
    ///
    /// # 错误
    ///
    /// 帧源自身失败时返回 [`StreamError`]（例如 [`StreamError::Capture`] /
    /// [`StreamError::Source`]）。
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError>;

    /// 现在调用 [`FrameSource::next_frame`] 是否能**立刻**拿到一帧（不阻塞）。
    ///
    /// 默认 `true`：同步帧源（[`TestPatternSource`] 等）每次调用都能立刻产出帧，
    /// 会话循环据此保持原有节奏（行为与加这个方法之前完全一致）。
    ///
    /// 异步/后台采集的帧源（[`XcapFrameSource`]）在抓帧线程还没产出新帧时返回
    /// `false`，让 [`crate::HostSession::run`] **不阻塞**会话循环（音频与输入继续
    /// 按各自节奏处理），稍后再试；这样 xcap 单帧 ~74–97 ms 的同步抓帧不会卡住
    /// tokio 任务里的其它工作。
    ///
    /// 实现约定：返回 `true` 时，紧接着的 `next_frame` 必须是**有界时间**内返回的
    /// （`XcapFrameSource` 的实现保证不阻塞）；返回 `false` 时调用方不应调用
    /// `next_frame`（它可能阻塞到下一帧到达）。
    fn frame_ready(&mut self) -> bool {
        true
    }

    /// 切换采集的显示器（P2-2；`index` 同 `sglink_media::capture::list_monitors` 下标）。
    ///
    /// 默认 `false` = 该帧源不支持切换；`XcapFrameSource` 返回是否切换成功。
    fn select_display(&mut self, _index: usize) -> bool {
        false
    }

    /// 该帧源是否支持多显示器切换（为 `true` 时 `HostSession::run` 会在会话开始发 `LinkMessage::Displays`）。
    ///
    /// 默认 `false`（测试帧源等不发显示器列表，避免干扰只关心音视频的调用方/测试）。
    fn supports_display_switch(&self) -> bool {
        false
    }
}

/// 装箱的帧源同样是帧源（便于 UI 在运行时选择 `TestPatternSource` / `XcapFrameSource`）。
///
/// `FrameSource` 是本 crate 的本地 trait，因此可以为 `Box<T>` 实现（`T: ?Sized`）。
impl<T: FrameSource + ?Sized> FrameSource for Box<T> {
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        (**self).next_frame()
    }

    fn select_display(&mut self, index: usize) -> bool {
        (**self).select_display(index)
    }

    fn supports_display_switch(&self) -> bool {
        (**self).supports_display_switch()
    }
}

/// 离线测试帧源：用 [`YuvFrame::test_pattern`] 按 phase `0, 1, 2, …` 生成固定数量帧。
///
/// - 尺寸必须为正偶数（I420 约束），否则 [`TestPatternSource::new`] 返回
///   [`StreamError::Source`]；
/// - 第 `i` 帧的 phase 为 `i`（从 0 起），生成 `frames` 帧后 `next_frame` 返回
///   `Ok(None)`；
/// - 每次 `next_frame` 同步生成一帧（不采集屏幕、不访问系统权限），适合单测 / e2e。
///
/// ```
/// use sglink_stream::{FrameSource, TestPatternSource};
///
/// let mut source = TestPatternSource::new(320, 240, 2).expect("valid dimensions");
/// let first = source.next_frame().unwrap().expect("frame 0");
/// assert_eq!(first.dimensions(), (320, 240));
/// assert!(source.next_frame().unwrap().is_some());
/// assert!(source.next_frame().unwrap().is_none(), "exhausted after 2 frames");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPatternSource {
    width: u32,
    height: u32,
    frames: u32,
    next_phase: u32,
}

impl TestPatternSource {
    /// 创建 `frames` 帧的测试图案源（`320×240` 是 e2e 常用尺寸）。
    ///
    /// `frames == 0` 合法：帧源立即耗尽（`next_frame` 第一次就返回 `Ok(None)`）。
    ///
    /// # 错误
    ///
    /// `width` / `height` 为 0 或奇数时返回 [`StreamError::Source`]（与
    /// [`YuvFrame::test_pattern`] 的断言条件一致，不 panic）。
    pub fn new(width: u32, height: u32, frames: u32) -> Result<Self, StreamError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(StreamError::Source(format!(
                "TestPatternSource 需要正的偶数宽高，得到 {width}x{height}"
            )));
        }
        Ok(Self {
            width,
            height,
            frames,
            next_phase: 0,
        })
    }

    /// 帧尺寸 `(width, height)`（像素）。
    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 计划生成的总帧数。
    #[must_use]
    pub const fn frame_count(&self) -> u32 {
        self.frames
    }

    /// 已经产出的帧数（= 下一帧的 phase）。
    #[must_use]
    pub const fn produced(&self) -> u32 {
        self.next_phase
    }

    /// 还能产出多少帧。
    #[must_use]
    pub const fn remaining(&self) -> u32 {
        self.frames.saturating_sub(self.next_phase)
    }

    /// 是否已耗尽（已产出全部帧）。
    #[must_use]
    pub const fn is_exhausted(&self) -> bool {
        self.next_phase >= self.frames
    }
}

impl FrameSource for TestPatternSource {
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        if self.next_phase >= self.frames {
            return Ok(None);
        }
        let frame =
            YuvFrame::test_pattern(self.width as usize, self.height as usize, self.next_phase);
        self.next_phase += 1;
        Ok(Some(frame))
    }
}

/// 真实屏幕采集帧源：封装 [`sglink_media::capture::ScreenCapture`]，用**后台线程
/// 连续抓帧**，`next_frame` 只取「最新的一帧」。
///
/// # 为什么要有后台线程
///
/// xcap 在 macOS 的 `CGWindowListCreateImage` 单帧约 **73.7 ms**（2560×1440，
/// 见 `docs/ai/调研-采集性能.md`）；带 `with_target_size(1280, 720)` 的
/// `capture_yuv()` 约 **97 ms**。如果会话循环直接同步调用它，抓帧期间整个 tokio
/// 任务线程被占用：音频（20 ms 一帧）与输入处理都被拖到 ~10 Hz，实际视频 fps 也
/// 变成 `1 / (抓帧 + 编码 + 发送)`。
///
/// 现在抓帧在一个独立的标准库线程里**自由连续**运行（不受编码帧率节奏约束，总是
/// 尽快更新「最新帧」槽），会话循环：
///
/// 1. [`FrameSource::frame_ready`] 检查有没有新帧（非阻塞）；
/// 2. 有 → [`FrameSource::next_frame`] 取走最新一帧并编码发送；
/// 3. 没有 → 会话循环按毫秒级退避稍后再试，音频/输入照常处理。
///
/// 因此视频 fps 从 `1 / (抓帧 + 编码 + 发送)` 提升为 `1 / max(抓帧, 编码 + 发送)`
/// （本机 1280×720 约 10.3 → 10.3 fps，抓帧仍是下限），而**音频/输入延迟**与
/// **画面新鲜度**是真正的收益：慢的消费端只会丢旧帧，不会积压出秒级延迟。
///
/// # 语义
///
/// - 帧源**永不耗尽**（`next_frame` 不会返回 `Ok(None)`）；
/// - 抓帧线程懒启动：第一次 [`FrameSource::frame_ready`] / [`FrameSource::next_frame`]
///   才开始抓帧（不采集屏幕的构造过程不碰系统权限）；
/// - 单消费者：`next_frame` 返回**尚未被取走的最新**帧；它**阻塞**等待下一帧
///   （最长约一帧的抓帧时间）。异步调用方（[`crate::HostSession::run`]）应先用
///   `frame_ready()` 判断，避免在 tokio 任务里阻塞；
/// - 抓帧失败（权限被撤销、显示器热插拔等）会保存错误，`frame_ready()` 随后返回
///   `true`，由下一次 `next_frame()` 以 [`StreamError::Capture`] 上抛，抓帧线程退出；
/// - `Drop` 会通知线程退出并 `join`（最长等当前这一帧抓完，~100 ms）。
///
/// 权限与平台：
///
/// - macOS 需要「屏幕录制」权限；缺权限时 `next_frame` 返回
///   [`StreamError::Capture`]（`CaptureError::hint()` 有指引）；
/// - Windows（DXGI/WGC）与 Linux（X11/PipeWire）沿用 `sglink-media` 的 xcap 后端，
///   **未在真机验证**。
///
/// 注意：`HostSession` 的输入映射需要显式传入屏幕像素尺寸（`screen_size`）。
/// 采集帧的实际尺寸可能受 Retina 缩放 / xcap 目标尺寸影响，调用方应传入与
/// 归一化坐标匹配的桌面像素尺寸（例如主显示器分辨率），不要盲目用编码器尺寸。
///
/// ```no_run
/// use sglink_stream::{FrameSource, XcapFrameSource};
///
/// let mut source = XcapFrameSource::with_target_size(0, 1280, 720).expect("valid target");
/// // 直接取一帧：会阻塞到后台线程抓到第一帧（约 100 ms）
/// let frame = source.next_frame().expect("screen recording permission").expect("never exhausted");
/// assert_eq!(frame.dimensions(), (1280, 720));
/// ```
pub struct XcapFrameSource {
    /// 只用于暴露配置（`monitor_index` / `target_size`）；真正抓帧的是后台线程里
    /// 的克隆。
    capture: ScreenCapture,
    /// 抓帧线程与「最新帧」槽；懒启动，`None` 表示还没开始抓帧。
    worker: Option<CaptureWorker>,
    /// 抓帧线程的最小间隔（`None` = 自由连续抓帧，见 [`Self::with_min_interval`]）。
    min_interval: Option<Duration>,
}

impl std::fmt::Debug for XcapFrameSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XcapFrameSource")
            .field("capture", &self.capture)
            .field("min_interval", &self.min_interval)
            .field("running", &self.is_running())
            .finish()
    }
}

/// 后台抓帧线程共享的「最新帧」槽。
#[derive(Debug, Default)]
struct LatestFrame {
    /// 最新产出、尚未被取走的帧。
    frame: Option<YuvFrame>,
    /// 每次发布递增；消费者据此判断「有没有比上次取走更新的帧」。
    generation: u64,
    /// 抓帧错误（`StreamError` 不可 Clone，被消费后置 `None`，线程随即退出）。
    error: Option<StreamError>,
    /// 抓帧线程已退出（正常停止或失败）。
    finished: bool,
}

/// 抓帧线程句柄 + 共享槽 + 停止标志。
#[derive(Debug)]
struct CaptureWorker {
    shared: Arc<SharedSlot>,
    handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl Drop for CaptureWorker {
    fn drop(&mut self) {
        // 先通知线程退出，再 join（最长等当前这一帧抓完，~100 ms）。
        self.stop.store(true, Ordering::SeqCst);
        lock(&self.shared.slot).finished = true;
        self.shared.condvar.notify_all();
        if let Some(handle) = self.handle.take() {
            // join 失败只可能是抓帧线程 panic；Drop 里不传播。
            let _ = handle.join();
        }
    }
}

/// 槽 + 条件变量。
#[derive(Debug)]
struct SharedSlot {
    slot: Mutex<LatestFrame>,
    condvar: Condvar,
}

/// 取锁；抓帧线程 panic 导致中毒时返回内部数据（只读写帧/错误，不依赖不变量）。
fn lock(slot: &Mutex<LatestFrame>) -> std::sync::MutexGuard<'_, LatestFrame> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl XcapFrameSource {
    /// 绑定显示器下标（0 起，顺序同 `sglink_media::capture::list_monitors`），
    /// 使用显示器原始分辨率。
    #[must_use]
    pub fn new(monitor_index: usize) -> Self {
        Self {
            capture: ScreenCapture::new(monitor_index),
            worker: None,
            min_interval: None,
        }
    }

    /// 绑定显示器下标并缩放到 `width × height`（宽高必须为正偶数）。
    ///
    /// # 错误
    ///
    /// 目标尺寸非法时返回 [`StreamError::Capture`]（`CaptureError::InvalidTargetSize`）。
    pub fn with_target_size(
        monitor_index: usize,
        width: u32,
        height: u32,
    ) -> Result<Self, StreamError> {
        let capture = ScreenCapture::new(monitor_index).with_target_size(width, height)?;
        Ok(Self {
            capture,
            worker: None,
            min_interval: None,
        })
    }

    /// 绑定的显示器下标。
    #[must_use]
    pub const fn monitor_index(&self) -> usize {
        self.capture.monitor_index()
    }

    /// 配置的目标尺寸；`None` 表示原始分辨率。
    #[must_use]
    pub const fn target_size(&self) -> Option<(u32, u32)> {
        self.capture.target_size()
    }

    /// 底层 `ScreenCapture`（只读配置；实际抓帧由后台线程做）。
    #[must_use]
    pub const fn capture(&self) -> &ScreenCapture {
        &self.capture
    }

    /// 启动后台抓帧线程（幂等；已启动则直接返回）。
    ///
    /// 想避免「第一帧要等 ~100 ms」时可以先调用它预热（例如连接建立后、`run` 前）。
    pub fn start(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let capture = self.capture.clone();
        // 线程起不来（极端资源受限）时不留 `worker`：`next_frame` 退化为
        // 「每次同步抓一帧」，采集仍可用。
        self.worker = spawn_worker(
            move || capture.capture_yuv().map_err(StreamError::Capture),
            self.min_interval,
        );
    }

    /// 后台抓帧线程是否在运行。
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !lock(&worker.shared.slot).finished)
    }

    /// 抓帧线程累计发布过多少帧（含消费端丢弃的旧帧）。
    ///
    /// 与 [`crate::HostSession`] 的 `HostSummary::frames_taken` 对比可以看出丢帧率：
    /// `captured_frames - frames_taken` 就是被「只保留最新帧」策略丢掉的旧帧数。
    #[must_use]
    pub fn captured_frames(&self) -> u64 {
        self.worker
            .as_ref()
            .map_or(0, |worker| lock(&worker.shared.slot).generation)
    }

    /// 设置两次抓帧之间的最小间隔（默认 `None` = 自由连续抓帧）。
    ///
    /// 自由连续抓帧让「最新帧」尽可能新，代价是流式期间一个 CPU 核基本跑满
    /// （xcap 单帧 ~74–97 ms 的同步抓帧）。设成 `Some(Duration::from_millis(100))`
    /// 可把采集 CPU 限制在 ~10 fps，代价是画面最多额外陈旧该间隔。
    #[must_use]
    pub const fn with_min_interval(mut self, interval: Option<Duration>) -> Self {
        self.min_interval = interval;
        self
    }
}

impl FrameSource for XcapFrameSource {
    fn supports_display_switch(&self) -> bool {
        true
    }

    fn select_display(&mut self, index: usize) -> bool {
        // 切换显示器：按同一目标尺寸新建 ScreenCapture，丢掉旧 worker（Drop 里会置 stop），
        // 再启动新 worker。下标非法时 ScreenCapture 在 capture 时才报错——这里先尽量验证：
        // 若 list_monitors() 能列出且 index 越界 → 返回 false。
        if index == self.capture.monitor_index() {
            return true;
        }
        if let Ok(monitors) = sglink_media::capture::list_monitors()
            && index >= monitors.len()
        {
            return false;
        }
        let capture = match self.capture.target_size() {
            Some((width, height)) => {
                match ScreenCapture::new(index).with_target_size(width, height) {
                    Ok(capture) => capture,
                    Err(_) => return false,
                }
            }
            None => ScreenCapture::new(index),
        };
        self.worker = None;
        self.capture = capture;
        self.start();
        true
    }

    fn frame_ready(&mut self) -> bool {
        self.start();
        let Some(worker) = self.worker.as_ref() else {
            return true;
        };
        let shared = lock(&worker.shared.slot);
        // 有错误或已结束也返回 true：让 `next_frame` 把错误/结束上抛。
        shared.error.is_some() || shared.finished || shared.frame.is_some()
    }

    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        // 真实采集不会耗尽；失败（权限/显示器热插拔）以 `StreamError::Capture` 上抛，
        // 由 UI 决定提示、重试或结束会话。
        self.start();
        let Some(worker) = self.worker.as_ref() else {
            // 抓帧线程起不来时的退化路径：在当前线程同步抓一帧。
            return Ok(Some(self.capture.capture_yuv()?));
        };
        let mut shared = lock(&worker.shared.slot);
        loop {
            if let Some(error) = shared.error.take() {
                return Err(error);
            }
            if let Some(frame) = shared.frame.take() {
                return Ok(Some(frame));
            }
            if shared.finished {
                return Err(StreamError::Source(
                    "屏幕采集线程已退出（无法再抓帧）".to_owned(),
                ));
            }
            // 等到下一帧发布 / 错误 / 退出。抓帧一帧约 74–97 ms（xcap 上限）；
            // 这里故意不设超时：线程要么产出、要么报错，不会静默卡死。
            shared = worker
                .shared
                .condvar
                .wait(shared)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// 起一个后台抓帧线程（`produce` 每调用一次产出一帧）。
///
/// 抽成泛型是为了让单测能注入「合成帧的假采集」，不必真的读屏幕/要录屏权限。
/// 返回 `None` 表示线程创建失败（调用方退化为同步抓帧）。
fn spawn_worker<F>(produce: F, min_interval: Option<Duration>) -> Option<CaptureWorker>
where
    F: FnMut() -> Result<YuvFrame, StreamError> + Send + 'static,
{
    let shared = Arc::new(SharedSlot {
        slot: Mutex::new(LatestFrame::default()),
        condvar: Condvar::new(),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let thread_shared = Arc::clone(&shared);
    let thread_stop = Arc::clone(&stop);
    let handle = std::thread::Builder::new()
        .name("sglink-capture".to_owned())
        .spawn(move || capture_loop(produce, min_interval, &thread_shared, &thread_stop))
        .ok()?;
    Some(CaptureWorker {
        shared,
        handle: Some(handle),
        stop,
    })
}

/// 后台抓帧线程主循环：自由连续抓帧，永远只保留最新一帧（旧帧被直接覆盖丢弃）。
fn capture_loop<F>(
    mut produce: F,
    min_interval: Option<Duration>,
    shared: &SharedSlot,
    stop: &AtomicBool,
) where
    F: FnMut() -> Result<YuvFrame, StreamError>,
{
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let started = std::time::Instant::now();
        let produced = produce();
        if stop.load(Ordering::SeqCst) {
            // 停止请求可能发生在抓帧过程中：丢掉这一帧，直接退出。
            break;
        }
        {
            let mut slot = lock(&shared.slot);
            match produced {
                Ok(frame) => {
                    slot.frame = Some(frame);
                    slot.generation = slot.generation.saturating_add(1);
                }
                Err(error) => {
                    slot.error = Some(error);
                    slot.finished = true;
                    break;
                }
            }
        }
        shared.condvar.notify_all();
        if let Some(interval) = min_interval {
            let elapsed = started.elapsed();
            if let Some(remaining) = interval.checked_sub(elapsed) {
                std::thread::sleep(remaining);
            }
        }
    }
    {
        let mut slot = lock(&shared.slot);
        slot.finished = true;
    }
    shared.condvar.notify_all();
}

/// 测试用：把「后台抓帧线程」包成 [`FrameSource`]，但抓帧函数由测试注入。
#[cfg(test)]
struct FakeCaptureSource {
    worker: Option<CaptureWorker>,
}

#[cfg(test)]
impl FakeCaptureSource {
    fn spawn<F>(produce: F, min_interval: Option<Duration>) -> Self
    where
        F: FnMut() -> Result<YuvFrame, StreamError> + Send + 'static,
    {
        Self {
            worker: spawn_worker(produce, min_interval),
        }
    }

    fn captured_frames(&self) -> u64 {
        self.worker
            .as_ref()
            .map_or(0, |worker| lock(&worker.shared.slot).generation)
    }
}

#[cfg(test)]
impl FrameSource for FakeCaptureSource {
    fn frame_ready(&mut self) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let shared = lock(&worker.shared.slot);
        shared.error.is_some() || shared.finished || shared.frame.is_some()
    }

    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        let Some(worker) = self.worker.as_ref() else {
            return Err(StreamError::Source("fake worker 未启动".to_owned()));
        };
        let mut shared = lock(&worker.shared.slot);
        loop {
            if let Some(error) = shared.error.take() {
                return Err(error);
            }
            if let Some(frame) = shared.frame.take() {
                return Ok(Some(frame));
            }
            if shared.finished {
                return Err(StreamError::Source("fake worker 已退出".to_owned()));
            }
            shared = worker
                .shared
                .condvar
                .wait(shared)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pattern_source_yields_exact_count_and_phases() {
        let mut source = TestPatternSource::new(320, 240, 3).expect("valid source");
        assert_eq!(source.dimensions(), (320, 240));
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.produced(), 0);
        assert_eq!(source.remaining(), 3);
        assert!(!source.is_exhausted());

        for phase in 0..3u32 {
            let frame = source
                .next_frame()
                .expect("test pattern never fails")
                .expect("frame within count");
            assert_eq!(
                frame,
                YuvFrame::test_pattern(320, 240, phase),
                "frame {phase} must be test_pattern(phase)"
            );
            assert_eq!(source.produced(), phase + 1);
            assert_eq!(source.remaining(), 3 - phase - 1);
        }
        assert!(source.is_exhausted());
        assert!(
            source
                .next_frame()
                .expect("exhaustion is not an error")
                .is_none()
        );
        assert!(source.next_frame().expect("still exhausted").is_none());
        assert_eq!(source.produced(), 3, "exhausted source does not advance");
    }

    #[test]
    fn zero_frame_source_is_immediately_exhausted() {
        let mut source = TestPatternSource::new(320, 240, 0).expect("zero frames is valid");
        assert!(source.is_exhausted());
        assert_eq!(source.remaining(), 0);
        assert!(source.next_frame().expect("no error").is_none());
    }

    #[test]
    fn invalid_test_pattern_dimensions_are_rejected_without_panic() {
        for (width, height) in [(0, 240), (320, 0), (321, 240), (320, 241)] {
            let error = TestPatternSource::new(width, height, 1)
                .expect_err("odd/zero dimensions must be rejected");
            match error {
                StreamError::Source(message) => {
                    assert!(
                        message.contains(&format!("{width}x{height}")),
                        "unexpected message: {message}"
                    );
                }
                other => panic!("expected Source error, got {other:?}"),
            }
        }
    }

    #[test]
    fn boxed_frame_source_is_a_frame_source() {
        let mut source: Box<dyn FrameSource> =
            Box::new(TestPatternSource::new(160, 120, 1).expect("valid source"));
        assert!(source.next_frame().expect("frame").is_some());
        assert!(source.next_frame().expect("exhausted").is_none());
    }

    #[test]
    fn xcap_source_config_is_validated_before_any_capture() {
        let source = XcapFrameSource::new(2);
        assert_eq!(source.monitor_index(), 2);
        assert_eq!(source.target_size(), None);
        assert_eq!(source.capture().monitor_index(), 2);

        let scaled = XcapFrameSource::with_target_size(0, 1280, 720).expect("even target");
        assert_eq!(scaled.monitor_index(), 0);
        assert_eq!(scaled.target_size(), Some((1280, 720)));

        let error = XcapFrameSource::with_target_size(0, 641, 480)
            .expect_err("odd target width must be rejected");
        assert!(matches!(error, StreamError::Capture(_)), "{error:?}");
    }

    #[test]
    fn xcap_source_starts_capturing_lazily() {
        // 构造**不**启动抓帧线程：单测不应真的读屏（隐私 / 无权限 CI）。
        let source = XcapFrameSource::new(0);
        assert!(!source.is_running(), "构造不应启动抓帧线程（不碰系统权限）");
        assert_eq!(source.captured_frames(), 0);
        assert_eq!(source.with_min_interval(None).min_interval, None);
    }

    /// 后台线程连续产帧时，消费者只看到「最新」帧，中间旧帧被丢掉。
    #[test]
    fn latest_frame_wins_and_stale_frames_are_dropped() {
        // 帧的标记放在 Y[0]（phase+1，从 1 起），便于直接断言「拿到第几帧」。
        let mut source = FakeCaptureSource::spawn(
            move || {
                std::thread::sleep(Duration::from_millis(2));
                static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let phase = NEXT.fetch_add(1, Ordering::SeqCst);
                marked_frame(phase)
            },
            None,
        );
        // 等抓帧线程产出好几帧（每帧 2 ms），期间一帧都不取。
        while source.captured_frames() < 4 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let covered = source.captured_frames();
        assert!(covered >= 4);

        assert!(source.frame_ready(), "有未取走的新帧时必须 ready");
        let frame = source
            .next_frame()
            .expect("后台照常产帧，不会报错")
            .expect("永不耗尽");
        // 关键断言：拿到的是最新帧（>= 第 4 帧），而不是积压的第 0 帧。
        assert!(
            frame.y[0] >= 4,
            "最新帧策略下应拿到最新帧，得到第 {} 帧",
            frame.y[0] - 1
        );

        // 取完后槽是空的：ready 为 false，直到线程又产出一帧。
        let generation = source.captured_frames();
        assert!(!source.frame_ready() || source.captured_frames() > generation);
    }

    #[test]
    fn capture_worker_reports_errors_and_stops() {
        let mut source =
            FakeCaptureSource::spawn(|| Err(StreamError::Source("模拟采集失败".to_owned())), None);
        // 等错误落到槽里。
        for _ in 0..200 {
            if source.frame_ready() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(source.frame_ready(), "错误必须让 ready 为 true，才能上抛");
        let error = source.next_frame().expect_err("必须上抛采集错误");
        assert!(matches!(error, StreamError::Source(_)), "{error:?}");
        // 线程已退出：再取就是「线程已退出」错误，而不是静默 Ok(None)。
        let again = source.next_frame().expect_err("线程退出后不能再产帧");
        assert!(matches!(again, StreamError::Source(_)), "{again:?}");
    }

    #[test]
    fn min_interval_bounds_capture_rate() {
        let source = FakeCaptureSource::spawn(
            || {
                static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let phase = NEXT.fetch_add(1, Ordering::SeqCst);
                marked_frame(phase)
            },
            Some(Duration::from_millis(20)),
        );
        // CI 冷启动（尤其是 macOS/Windows runner）线程调度可能很慢：等到至少 3 帧或
        // 3 秒超时，避免把「启动慢」误判成「限速失效」。上界仍检查（限速必须生效）。
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while source.captured_frames() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let captured = source.captured_frames();
        // 20 ms 一帧 → 150 ms 内约 7 帧；3 秒内最多 ~150 帧，限速若失效会远超上界。
        assert!(
            (3..=40).contains(&captured),
            "min_interval 应把抓帧限制在 ~50 fps，得到 {captured}"
        );
    }

    /// 生成带「第几帧」标记的 16×16 帧（`Y[0] = phase + 1`）。
    fn marked_frame(phase: u32) -> Result<YuvFrame, StreamError> {
        let value = u8::try_from(phase % 200 + 1).expect("1..=200");
        YuvFrame::new(16, 16, vec![value; 16 * 16], vec![128; 64], vec![128; 64])
            .map_err(StreamError::Media)
    }

    #[test]
    fn fake_source_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<FakeCaptureSource>();
    }
}
