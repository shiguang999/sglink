// SPDX-License-Identifier: AGPL-3.0-or-later
//! 输入注入错误。

use thiserror::Error;

/// 输入注入/映射相关错误。
///
/// 后端错误保留 enigo 的原始描述；`PermissionDenied` 单独成类，便于 UI 提示用户
/// 去系统设置里授权（macOS：隐私与安全性 → 辅助功能）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputError {
    /// 没有模拟输入的权限（macOS 缺少辅助功能权限时 enigo 返回 `NoPermission`）。
    #[error("input injection permission denied: {0}")]
    PermissionDenied(String),
    /// 无法创建注入后端（无显示服务器、X11 连接失败、Wayland 未启用等）。
    #[error("input injector unavailable: {0}")]
    Unavailable(String),
    /// 事件已交给后端，但后端报告注入失败。
    #[error("input injection failed: {0}")]
    Backend(String),
    /// 模型参数非法（例如 `MouseMove` 的坐标是 NaN/无穷）。
    #[error("invalid desktop input: {0}")]
    Invalid(String),
}
