// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-input
//!
//! SgLink 桌面输入（WP7k）：**桌面输入模型** + **真实注入（enigo 0.6）** +
//! **手机 `InputEvent` 映射**。
//!
//! 数据流：
//!
//! ```text
//! 手机 InputEvent (Tap/Swipe/Key/Text，Tap/Swipe 为归一化 0–1 坐标)
//!   ──map_interconnect_event(event, screen_w, screen_h)──▶ Vec<DesktopInput>
//!   ──InputInjector::inject / inject_all──▶ EnigoInjector（真实事件）
//!                                        └─▶ MockInjector（测试记录）
//! ```
//!
//! 对应 [实施计划 v8 · §15 S5 WP7k](../../../docs/计划-v8-实施计划.md) 与
//! [技术框架选型 v5 · 输入注入](../../../docs/技术框架选型-v5-全平台与音视频.md)。
//! 许可：AGPL-3.0-or-later。
//!
//! ## 快速开始
//!
//! ```
//! use sglink_input::{map_interconnect_event, InputInjector, MockInjector};
//! use sglink_interconnect::channel::InputEvent;
//!
//! // Tap 归一化 (0.5, 0.5) → 1920×1080 屏幕像素 → 移动 + 左键按下 + 左键抬起。
//! let events = map_interconnect_event(&InputEvent::Tap { x: 0.5, y: 0.5 }, 1920, 1080);
//! assert_eq!(events.len(), 3);
//!
//! let mut mock = MockInjector::new();
//! mock.inject_all(&events).unwrap();
//! assert_eq!(mock.events(), events.as_slice());
//! ```
//!
//! 真实注入（会移动鼠标/按键，调用方需确保用户已授权；macOS 需要辅助功能权限）：
//!
//! ```no_run
//! use sglink_input::{DesktopInput, EnigoInjector, InputInjector, MouseButton};
//!
//! # fn main() -> Result<(), sglink_input::InputError> {
//! // macOS 下 new() 可能在缺权限时弹系统授权提示；无提示可用 without_prompt()。
//! let mut injector = EnigoInjector::without_prompt()?;
//! let (width, height) = injector.screen_size()?;
//! assert!(width > 0 && height > 0);
//! injector.inject(&DesktopInput::MouseButton {
//!     button: MouseButton::Left,
//!     down: true,
//! })?;
//! injector.inject(&DesktopInput::MouseButton {
//!     button: MouseButton::Left,
//!     down: false,
//! })?;
//! # Ok(())
//! # }
//! ```
//!
//! ## 组成
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`model`] | [`DesktopInput`] / [`MouseButton`] / [`NamedKey`]（serde 可序列化） |
//! | [`injector`] | [`InputInjector`] trait、[`EnigoInjector`]、[`MockInjector`] |
//! | [`mapping`] | [`map_interconnect_event`]、[`android_keycode_to_named_key`]、[`mapping::android`] keycode 常量 |
//! | [`InputError`] | 注入/权限/参数错误（[`EnigoInjector::new`] 缺权限 → [`InputError::PermissionDenied`]） |
//!
//! 语义与平台权限说明见 `crates/core/sglink-input/README.md`。

pub mod error;
pub mod injector;
pub mod mapping;
pub mod model;

/// enigo 的 [`Settings`](enigo::Settings)，便于调用方在不懂 enigo 类型路径的情况下
/// 自定义 [`EnigoInjector::with_settings`]（例如关闭 macOS 授权提示）。
pub use enigo::Settings as EnigoSettings;
pub use error::InputError;
pub use injector::{EnigoInjector, InputInjector, MockInjector};
pub use mapping::{SWIPE_STEPS, android_keycode_to_named_key, map_interconnect_event};
pub use model::{DesktopInput, MouseButton, NamedKey};
