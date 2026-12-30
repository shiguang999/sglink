// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 新界面入口：只做 Slint 模块生成与 `main` 转发，界面装配见 [`app`]。

// Slint 生成代码不实现 Debug；workspace 的 missing_debug_implementations 会让 -D warnings 失败
#![allow(missing_debug_implementations)]

slint::include_modules!();

mod app;

fn main() -> Result<(), slint::PlatformError> {
    app::run()
}
