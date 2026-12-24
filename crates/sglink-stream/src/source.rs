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
    /// # Errors
    ///
    /// 帧源自身失败时返回 [`StreamError`]（例如 [`StreamError::Capture`] /
    /// [`StreamError::Source`]）。
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError>;
}

/// 装箱的帧源同样是帧源（便于 UI 在运行时选择 `TestPatternSource` / `XcapFrameSource`）。
///
/// `FrameSource` 是本 crate 的本地 trait，因此可以为 `Box<T>` 实现（`T: ?Sized`）。
impl<T: FrameSource + ?Sized> FrameSource for Box<T> {
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        (**self).next_frame()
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
    /// # Errors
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

/// 真实屏幕采集帧源：封装 [`sglink_media::capture::ScreenCapture`]，每次
/// `next_frame` 调 `capture_yuv()`（xcap 抓 RGBA → BT.601 limited-range I420）。
///
/// 帧源**永不耗尽**；每次 `next_frame` 都是同步的 xcap 调用（可能阻塞几十毫秒）。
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
/// let frame = source.next_frame().expect("screen recording permission").expect("never exhausted");
/// assert_eq!(frame.dimensions(), (1280, 720));
/// ```
#[derive(Debug, Clone)]
pub struct XcapFrameSource {
    capture: ScreenCapture,
}

impl XcapFrameSource {
    /// 绑定显示器下标（0 起，顺序同 `sglink_media::capture::list_monitors`），
    /// 使用显示器原始分辨率。
    #[must_use]
    pub fn new(monitor_index: usize) -> Self {
        Self {
            capture: ScreenCapture::new(monitor_index),
        }
    }

    /// 绑定显示器下标并缩放到 `width × height`（宽高必须为正偶数）。
    ///
    /// # Errors
    ///
    /// 目标尺寸非法时返回 [`StreamError::Capture`]（`CaptureError::InvalidTargetSize`）。
    pub fn with_target_size(
        monitor_index: usize,
        width: u32,
        height: u32,
    ) -> Result<Self, StreamError> {
        let capture = ScreenCapture::new(monitor_index).with_target_size(width, height)?;
        Ok(Self { capture })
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

    /// 底层 `ScreenCapture`（只读）。
    #[must_use]
    pub const fn capture(&self) -> &ScreenCapture {
        &self.capture
    }
}

impl FrameSource for XcapFrameSource {
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError> {
        // 真实采集不会耗尽；失败（权限/显示器热插拔）以 `StreamError::Capture` 上抛，
        // 由 UI 决定提示、重试或结束会话。
        Ok(Some(self.capture.capture_yuv()?))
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
}
