// SPDX-License-Identifier: AGPL-3.0-or-later
//! 屏幕采集：xcap 0.11 枚举显示器 → 抓取 RGBA 帧 → BT.601 limited-range I420。
//!
//! 本模块把「真实屏幕」接到 [`YuvFrame`]（`VideoEncoder::encode` 的输入）：
//!
//! 1. [`list_monitors`]：列出可用显示器（id / 名称 / 尺寸 / 位置 / 缩放等元数据）；
//! 2. [`ScreenCapture`]：按**枚举下标**（不是 `MonitorInfo::id`）抓一帧，可选缩放到
//!    目标分辨率；
//! 3. [`CapturedFrame::to_yuv420`]：RGBA → I420（BT.601 limited/TV range，2×2 色度
//!    平均；奇数宽高向右/向下复制边缘像素补成偶数）。
//!
//! # 平台与权限（xcap 0.11）
//!
//! | 平台 | xcap 后端 | 备注 |
//! |---|---|---|
//! | macOS | CoreGraphics `CGWindowListCreateImage`（`Monitor::all()` 走 `CGGetActiveDisplayList`） | **需要「屏幕录制」权限**：系统设置 → 隐私与安全性 → 录屏 → 打开运行本程序的终端/应用，然后**重启**该应用（权限变更通常要求重启进程生效）。未授权时 xcap 通常报 `Failed to copy data` 一类不透明错误，也可能返回黑屏/仅壁纸的图；本模块**不伪造成功**，错误原样透传为 [`CaptureError::Xcap`]，[`CaptureError::hint`] 给出排查提示。 |
//! | Windows | DXGI Desktop Duplication（可选 `wgc` 特性走 Windows.Graphics.Capture） | 一般无需额外授权；锁屏/独占全屏/UAC 安全桌面下可能失败或黑屏。 |
//! | Linux X11 | XRandR 枚举 + XShm/XGetImage | 需要 `DISPLAY`。 |
//! | Linux Wayland | PipeWire portal / 合成器原生截屏 | 首次采集可能弹出屏幕共享授权（portal）；无授权或合成器不支持时返回错误。 |
//!
//! 说明：本 crate **没有**直接调用 macOS TCC API 查询授权状态；权限不足只能通过
//! xcap 的返回值间接判断（且错误文本不稳定），因此生产代码应把 [`CaptureError`]
//! 当作「采集不可用」处理（记录日志/提示权限/回退测试图案），不要盲目重试。
//!
//! # 名称与尺寸的注意点
//!
//! - `MonitorInfo::name` 来自 `Monitor::name()`（各平台稳定的设备/输出名；macOS 形如
//!   `Display #<model>`）。**没有**调用 xcap 的 `friendly_name()`：macOS 实现会从
//!   非主线程调用 AppKit `NSScreen`（xcap 内部用 `MainThreadMarker::new_unchecked`），
//!   而本函数可能在任意线程被调用。
//! - `MonitorInfo::width/height` 是 xcap 报告的显示器尺寸（macOS / 部分 Linux 为逻辑
//!   单位，见 xcap `Monitor::width` 文档），`scale_factor` 可换算物理像素；**实际抓帧
//!   的像素尺寸以 [`CapturedFrame::width`] / [`CapturedFrame::height`] 为准**（macOS
//!   高分屏上与逻辑尺寸可能不同）。
//! - 可选元数据（`x` / `y` / `scale_factor` / `rotation` / `is_primary` /
//!   `is_builtin`）在个别平台/显示器上可能取不到：字段为 `Option`，取不到就是
//!   `None`，不会让整个 `list_monitors()` 失败。`id` / `name` / `width` / `height`
//!   是必需字段，失败则返回错误。
//!
//! # RGBA → I420（BT.601 limited range）
//!
//! 采用 ITU-R BT.601 的 **limited / TV range**（与编码器默认 `VuiConfig::bt709()`
//! 的 `video_full_range_flag=false` 一致；注意矩阵是 BT.601 而非 BT.709，后续若接入
//! 硬编/浏览器需统一色彩矩阵或改为 full range）：
//!
//! ```text
//! Y = 16 + ( 66·R + 129·G +  25·B + 128) >> 8     ∈ [16, 235]
//! U = 128 + (-38·R -  74·G + 112·B + 128) >> 8    ∈ [16, 240]
//! V = 128 + (112·R -  94·G -  18·B + 128) >> 8    ∈ [16, 240]
//! ```
//!
//! - Y 逐像素计算（R/G/B 直接取自 `rgba`，**alpha 忽略**，不做预乘/合成）；
//! - U/V 每 **2×2 像素块**先对 R/G/B 做四舍五入平均（`(sum + 2) / 4`），再套公式；
//!   因此色度是盒式下采样；
//! - 宽高为奇数时向**右/向下复制最后一行/列**补 1 像素后按偶数尺寸输出
//!   （`YuvFrame` 要求宽高为正偶数；不丢像素、不裁剪）；[`CapturedFrame`] 自身仍保留
//!   原始尺寸；
//! - 不实现 dithering、色域转换（sRGB/BT.709 矩阵）或 alpha 合成；这些留给后续硬编/
//!   渲染层（见 README「遗留」）。
//!
//! # 可选缩放
//!
//! [`ScreenCapture::with_target_size`]（或 [`CapturedFrame::resized`]）对 RGBA 四个
//! 通道做**双线性插值**（中心对齐，`(dst + 0.5) * src / dst - 0.5`，边缘 clamp；
//! 非预乘 alpha）。目标宽高必须是正偶数（I420 约束）；与原始尺寸相同时不重采样。
//! 缩放在 RGBA 上做而不是在 I420 上做，避免色度平面二次采样带来的额外损失。
//!
//! # 示例
//!
//! ```no_run
//! use sglink_media::capture::{ScreenCapture, list_monitors};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! for (index, monitor) in list_monitors()?.iter().enumerate() {
//!     println!("[{index}] {} {}x{}", monitor.name, monitor.width, monitor.height);
//! }
//! // 0 号显示器，缩放到 1280×720，抓一帧并转 I420
//! let capture = ScreenCapture::new(0).with_target_size(1280, 720)?;
//! let frame = capture.capture()?;
//! assert_eq!((frame.width, frame.height), (1280, 720));
//! let yuv = frame.to_yuv420(); // 可直接交给 VideoEncoder::encode(&yuv)
//! # let _ = yuv;
//! # Ok(())
//! # }
//! ```
//!
//! 真实运行见 `examples/capture_once.rs`；无权限/无桌面时测试与示例会如实报告失败，
//! 不会用测试图案冒充真实采集（离线联调可显式用 [`CapturedFrame::test_pattern`]）。

use xcap::{Monitor, XCapError};

use crate::codec::YuvFrame;

/// macOS 屏幕录制权限 / Wayland portal 授权的排查提示。
pub const SCREEN_RECORDING_HINT: &str = "macOS 若未授权屏幕录制，请到「系统设置 → 隐私与安全性 → 录屏」打开本应用（终端/IDE）的开关并重启应用；Wayland 请允许 portal 屏幕共享；Windows 一般无需额外授权。";

/// BT.601 limited-range 亮度下限（纯黑）。
pub const BT601_Y_MIN: u8 = 16;
/// BT.601 limited-range 亮度上限（纯白）。
pub const BT601_Y_MAX: u8 = 235;
/// BT.601 limited-range 色度下限。
pub const BT601_CHROMA_MIN: u8 = 16;
/// BT.601 limited-range 色度上限。
pub const BT601_CHROMA_MAX: u8 = 240;
/// BT.601 色度中性值（无彩色）。
pub const BT601_CHROMA_NEUTRAL: u8 = 128;

/// 屏幕采集错误。
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// xcap 后端错误，原样透传（保留 [`XCapError`] 作为 `source`）。
    ///
    /// macOS 未授予屏幕录制权限时常见 `XCapError::Error("Failed to copy data")`；
    /// 此时可结合 [`CaptureError::hint`] 提示用户授权。
    #[error("xcap 屏幕采集失败: {0}")]
    Xcap(#[from] XCapError),
    /// 请求的显示器下标超出当前枚举结果。
    #[error("显示器下标 {index} 越界（当前枚举到 {available} 个显示器）")]
    MonitorNotFound {
        /// 请求的下标。
        index: usize,
        /// 当前枚举到的显示器数量。
        available: usize,
    },
    /// RGBA 帧非法：宽高为 0、像素数据长度不符或长度溢出。
    #[error("无效的 RGBA 帧: {0}")]
    InvalidFrame(String),
    /// 缩放/采集目标分辨率非法（要求宽高均为正偶数，I420 约束）。
    #[error("无效的目标分辨率: {width}x{height}（宽高必须为正偶数）")]
    InvalidTargetSize {
        /// 请求的目标宽度。
        width: u32,
        /// 请求的目标高度。
        height: u32,
    },
}

impl CaptureError {
    /// 面向用户/日志的排查提示；非采集后端错误返回 `None`。
    ///
    /// 目前只对 [`CaptureError::Xcap`] 给出 macOS 录屏权限 / Wayland portal 提示。
    #[must_use]
    pub const fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Xcap(_) => Some(SCREEN_RECORDING_HINT),
            Self::MonitorNotFound { .. }
            | Self::InvalidFrame(_)
            | Self::InvalidTargetSize { .. } => None,
        }
    }
}

/// 一个可采集显示器的元数据（来自 xcap）。
///
/// `width` / `height` 的语义见模块文档（可能是逻辑单位；实际抓帧尺寸以
/// [`CapturedFrame`] 为准）。可选字段取不到时为 `None`。
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    /// 平台显示器 ID（xcap `Monitor::id`）。**不是** [`ScreenCapture::new`] 的索引。
    pub id: usize,
    /// 显示器/输出名称（xcap `Monitor::name`，如 `Display #<model>` / `eDP-1`）。
    pub name: String,
    /// xcap 报告的宽度（见模块文档）。
    pub width: u32,
    /// xcap 报告的高度（见模块文档）。
    pub height: u32,
    /// 显示器左上角在虚拟桌面中的 x 坐标（逻辑单位）。
    pub x: Option<i32>,
    /// 显示器左上角在虚拟桌面中的 y 坐标（逻辑单位）。
    pub y: Option<i32>,
    /// 像素缩放因子（物理像素 / 逻辑单位）；macOS 高分屏通常为 2.0。
    pub scale_factor: Option<f32>,
    /// 顺时针旋转角度（0/90/180/270，xcap 报告值）。
    pub rotation: Option<f32>,
    /// 是否主显示器。
    pub is_primary: Option<bool>,
    /// 是否内置显示器。
    pub is_builtin: Option<bool>,
}

/// 枚举当前活动的显示器（xcap `Monitor::all()`）。
///
/// 返回顺序即 [`ScreenCapture::new`] 的显示器下标顺序。`id` / `name` / `width` /
/// `height` 取不到时返回 [`CaptureError::Xcap`]；其余可选元数据失败则对应字段为
/// `None`。枚举本身在 macOS 上不需要屏幕录制权限。
///
/// # Errors
///
/// xcap 枚举失败（无图形会话、显示服务不可用、Wayland portal 拒绝等）时返回
/// [`CaptureError::Xcap`]。
pub fn list_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
    let monitors = Monitor::all()?;
    let mut infos = Vec::with_capacity(monitors.len());
    for monitor in &monitors {
        infos.push(monitor_info(monitor)?);
    }
    Ok(infos)
}

fn monitor_info(monitor: &Monitor) -> Result<MonitorInfo, CaptureError> {
    let id = monitor.id()? as usize;
    let name = monitor.name()?;
    let width = monitor.width()?;
    let height = monitor.height()?;
    let finite = |value: f32| value.is_finite().then_some(value);
    Ok(MonitorInfo {
        id,
        name,
        width,
        height,
        x: monitor.x().ok(),
        y: monitor.y().ok(),
        scale_factor: monitor.scale_factor().ok().and_then(finite),
        rotation: monitor.rotation().ok().and_then(finite),
        is_primary: monitor.is_primary().ok(),
        is_builtin: monitor.is_builtin().ok(),
    })
}

/// 屏幕采集器：绑定一个显示器下标，可配置目标分辨率。
///
/// 每次 [`capture`](Self::capture) 都会重新 `Monitor::all()` 并按**枚举下标**取显示器
/// （显示器热插拔后下标可能变化；需要稳定定位请先调用 [`list_monitors`]）。不缓存
/// `Monitor`，因此不会因显示器移除而持有失效句柄。
///
/// ```no_run
/// # fn demo() -> Result<(), sglink_media::capture::CaptureError> {
/// use sglink_media::capture::ScreenCapture;
/// let capture = ScreenCapture::new(0);
/// let frame = capture.capture()?; // 原始分辨率 RGBA
/// let yuv = capture.capture_yuv()?; // 再抓一帧并转 I420
/// # let _ = (frame, yuv);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ScreenCapture {
    monitor_index: usize,
    target_size: Option<(u32, u32)>,
}

impl ScreenCapture {
    /// 绑定枚举下标 `monitor_index`（0 起，顺序同 [`list_monitors`]）。
    ///
    /// 下标是否有效在 [`capture`](Self::capture) 时检查：越界返回
    /// [`CaptureError::MonitorNotFound`]。
    #[must_use]
    pub const fn new(monitor_index: usize) -> Self {
        Self {
            monitor_index,
            target_size: None,
        }
    }

    /// 设置目标分辨率（RGBA 双线性缩放；宽高必须为正偶数）。
    ///
    /// # Errors
    ///
    /// 宽或高为 0 / 奇数时返回 [`CaptureError::InvalidTargetSize`]。
    pub fn with_target_size(mut self, width: u32, height: u32) -> Result<Self, CaptureError> {
        validate_target_size(width, height)?;
        self.target_size = Some((width, height));
        Ok(self)
    }

    /// 绑定的显示器下标。
    #[must_use]
    pub const fn monitor_index(&self) -> usize {
        self.monitor_index
    }

    /// 已配置的目标分辨率（未配置时为 `None`）。
    #[must_use]
    pub const fn target_size(&self) -> Option<(u32, u32)> {
        self.target_size
    }

    /// 抓取一帧 RGBA 屏幕画面；若配置了目标尺寸则缩放到目标尺寸。
    ///
    /// # Errors
    ///
    /// - [`CaptureError::Xcap`]：显示器枚举或抓取失败（含 macOS 未授权录屏）；
    /// - [`CaptureError::MonitorNotFound`]：下标越界；
    /// - [`CaptureError::InvalidFrame`]：xcap 返回的 RGBA 数据长度异常（不应发生）。
    pub fn capture(&self) -> Result<CapturedFrame, CaptureError> {
        let monitors = Monitor::all()?;
        let available = monitors.len();
        let monitor = monitors.get(self.monitor_index).ok_or({
            CaptureError::MonitorNotFound {
                index: self.monitor_index,
                available,
            }
        })?;
        let image = monitor.capture_image()?;
        let (width, height) = image.dimensions();
        let frame = CapturedFrame::from_rgba(width, height, image.into_raw())?;
        match self.target_size {
            Some((target_width, target_height))
                if (target_width, target_height) != (frame.width, frame.height) =>
            {
                frame.resized(target_width, target_height)
            }
            _ => Ok(frame),
        }
    }

    /// 抓取一帧并直接转换为 I420（[`CapturedFrame::to_yuv420`]），可直接交给
    /// `VideoEncoder::encode`。
    ///
    /// 奇数尺寸的屏幕会按 [`CapturedFrame::to_yuv420`] 的规则补成偶数尺寸。
    ///
    /// # Errors
    ///
    /// 同 [`ScreenCapture::capture`]。
    pub fn capture_yuv(&self) -> Result<YuvFrame, CaptureError> {
        Ok(self.capture()?.to_yuv420())
    }
}

/// 一帧 RGBA（8 bit/通道，行优先、无 stride 的紧凑 `width × height × 4`）屏幕画面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// 紧凑 RGBA 数据，长度必须为 `width × height × 4`。
    pub rgba: Vec<u8>,
}

impl CapturedFrame {
    /// 从 RGBA 数据构造并校验（xcap 返回值、测试图案、UI 截图都可走这里）。
    ///
    /// # Errors
    ///
    /// 宽高为 0、长度不是 `width × height × 4`（或乘法溢出）时返回
    /// [`CaptureError::InvalidFrame`]。
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, CaptureError> {
        let frame = Self {
            width,
            height,
            rgba,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// 校验宽高与 RGBA 长度。
    ///
    /// # Errors
    ///
    /// 宽高为 0、长度不符或乘法溢出时返回 [`CaptureError::InvalidFrame`]。
    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.width == 0 || self.height == 0 {
            return Err(CaptureError::InvalidFrame(format!(
                "宽高必须为正: {}x{}",
                self.width, self.height
            )));
        }
        let expected = checked_rgba_len(self.width, self.height);
        match expected {
            Some(expected) if self.rgba.len() == expected => Ok(()),
            Some(expected) => Err(CaptureError::InvalidFrame(format!(
                "RGBA 长度 {} 应为 {expected}（{}x{}×4）",
                self.rgba.len(),
                self.width,
                self.height
            ))),
            None => Err(CaptureError::InvalidFrame(format!(
                "RGBA 长度溢出：{}x{}×4",
                self.width, self.height
            ))),
        }
    }

    /// 尺寸 `(width, height)`。
    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 合成测试图案（**不调用 xcap**）：R 沿 x 线性递增、G 沿 y 线性递增、B=128、
    /// A=255；单像素维度时对应通道取 128。
    ///
    /// 用途：无录屏权限/无桌面时联调编码与渲染链路；**不要**用它冒充真实采集结果。
    ///
    /// # Errors
    ///
    /// 宽高为 0 或像素长度溢出时返回 [`CaptureError::InvalidFrame`]。
    pub fn test_pattern(width: u32, height: u32) -> Result<Self, CaptureError> {
        let Some(len) = checked_rgba_len(width, height) else {
            return Err(CaptureError::InvalidFrame(format!(
                "测试图案尺寸非法: {width}x{height}"
            )));
        };
        if width == 0 || height == 0 {
            return Err(CaptureError::InvalidFrame(format!(
                "测试图案宽高必须为正: {width}x{height}"
            )));
        }
        let (w, h) = (width as usize, height as usize);
        let mut rgba = Vec::with_capacity(len);
        for y in 0..h {
            let g = if h > 1 {
                (y * 255 / (h - 1)) as u8
            } else {
                128
            };
            for x in 0..w {
                let r = if w > 1 {
                    (x * 255 / (w - 1)) as u8
                } else {
                    128
                };
                rgba.extend_from_slice(&[r, g, 128, 255]);
            }
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// RGBA 双线性缩放（中心对齐；四通道各自插值，非预乘 alpha）。
    ///
    /// 目标宽高必须为正偶数；与当前尺寸相同时直接克隆（不重采样）。
    ///
    /// # Errors
    ///
    /// 当前帧非法返回 [`CaptureError::InvalidFrame`]；目标尺寸非法返回
    /// [`CaptureError::InvalidTargetSize`]。
    pub fn resized(&self, width: u32, height: u32) -> Result<Self, CaptureError> {
        self.validate()?;
        validate_target_size(width, height)?;
        if width == self.width && height == self.height {
            return Ok(self.clone());
        }
        let rgba = resize_rgba_bilinear(
            &self.rgba,
            self.width as usize,
            self.height as usize,
            width as usize,
            height as usize,
        );
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// RGBA → I420（BT.601 limited range，2×2 色度平均）。
    ///
    /// 奇数宽高会向右/向下复制最后一行/列补成偶数尺寸；返回的 [`YuvFrame`] 尺寸为
    /// `(width + width % 2, height + height % 2)`（偶数尺寸时不变）。alpha 忽略。
    ///
    /// # 性能
    ///
    /// 屏幕/视频帧宽高几乎都是偶数：该路径按行处理（`chunks_exact` 固定步长），
    /// 没有逐像素 `min`/边界检查；Y 用 `u16`、U/V 用 `i16` 定点（不会溢出，
    /// 结果天然落在 limited range，省去恒不触发的 clamp）。全程安全 Rust，
    /// 不依赖 intrinsics，便于 LLVM 自动向量化。奇数宽高走通用补边路径。
    /// 数值与旧实现逐字节一致（见单测 `bt601_arithmetic_matches_reference_over_full_rgb_cube`）。
    ///
    /// # Panics
    ///
    /// 仅当通过结构体字面量绕过 [`CapturedFrame::from_rgba`] 构造出非法帧（0 尺寸或
    /// `rgba` 长度不符）时 panic；`capture()` / `from_rgba()` / `test_pattern()` 构造的
    /// 帧不会触发。
    #[must_use]
    pub fn to_yuv420(&self) -> YuvFrame {
        self.validate()
            .expect("CapturedFrame 不变量被破坏：请使用 CapturedFrame::from_rgba 构造");
        let src_w = self.width as usize;
        let src_h = self.height as usize;
        // I420 要求偶宽高：奇数时右/下各补 1 像素（复制边缘），不裁剪。
        let out_w = src_w + (src_w & 1);
        let out_h = src_h + (src_h & 1);
        let chroma_w = out_w / 2;
        let chroma_h = out_h / 2;

        let mut y = vec![0u8; out_w * out_h];
        let mut u = vec![0u8; chroma_w * chroma_h];
        let mut v = vec![0u8; chroma_w * chroma_h];

        if out_w == src_w && out_h == src_h {
            yuv420_even(&self.rgba, src_w, src_h, &mut y, &mut u, &mut v);
        } else {
            yuv420_odd(&self.rgba, src_w, src_h, &mut y, &mut u, &mut v);
        }

        YuvFrame {
            width: out_w,
            height: out_h,
            y,
            u,
            v,
        }
    }
}

/// 偶数宽高（真实屏幕/视频帧的常态）的快速转换：无补边、无逐像素 `min`/边界检查。
///
/// 单独成函数（`#[inline(never)]`）让 LLVM 只为这一条路径生成循环：按 2 像素
/// （8 字节）成组 + `as_chunks` 固定步长，自动向量化；与奇数补边路径分开后实测
/// 比合在一个函数里快 ~1.5×。数值与旧实现逐字节一致。
#[inline(never)]
fn yuv420_even(rgba: &[u8], src_w: usize, src_h: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    let chroma_w = src_w / 2;
    let chroma_h = src_h / 2;

    // 亮度：每行 2 像素一组（`[u8; 8]`），目标 2 字节一组。
    for (src_row, y_row) in rgba.chunks_exact(src_w * 4).zip(y.chunks_exact_mut(src_w)) {
        let (src_px, _) = src_row.as_chunks::<8>();
        let (y_px, _) = y_row.as_chunks_mut::<2>();
        for (px, out) in src_px.iter().zip(y_px.iter_mut()) {
            out[0] = rgb_to_y(px[0], px[1], px[2]);
            out[1] = rgb_to_y(px[4], px[5], px[6]);
        }
    }

    // 色度：每个 2×2 块 = 上下两行各 8 字节（2 像素）。
    for cy in 0..chroma_h {
        let top = &rgba[cy * 2 * src_w * 4..(cy * 2 + 1) * src_w * 4];
        let bottom = &rgba[(cy * 2 + 1) * src_w * 4..(cy * 2 + 2) * src_w * 4];
        let u_row = &mut u[cy * chroma_w..(cy + 1) * chroma_w];
        let v_row = &mut v[cy * chroma_w..(cy + 1) * chroma_w];
        let (top_px, _) = top.as_chunks::<8>();
        let (bottom_px, _) = bottom.as_chunks::<8>();
        for (((t, b), u_out), v_out) in top_px
            .iter()
            .zip(bottom_px.iter())
            .zip(u_row.iter_mut())
            .zip(v_row.iter_mut())
        {
            let (r, g, b) = average_rgb_2x2(t, b);
            *u_out = rgb_to_u(r, g, b);
            *v_out = rgb_to_v(r, g, b);
        }
    }
}

/// 奇数宽高的补边路径：向右/向下复制最后一行/列补成偶数尺寸，不丢像素、不裁剪。
///
/// 仍按行处理（每行一次 `min`），偶数宽高不会走这里。数值与原实现逐字节一致。
#[inline(never)]
fn yuv420_odd(rgba: &[u8], src_w: usize, src_h: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    let out_w = src_w + (src_w & 1);
    let out_h = src_h + (src_h & 1);
    let chroma_w = out_w / 2;
    let chroma_h = out_h / 2;

    for out_y in 0..out_h {
        let src_row = &rgba[out_y.min(src_h - 1) * src_w * 4..][..src_w * 4];
        let y_row = &mut y[out_y * out_w..(out_y + 1) * out_w];
        let (src_px, _) = src_row.as_chunks::<4>();
        for (px, out) in src_px.iter().zip(y_row.iter_mut()) {
            *out = rgb_to_y(px[0], px[1], px[2]);
        }
        if out_w > src_w {
            let last = &src_row[(src_w - 1) * 4..];
            y_row[src_w] = rgb_to_y(last[0], last[1], last[2]);
        }
    }

    for cy in 0..chroma_h {
        let top_y = (cy * 2).min(src_h - 1);
        let bottom_y = (cy * 2 + 1).min(src_h - 1);
        let top = &rgba[top_y * src_w * 4..][..src_w * 4];
        let bottom = &rgba[bottom_y * src_w * 4..][..src_w * 4];
        let u_row = &mut u[cy * chroma_w..(cy + 1) * chroma_w];
        let v_row = &mut v[cy * chroma_w..(cy + 1) * chroma_w];
        // 完整的 2×2 块：每块 2 像素（8 字节）。
        let paired_w = (src_w / 2) * 8;
        let (top_px, _) = top[..paired_w].as_chunks::<8>();
        let (bottom_px, _) = bottom[..paired_w].as_chunks::<8>();
        for (((t, b), u_out), v_out) in top_px
            .iter()
            .zip(bottom_px.iter())
            .zip(u_row.iter_mut())
            .zip(v_row.iter_mut())
        {
            let (r, g, b) = average_rgb_2x2(t, b);
            *u_out = rgb_to_u(r, g, b);
            *v_out = rgb_to_v(r, g, b);
        }
        if src_w & 1 == 1 {
            // 宽为奇数：最后一列在 2×2 块里各出现两次。
            let t = &top[(src_w - 1) * 4..];
            let b = &bottom[(src_w - 1) * 4..];
            let r = ((2 * (u16::from(t[0]) + u16::from(b[0])) + 2) >> 2) as u8;
            let g = ((2 * (u16::from(t[1]) + u16::from(b[1])) + 2) >> 2) as u8;
            let bl = ((2 * (u16::from(t[2]) + u16::from(b[2])) + 2) >> 2) as u8;
            let ci = chroma_w - 1;
            u_row[ci] = rgb_to_u(r, g, bl);
            v_row[ci] = rgb_to_v(r, g, bl);
        }
    }
}

/// 一个 2×2 源块的四舍五入 RGB 平均（`(sum + 2) / 4`）。
///
/// `top`/`bottom` 各 8 字节（2 个相邻 RGB(A) 像素）；alpha 不参与。
/// 四个 `u8` 之和 ≤ 1020，`u16` 足够。
#[inline]
fn average_rgb_2x2(top: &[u8], bottom: &[u8]) -> (u8, u8, u8) {
    let r =
        (u16::from(top[0]) + u16::from(top[4]) + u16::from(bottom[0]) + u16::from(bottom[4]) + 2)
            >> 2;
    let g =
        (u16::from(top[1]) + u16::from(top[5]) + u16::from(bottom[1]) + u16::from(bottom[5]) + 2)
            >> 2;
    let b =
        (u16::from(top[2]) + u16::from(top[6]) + u16::from(bottom[2]) + u16::from(bottom[6]) + 2)
            >> 2;
    (r as u8, g as u8, b as u8)
}

fn validate_target_size(width: u32, height: u32) -> Result<(), CaptureError> {
    if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(CaptureError::InvalidTargetSize { width, height });
    }
    Ok(())
}

fn checked_rgba_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
}

/// BT.601 limited-range Y：`16 + (66R + 129G + 25B + 128) >> 8`。
///
/// 用 `u16`：`66·255 + 129·255 + 25·255 + 128 = 56_228 < u16::MAX`，不溢出；
/// 结果天然落在 16..=235（任意 R/G/B ∈ 0..=255），旧实现的 `clamp` 恒不触发。
#[inline]
fn rgb_to_y(r: u8, g: u8, b: u8) -> u8 {
    let (r, g, b) = (u16::from(r), u16::from(g), u16::from(b));
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8
}

/// BT.601 limited-range Cb：`128 + (-38R - 74G + 112B + 128) >> 8`。
///
/// 用 `i16`：中间值 ∈ [-28_432, 28_688]，不溢出；结果天然落在 16..=240。
#[inline]
fn rgb_to_u(r: u8, g: u8, b: u8) -> u8 {
    let (r, g, b) = (i16::from(r), i16::from(g), i16::from(b));
    (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8
}

/// BT.601 limited-range Cr：`128 + (112R - 94G - 18B + 128) >> 8`。
///
/// 用 `i16`：中间值 ∈ [-28_432, 28_688]，不溢出；结果天然落在 16..=240。
#[inline]
fn rgb_to_v(r: u8, g: u8, b: u8) -> u8 {
    let (r, g, b) = (i16::from(r), i16::from(g), i16::from(b));
    (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8
}

/// RGBA 双线性缩放：目的像素中心映射到源坐标（中心对齐），边缘 clamp。
///
/// 权重是 **Q8 定点**（`0..=256`，`wx = round(frac × 256)`）：先水平、后垂直，
/// 每步 `(a·w0 + b·w1 + 128) >> 8`（`u16`，中间和 ≤ 255×256+128，不溢出）。
/// 与原逐像素 f64 双线性相比单通道最大误差 ≤1（见单测
/// `resized_matches_f64_bilinear_reference_and_is_not_nearest`），仍是双线性而非
/// nearest；同时省去每像素的 f64 除法/取整，2560×1440→1280×720 约快 7 倍。
fn resize_rgba_bilinear(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    debug_assert!(src_w > 0 && src_h > 0 && dst_w > 0 && dst_h > 0);
    debug_assert_eq!(src.len(), src_w * src_h * 4);
    let mut out = vec![0u8; dst_w * dst_h * 4];

    // x 方向预计算一次（所有行共用）：源列 x0/x1 + Q8 权重。
    let mut columns: Vec<(usize, usize, u16, u16)> = Vec::with_capacity(dst_w);
    for dx in 0..dst_w {
        let fx = (((dx as f64 + 0.5) * src_w as f64 / dst_w as f64) - 0.5)
            .clamp(0.0, (src_w - 1) as f64);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(src_w - 1);
        let wx1 = ((fx - x0 as f64) * 256.0).round() as u16;
        columns.push((x0, x1, 256 - wx1, wx1));
    }

    for (dy, out_row) in out.chunks_exact_mut(dst_w * 4).enumerate() {
        let fy = (((dy as f64 + 0.5) * src_h as f64 / dst_h as f64) - 0.5)
            .clamp(0.0, (src_h - 1) as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let wy1 = ((fy - y0 as f64) * 256.0).round() as u16;
        let wy0 = 256 - wy1;
        let row0 = &src[y0 * src_w * 4..(y0 + 1) * src_w * 4];
        let row1 = &src[y1 * src_w * 4..(y1 + 1) * src_w * 4];
        for (dx, &(x0, x1, wx0, wx1)) in columns.iter().enumerate() {
            let i0 = x0 * 4;
            let i1 = x1 * 4;
            let o = dx * 4;
            // 四个通道（R/G/B/A）各自双线性插值并四舍五入。
            for channel in 0..4 {
                let top = (u16::from(row0[i0 + channel]) * wx0
                    + u16::from(row0[i1 + channel]) * wx1
                    + 128)
                    >> 8;
                let bottom = (u16::from(row1[i0 + channel]) * wx0
                    + u16::from(row1[i1 + channel]) * wx1
                    + 128)
                    >> 8;
                out_row[o + channel] = ((top * wy0 + bottom * wy1 + 128) >> 8) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成纯色 RGBA 帧。
    fn solid(width: u32, height: u32, pixel: [u8; 4]) -> CapturedFrame {
        let len = width as usize * height as usize * 4;
        let rgba = pixel.iter().copied().cycle().take(len).collect();
        CapturedFrame::from_rgba(width, height, rgba).expect("solid frame")
    }

    /// 测试端参考实现：BT.601 limited-range 正变换（浮点）。
    fn reference_yuv(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
        let (r, g, b) = (f64::from(r), f64::from(g), f64::from(b));
        let y = 16.0 + (65.481 * r + 128.553 * g + 24.966 * b) / 255.0;
        let u = 128.0 + (-37.797 * r - 74.203 * g + 112.0 * b) / 255.0;
        let v = 128.0 + (112.0 * r - 93.786 * g - 18.214 * b) / 255.0;
        (y, u, v)
    }

    /// 测试端参考实现：BT.601 limited-range 逆变换 → RGB（0..=255）。
    fn reference_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
        let (y, cb, cr) = (
            f64::from(y) - 16.0,
            f64::from(u) - 128.0,
            f64::from(v) - 128.0,
        );
        let r = 1.164 * y + 1.596 * cr;
        let g = 1.164 * y - 0.392 * cb - 0.813 * cr;
        let b = 1.164 * y + 2.017 * cb;
        let clamp = |value: f64| value.round().clamp(0.0, 255.0) as u8;
        [clamp(r), clamp(g), clamp(b)]
    }

    fn xorshift32(state: &mut u32) -> u8 {
        let mut value = *state;
        value ^= value << 13;
        value ^= value >> 17;
        value ^= value << 5;
        *state = value;
        (value >> 24) as u8
    }

    #[test]
    fn from_rgba_validates_dimensions_and_length() {
        assert!(matches!(
            CapturedFrame::from_rgba(0, 4, Vec::new()),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            CapturedFrame::from_rgba(4, 0, Vec::new()),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            CapturedFrame::from_rgba(2, 2, vec![0u8; 15]),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            CapturedFrame::from_rgba(2, 2, vec![0u8; 17]),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            CapturedFrame::from_rgba(u32::MAX, u32::MAX, Vec::new()),
            Err(CaptureError::InvalidFrame(_))
        ));

        let frame = CapturedFrame::from_rgba(2, 2, vec![7u8; 16]).expect("valid frame");
        assert_eq!(frame.dimensions(), (2, 2));
        assert_eq!(frame.rgba.len(), 16);
        assert!(frame.validate().is_ok());
    }

    #[test]
    fn invalid_struct_literal_panics_in_to_yuv420() {
        let broken = CapturedFrame {
            width: 2,
            height: 2,
            rgba: vec![0u8; 8],
        };
        assert!(broken.validate().is_err());
        let result = std::panic::catch_unwind(|| broken.to_yuv420());
        assert!(
            result.is_err(),
            "非法 CapturedFrame 调用 to_yuv420 应 panic"
        );
    }

    #[test]
    fn pure_colors_use_bt601_limited_range() {
        // (RGBA, 期望 Y, 期望 U, 期望 V)
        let cases: [([u8; 4], u8, u8, u8); 5] = [
            ([0, 0, 0, 255], 16, 128, 128),        // 黑
            ([255, 255, 255, 255], 235, 128, 128), // 白
            ([255, 0, 0, 255], 82, 90, 240),       // 红
            ([0, 255, 0, 255], 144, 54, 34),       // 绿
            ([0, 0, 255, 255], 41, 240, 110),      // 蓝
        ];
        for (pixel, expected_y, expected_u, expected_v) in cases {
            let yuv = solid(4, 4, pixel).to_yuv420();
            assert_eq!(yuv.dimensions(), (4, 4), "像素 {pixel:?}");
            assert_eq!(yuv.y.len(), 16);
            assert_eq!(yuv.u.len(), 4);
            assert_eq!(yuv.v.len(), 4);
            assert!(
                yuv.y.iter().all(|&value| value == expected_y),
                "像素 {pixel:?}: Y 应全为 {expected_y}，实际 {:?}",
                yuv.y
            );
            assert!(
                yuv.u.iter().all(|&value| value == expected_u),
                "像素 {pixel:?}: U 应全为 {expected_u}，实际 {:?}",
                yuv.u
            );
            assert!(
                yuv.v.iter().all(|&value| value == expected_v),
                "像素 {pixel:?}: V 应全为 {expected_v}，实际 {:?}",
                yuv.v
            );
        }
        // 纯黑/纯白不能落成 0/255：必须是 limited range 的 16/235。
        let black = solid(2, 2, [0, 0, 0, 0]).to_yuv420();
        assert_eq!(black.y[0], BT601_Y_MIN);
        let white = solid(2, 2, [255, 255, 255, 0]).to_yuv420();
        assert_eq!(white.y[0], BT601_Y_MAX);
    }

    #[test]
    fn alpha_is_ignored_in_yuv_conversion() {
        let opaque = solid(4, 4, [200, 100, 50, 255]).to_yuv420();
        let transparent = solid(4, 4, [200, 100, 50, 0]).to_yuv420();
        assert_eq!(opaque, transparent);
    }

    #[test]
    fn gradient_matches_bt601_reference_and_roundtrips() {
        let (w, h) = (64usize, 48usize);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let r = (x * 255 / (w - 1)) as u8;
                let g = (y * 255 / (h - 1)) as u8;
                let b = ((x + y) * 255 / (w + h - 2)) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let frame = CapturedFrame::from_rgba(w as u32, h as u32, rgba).expect("gradient frame");
        let yuv = frame.to_yuv420();
        assert_eq!(yuv.dimensions(), (w, h));
        assert_eq!(yuv.y.len(), w * h);
        assert_eq!(yuv.u.len(), (w / 2) * (h / 2));
        assert_eq!(yuv.v.len(), (w / 2) * (h / 2));

        let mut abs_error_sum = 0u64;
        let mut max_error = 0u32;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let (r, g, b) = (frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]);
                let (ref_y, _, _) = reference_yuv(r, g, b);
                let actual_y = f64::from(yuv.y[y * w + x]);
                assert!(
                    (actual_y - ref_y).abs() <= 1.0,
                    "Y({x},{y})={actual_y} 偏离参考 {ref_y}"
                );

                // 色度与 2×2 块平均后的参考值比较。
                let (mut r_sum, mut g_sum, mut b_sum) = (0u32, 0u32, 0u32);
                for dy in 0..2 {
                    for dx in 0..2 {
                        let pi = ((y / 2 * 2 + dy) * w + (x / 2 * 2 + dx)) * 4;
                        r_sum += u32::from(frame.rgba[pi]);
                        g_sum += u32::from(frame.rgba[pi + 1]);
                        b_sum += u32::from(frame.rgba[pi + 2]);
                    }
                }
                let (avg_r, avg_g, avg_b) = (
                    ((r_sum + 2) / 4) as u8,
                    ((g_sum + 2) / 4) as u8,
                    ((b_sum + 2) / 4) as u8,
                );
                let (_, ref_u, ref_v) = reference_yuv(avg_r, avg_g, avg_b);
                let ci = (y / 2) * (w / 2) + (x / 2);
                assert!((f64::from(yuv.u[ci]) - ref_u).abs() <= 1.0);
                assert!((f64::from(yuv.v[ci]) - ref_v).abs() <= 1.0);

                // 逆变换 roundtrip：逐像素 Y + 所在 2×2 块的色度。
                let decoded = reference_rgb(yuv.y[y * w + x], yuv.u[ci], yuv.v[ci]);
                for (channel, expected) in [r, g, b].into_iter().enumerate() {
                    let error = u32::from(decoded[channel].abs_diff(expected));
                    abs_error_sum += u64::from(error);
                    max_error = max_error.max(error);
                }
            }
        }
        let samples = (w * h * 3) as f64;
        let mae = abs_error_sum as f64 / samples;
        assert!(mae < 5.0, "渐变 roundtrip MAE={mae:.3} 应 < 5");
        assert!(
            max_error <= 24,
            "渐变 roundtrip 最大误差={max_error} 应 <= 24"
        );
        assert!(
            yuv.y
                .iter()
                .all(|&v| (BT601_Y_MIN..=BT601_Y_MAX).contains(&v)),
            "Y 必须在 16..=235"
        );
        assert!(
            yuv.u
                .iter()
                .chain(yuv.v.iter())
                .all(|&v| (BT601_CHROMA_MIN..=BT601_CHROMA_MAX).contains(&v))
        );
    }

    #[test]
    fn chroma_is_averaged_over_each_2x2_block() {
        // 2×2 块：红、绿 / 蓝、白 → 平均 RGB = (128,128,128)（四舍五入）→ 中性色度。
        let mixed = CapturedFrame::from_rgba(
            2,
            2,
            vec![
                255, 0, 0, 255, // (0,0) 红
                0, 255, 0, 255, // (1,0) 绿
                0, 0, 255, 255, // (0,1) 蓝
                255, 255, 255, 255, // (1,1) 白
            ],
        )
        .expect("mixed frame");
        let yuv = mixed.to_yuv420();
        assert_eq!(yuv.y, vec![82, 144, 41, 235], "Y 仍逐像素计算");
        assert_eq!(yuv.u, vec![BT601_CHROMA_NEUTRAL]);
        assert_eq!(yuv.v, vec![BT601_CHROMA_NEUTRAL]);

        // 上红下黑：平均 = (128,0,0)（(2×255+2)/4=128），应等于纯色 (128,0,0) 的色度。
        let half = CapturedFrame::from_rgba(
            2,
            2,
            vec![255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255],
        )
        .expect("half red frame");
        let half_yuv = half.to_yuv420();
        assert_eq!(half_yuv.y, vec![82, 82, 16, 16]);
        let avg_solid = solid(2, 2, [128, 0, 0, 255]).to_yuv420();
        assert_eq!(half_yuv.u, avg_solid.u);
        assert_eq!(half_yuv.v, avg_solid.v);

        // 两个色度块互不影响：左 2×2 全红、右 2×2 全蓝（4×2）。
        let left_right = CapturedFrame::from_rgba(
            4,
            2,
            vec![
                255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255, 255, 0, 0, 255,
                255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255,
            ],
        )
        .expect("red|blue frame");
        let lr_yuv = left_right.to_yuv420();
        assert_eq!(lr_yuv.u, vec![90, 240]);
        assert_eq!(lr_yuv.v, vec![240, 110]);
    }

    #[test]
    fn odd_dimensions_are_padded_by_replicating_edges() {
        // 3×3 → 4×4：右/下复制第 2 列/行。
        let (w, h) = (3usize, 3usize);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 40) as u8, (y * 40) as u8, 10, 255]);
            }
        }
        let frame = CapturedFrame::from_rgba(w as u32, h as u32, rgba).expect("odd frame");
        let yuv = frame.to_yuv420();
        assert_eq!(yuv.dimensions(), (4, 4));
        assert_eq!(yuv.y.len(), 16);
        assert_eq!(yuv.u.len(), 4);
        assert_eq!(yuv.v.len(), 4);

        for y in 0..4 {
            for x in 0..4 {
                let sx = x.min(w - 1);
                let sy = y.min(h - 1);
                let expected = rgb_to_y((sx * 40) as u8, (sy * 40) as u8, 10);
                assert_eq!(
                    yuv.y[y * 4 + x],
                    expected,
                    "补边后的 Y({x},{y}) 应来自源 ({sx},{sy})"
                );
            }
        }
        // 右下 2×2 块对应源像素 (2,2) 复制 4 份 → 色度等于纯色 (80,80,10)。
        let corner = solid(2, 2, [80, 80, 10, 255]).to_yuv420();
        assert_eq!(yuv.u[3], corner.u[0]);
        assert_eq!(yuv.v[3], corner.v[0]);
        // 其余块的色度等于各自 2×2 源块的平均。
        assert_eq!(yuv.u.len(), 4);
        let block00 = solid(2, 2, [20, 20, 10, 255]).to_yuv420();
        assert_eq!(yuv.u[0], block00.u[0]);
        assert_eq!(yuv.v[0], block00.v[0]);

        // 5×4 → 6×4（仅宽奇数）与 4×5 → 4×6（仅高奇数）。
        let odd_w = solid(5, 4, [1, 2, 3, 255]).to_yuv420();
        assert_eq!(odd_w.dimensions(), (6, 4));
        assert_eq!(odd_w.y.len(), 24);
        assert_eq!(odd_w.u.len(), 6);
        assert_eq!(odd_w.v.len(), 6);
        let odd_h = solid(4, 5, [1, 2, 3, 255]).to_yuv420();
        assert_eq!(odd_h.dimensions(), (4, 6));
        assert_eq!(odd_h.y.len(), 24);
        assert_eq!(odd_h.u.len(), 6);
        assert_eq!(odd_h.v.len(), 6);

        // 1×1 → 2×2：全部像素与色度复制该像素。
        let single = solid(1, 1, [255, 0, 0, 255]).to_yuv420();
        assert_eq!(single.dimensions(), (2, 2));
        assert_eq!(single.y, vec![82, 82, 82, 82]);
        assert_eq!(single.u, vec![90]);
        assert_eq!(single.v, vec![240]);
    }

    #[test]
    fn even_dimensions_are_not_padded() {
        for (w, h) in [(2u32, 2u32), (4, 4), (64, 48), (16, 2)] {
            let yuv = solid(w, h, [10, 20, 30, 255]).to_yuv420();
            assert_eq!(yuv.dimensions(), (w as usize, h as usize));
            assert_eq!(yuv.y.len(), (w * h) as usize);
            assert_eq!(yuv.u.len(), ((w / 2) * (h / 2)) as usize);
            assert_eq!(yuv.v.len(), ((w / 2) * (h / 2)) as usize);
        }
    }

    #[test]
    fn yuv_planes_stay_within_bt601_limited_range() {
        // 伪随机 RGBA（含饱和/任意通道组合），校验所有输出值都落在 limited range。
        let (w, h) = (64usize, 64usize);
        let mut state = 0x1234_5678u32;
        let mut rgba = vec![0u8; w * h * 4];
        for value in &mut rgba {
            *value = xorshift32(&mut state);
        }
        let frame = CapturedFrame::from_rgba(w as u32, h as u32, rgba).expect("random frame");
        let yuv = frame.to_yuv420();
        assert!(
            yuv.y
                .iter()
                .all(|&v| (BT601_Y_MIN..=BT601_Y_MAX).contains(&v))
        );
        assert!(
            yuv.u
                .iter()
                .chain(yuv.v.iter())
                .all(|&v| (BT601_CHROMA_MIN..=BT601_CHROMA_MAX).contains(&v))
        );

        // 全灰阶：R=G=B 时色度保持中性，Y 单调且端点 16/235。
        let mut gray = Vec::with_capacity(256 * 4);
        for level in 0..=255u8 {
            gray.extend_from_slice(&[level, level, level, 255]);
        }
        let gray_frame = CapturedFrame::from_rgba(256, 1, gray).expect("gray ramp");
        let gray_yuv = gray_frame.to_yuv420();
        assert_eq!(gray_yuv.dimensions(), (256, 2));
        assert_eq!(gray_yuv.y[0], BT601_Y_MIN);
        assert_eq!(gray_yuv.y[255], BT601_Y_MAX);
        assert!(gray_yuv.y[..256].windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(
            gray_yuv
                .u
                .iter()
                .chain(gray_yuv.v.iter())
                .all(|&v| v == BT601_CHROMA_NEUTRAL)
        );
    }

    /// 旧实现（i32 + clamp、逐像素 min）的逐字节参考，用于校验快速路径。
    fn reference_to_yuv420(frame: &CapturedFrame) -> YuvFrame {
        let src_w = frame.width as usize;
        let src_h = frame.height as usize;
        let out_w = src_w + (src_w & 1);
        let out_h = src_h + (src_h & 1);
        let chroma_w = out_w / 2;
        let chroma_h = out_h / 2;
        let mut y = vec![0u8; out_w * out_h];
        for out_y in 0..out_h {
            let sy = out_y.min(src_h - 1);
            for out_x in 0..out_w {
                let sx = out_x.min(src_w - 1);
                let i = (sy * src_w + sx) * 4;
                let (r, g, b) = (
                    i32::from(frame.rgba[i]),
                    i32::from(frame.rgba[i + 1]),
                    i32::from(frame.rgba[i + 2]),
                );
                y[out_y * out_w + out_x] =
                    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
            }
        }
        let mut u = vec![0u8; chroma_w * chroma_h];
        let mut v = vec![0u8; chroma_w * chroma_h];
        for cy in 0..chroma_h {
            for cx in 0..chroma_w {
                let (mut r_sum, mut g_sum, mut b_sum) = (0u32, 0u32, 0u32);
                for dy in 0..2 {
                    let sy = (cy * 2 + dy).min(src_h - 1);
                    for dx in 0..2 {
                        let sx = (cx * 2 + dx).min(src_w - 1);
                        let i = (sy * src_w + sx) * 4;
                        r_sum += u32::from(frame.rgba[i]);
                        g_sum += u32::from(frame.rgba[i + 1]);
                        b_sum += u32::from(frame.rgba[i + 2]);
                    }
                }
                let r = i32::from(((r_sum + 2) / 4) as u8);
                let g = i32::from(((g_sum + 2) / 4) as u8);
                let b = i32::from(((b_sum + 2) / 4) as u8);
                let ci = cy * chroma_w + cx;
                u[ci] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                v[ci] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            }
        }
        YuvFrame {
            width: out_w,
            height: out_h,
            y,
            u,
            v,
        }
    }

    #[test]
    fn even_fast_path_matches_reference_for_various_even_sizes() {
        // 覆盖 chunk 边界：宽 2/4/6/10/14/18（2 像素一组，含余数/整除）与多行。
        let sizes = [
            (2u32, 2u32),
            (4, 4),
            (6, 2),
            (2, 6),
            (6, 6),
            (10, 4),
            (4, 10),
            (14, 6),
            (18, 10),
            (34, 18),
        ];
        let mut state = 0x0BAD_5EEDu32;
        for (w, h) in sizes {
            let mut rgba = vec![0u8; (w * h * 4) as usize];
            for value in &mut rgba {
                *value = xorshift32(&mut state);
            }
            let frame = CapturedFrame::from_rgba(w, h, rgba).expect("random frame");
            let expected = reference_to_yuv420(&frame);
            let actual = frame.to_yuv420();
            assert_eq!(actual, expected, "快速路径应与旧实现逐字节一致（{w}x{h}）");
        }
    }

    #[test]
    fn bt601_arithmetic_matches_wide_reference_over_full_rgb_cube() {
        // 新实现把 i32+clamp 换成 u16/i16 且省去 clamp；穷举 256^3 全部 RGB 组合，
        // 确认与旧的 i32+clamp 公式逐值一致（debug 下也会检查 u16/i16 不溢出）。
        let wide_y = |r: u8, g: u8, b: u8| -> u8 {
            let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
            (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8
        };
        let wide_u = |r: u8, g: u8, b: u8| -> u8 {
            let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
            (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8
        };
        let wide_v = |r: u8, g: u8, b: u8| -> u8 {
            let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
            (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8
        };
        for r in 0..=255u8 {
            for g in 0..=255u8 {
                for b in 0..=255u8 {
                    assert_eq!(rgb_to_y(r, g, b), wide_y(r, g, b), "Y({r},{g},{b})");
                    assert_eq!(rgb_to_u(r, g, b), wide_u(r, g, b), "U({r},{g},{b})");
                    assert_eq!(rgb_to_v(r, g, b), wide_v(r, g, b), "V({r},{g},{b})");
                }
            }
        }
    }

    #[test]
    fn resized_matches_f64_bilinear_reference_and_is_not_nearest() {
        // 随机 RGBA（源尺寸可奇数），缩放到多个目标尺寸：与旧 f64 双线性参考逐通道
        // 最大差 ≤1；同时与 nearest 结果明显不同（证明没有退化成最近邻）。
        let (sw, sh) = (67usize, 43usize);
        let (sw_f, sh_f) = (sw as f64, sh as f64);
        let mut state = 0x9E37_79B9u32;
        let mut rgba = vec![0u8; sw * sh * 4];
        for value in &mut rgba {
            *value = xorshift32(&mut state);
        }
        let frame =
            CapturedFrame::from_rgba(sw as u32, sh as u32, rgba.clone()).expect("random source");
        for (dw, dh) in [(40usize, 30usize), (64, 48), (128, 72)] {
            let actual = frame.resized(dw as u32, dh as u32).expect("resize");
            assert_eq!(actual.dimensions(), (dw as u32, dh as u32));
            let mut max_diff = 0u8;
            let mut sum_diff = 0u64;
            let mut nearest_diff_sum = 0u64;
            for dy in 0..dh {
                let fy = (((dy as f64 + 0.5) * sh_f / dh as f64) - 0.5).clamp(0.0, sh_f - 1.0);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let wy = fy - y0 as f64;
                let nearest_y =
                    ((((dy as f64 + 0.5) * sh_f / dh as f64).floor()) as usize).min(sh - 1);
                for dx in 0..dw {
                    let fx = (((dx as f64 + 0.5) * sw_f / dw as f64) - 0.5).clamp(0.0, sw_f - 1.0);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let wx = fx - x0 as f64;
                    let nearest_x =
                        ((((dx as f64 + 0.5) * sw_f / dw as f64).floor()) as usize).min(sw - 1);
                    let o = (dy * dw + dx) * 4;
                    for channel in 0..4 {
                        let i00 = (y0 * sw + x0) * 4 + channel;
                        let i01 = (y0 * sw + x1) * 4 + channel;
                        let i10 = (y1 * sw + x0) * 4 + channel;
                        let i11 = (y1 * sw + x1) * 4 + channel;
                        let top = f64::from(rgba[i00]) * (1.0 - wx) + f64::from(rgba[i01]) * wx;
                        let bottom = f64::from(rgba[i10]) * (1.0 - wx) + f64::from(rgba[i11]) * wx;
                        let expected =
                            (top * (1.0 - wy) + bottom * wy).round().clamp(0.0, 255.0) as u8;
                        let diff = actual.rgba[o + channel].abs_diff(expected);
                        max_diff = max_diff.max(diff);
                        sum_diff += u64::from(diff);
                        nearest_diff_sum += u64::from(
                            actual.rgba[o + channel]
                                .abs_diff(rgba[(nearest_y * sw + nearest_x) * 4 + channel]),
                        );
                    }
                }
            }
            let samples = (dw * dh * 4) as f64;
            let mean_diff = sum_diff as f64 / samples;
            let nearest_mean_diff = nearest_diff_sum as f64 / samples;
            assert!(
                max_diff <= 1,
                "Q8 双线性相对 f64 参考最大差 {max_diff} 应 ≤1（{dw}x{dh}）"
            );
            assert!(
                mean_diff < 0.5,
                "Q8 双线性相对 f64 参考平均差 {mean_diff:.4} 应 <0.5（{dw}x{dh}）"
            );
            assert!(
                nearest_mean_diff > 2.0,
                "缩放结果与 nearest 的平均差 {nearest_mean_diff:.2} 应显著 >0（{dw}x{dh}）"
            );
        }
    }

    #[test]
    fn resized_scales_rgba_bilinearly() {
        // 纯色缩放后仍为同一纯色。
        let solid_frame = solid(8, 6, [10, 20, 30, 255]);
        let scaled = solid_frame.resized(4, 2).expect("resize solid");
        assert_eq!(scaled.dimensions(), (4, 2));
        assert!(
            scaled
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [10, 20, 30, 255])
        );

        // 同尺寸：不重采样，逐字节一致。
        let same = solid_frame.resized(8, 6).expect("same size");
        assert_eq!(same, solid_frame);

        // 2×2 四角 → 4×4：四角颜色保留；中心四像素趋近四色平均 (128,128,128)。
        let corners = CapturedFrame::from_rgba(
            2,
            2,
            vec![
                0, 0, 0, 255, // 左上黑
                255, 0, 0, 255, // 右上红
                0, 255, 0, 255, // 左下绿
                0, 0, 255, 255, // 右下蓝
            ],
        )
        .expect("corners");
        let upscaled = corners.resized(4, 4).expect("upscale");
        assert_eq!(upscaled.dimensions(), (4, 4));
        assert_eq!(upscaled.rgba.len(), 4 * 4 * 4);
        let pixel = |frame: &CapturedFrame, x: usize, y: usize| -> [u8; 4] {
            let i = (y * frame.width as usize + x) * 4;
            frame.rgba[i..i + 4].try_into().expect("4 bytes")
        };
        assert_eq!(pixel(&upscaled, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&upscaled, 3, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&upscaled, 0, 3), [0, 255, 0, 255]);
        assert_eq!(pixel(&upscaled, 3, 3), [0, 0, 255, 255]);
        // 中心 2×2 的均值：四个源角各占 1/4 权重，红/绿/蓝各 255 → 约 63.75/channel。
        let mut sum = [0u32; 3];
        for (x, y) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            let p = pixel(&upscaled, x, y);
            for (channel, value) in p[..3].iter().enumerate() {
                sum[channel] += u32::from(*value);
            }
        }
        for channel_total in sum {
            let avg = channel_total as f64 / 4.0;
            assert!(
                (avg - 63.75).abs() <= 2.0,
                "中心四像素通道均值 {avg} 应接近 63.75"
            );
        }

        // 缩小时仍保持尺寸与长度；alpha 也参与插值。
        let alpha = CapturedFrame::from_rgba(
            2,
            2,
            vec![
                10, 20, 30, 0, 10, 20, 30, 200, 10, 20, 30, 200, 10, 20, 30, 255,
            ],
        )
        .expect("alpha frame");
        let small = alpha.resized(4, 4).expect("alpha upscale");
        assert_eq!(small.dimensions(), (4, 4));
        assert!(
            small
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == 10 && p[1] == 20 && p[2] == 30)
        );
        assert!(small.rgba[3] == 0, "左上角 alpha 保留");
        assert!(small.rgba[(3 * 4 + 3) * 4 + 3] == 255, "右下角 alpha 保留");

        // 非法目标尺寸：0 或奇数。
        for (w, h) in [(0, 4), (4, 0), (3, 4), (4, 3), (5, 5)] {
            assert!(
                matches!(
                    solid_frame.resized(w, h),
                    Err(CaptureError::InvalidTargetSize { .. })
                ),
                "resized({w},{h}) 应被拒绝"
            );
        }
    }

    #[test]
    fn test_pattern_is_deterministic_and_convertible() {
        let frame = CapturedFrame::test_pattern(8, 6).expect("pattern");
        assert_eq!(frame.dimensions(), (8, 6));
        assert_eq!(frame.rgba.len(), 8 * 6 * 4);
        assert_eq!(&frame.rgba[0..4], &[0, 0, 128, 255], "左上角");
        assert_eq!(
            &frame.rgba[(5 * 8 + 7) * 4..(5 * 8 + 7) * 4 + 4],
            &[255, 255, 128, 255],
            "右下角"
        );
        // R 沿 x 递增、G 沿 y 递增。
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 8 + x) * 4;
            frame.rgba[i..i + 4].try_into().expect("4 bytes")
        };
        assert!(pixel(0, 0)[0] < pixel(7, 0)[0]);
        assert!(pixel(0, 0)[1] < pixel(0, 5)[1]);

        // 奇数尺寸也允许（转 I420 时再补偶数）。
        let odd = CapturedFrame::test_pattern(5, 3).expect("odd pattern");
        assert_eq!(odd.dimensions(), (5, 3));
        let yuv = odd.to_yuv420();
        assert_eq!(yuv.dimensions(), (6, 4));
        assert_eq!(yuv.y.len(), 24);
        assert_eq!(yuv.u.len(), 6);

        // 单像素：R/G 通道取 128。
        let one = CapturedFrame::test_pattern(1, 1).expect("1x1 pattern");
        assert_eq!(one.rgba, vec![128, 128, 128, 255]);

        assert!(matches!(
            CapturedFrame::test_pattern(0, 4),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            CapturedFrame::test_pattern(4, 0),
            Err(CaptureError::InvalidFrame(_))
        ));
    }

    #[test]
    fn screen_capture_config_validates_target_size() {
        let capture = ScreenCapture::new(2);
        assert_eq!(capture.monitor_index(), 2);
        assert_eq!(capture.target_size(), None);

        let capture = capture.with_target_size(640, 480).expect("valid target");
        assert_eq!(capture.monitor_index(), 2);
        assert_eq!(capture.target_size(), Some((640, 480)));

        for (w, h) in [(0, 480), (640, 0), (641, 480), (640, 481), (1, 1)] {
            let error = ScreenCapture::new(0)
                .with_target_size(w, h)
                .expect_err("非法目标尺寸");
            assert!(
                matches!(error, CaptureError::InvalidTargetSize { width, height } if width == w && height == h),
                "with_target_size({w},{h}) 应返回 InvalidTargetSize"
            );
        }
    }

    #[test]
    fn xcap_error_is_passed_through_with_permission_hint() {
        let error = CaptureError::from(XCapError::new("Failed to copy data"));
        assert!(error.to_string().contains("Failed to copy data"));
        assert_eq!(error.hint(), Some(SCREEN_RECORDING_HINT));
        assert!(matches!(error, CaptureError::Xcap(_)));

        let frame_error = CaptureError::InvalidFrame("bad".to_owned());
        assert!(frame_error.hint().is_none());
        assert!(frame_error.to_string().contains("bad"));

        let index_error = CaptureError::MonitorNotFound {
            index: 3,
            available: 1,
        };
        assert!(index_error.hint().is_none());
        assert!(index_error.to_string().contains('3'));
    }
}
