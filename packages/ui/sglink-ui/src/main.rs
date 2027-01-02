// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面入口：只做 Slint 模块生成与 `main` 转发，界面装配见 [`app`]。

// Slint 生成代码不实现 Debug；workspace 的 missing_debug_implementations 会让 -D warnings 失败
#![allow(missing_debug_implementations)]
// Windows release 构建隐藏控制台窗口（否则启动会多弹一个黑色终端窗口；debug 构建保留控制台方便看日志）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod app;

fn main() -> Result<(), slint::PlatformError> {
    app::run()
}
