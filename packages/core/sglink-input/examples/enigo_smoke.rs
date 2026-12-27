// SPDX-License-Identifier: AGPL-3.0-or-later
//! 真实 enigo 后端的**只读** smoke：创建注入器、查询主显示器尺寸与鼠标位置。
//!
//! 本示例**不会注入任何事件** —— 不移动鼠标、不按键、不滚动，可安全运行：
//!
//! ```sh
//! cargo run -p sglink-input --example enigo_smoke
//! ```
//!
//! macOS 上若缺少「辅助功能」权限，`without_prompt()` 直接返回 `PermissionDenied`
//! （不弹系统授权提示）；需要授权提示时把 `without_prompt()` 换成 `new()`。
//! 退出码：0 = 可用 / 无权限（预期可降级）；1 = 其他意外错误。

use sglink_input::{EnigoInjector, InputError};

fn main() {
    match EnigoInjector::without_prompt() {
        Ok(injector) => {
            println!("EnigoInjector: created (permission OK)");
            match injector.screen_size() {
                Ok((width, height)) => println!("main display: {width}x{height}"),
                Err(error) => {
                    eprintln!("main display query failed: {error}");
                    std::process::exit(1);
                }
            }
            match injector.cursor_position() {
                Ok((x, y)) => println!("cursor position: ({x}, {y})"),
                Err(error) => {
                    eprintln!("cursor query failed: {error}");
                    std::process::exit(1);
                }
            }
            println!("no input was injected (read-only smoke)");
        }
        Err(InputError::PermissionDenied(reason)) => {
            println!("SKIP: no input permission (grant Accessibility on macOS): {reason}");
        }
        Err(error) => {
            eprintln!("EnigoInjector unavailable: {error}");
            std::process::exit(1);
        }
    }
}
