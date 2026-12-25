// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink Android 客户端（Rust + Slint）。
//!
//! 入口是 [`android_main`]：由 `android-activity`（`android.app.NativeActivity`）启动，
//! 经 Slint 的 `backend-android-activity-06` 后端渲染界面。当前是骨架：
//! 展示品牌与「远程连接」占位状态，尚未接入 `sglink-flow` / 连接码握手。

#![deny(unsafe_code)]

slint::include_modules!();

/// 连接按钮的占位逻辑：切换状态文案，验证 Rust 事件 ↔ Slint 属性已打通。
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn on_connect_clicked(ui: &AppWindow) {
    if ui.get_connected() {
        ui.set_connected(false);
        ui.set_state_text("未连接".into());
        ui.set_status_text("已断开 · 等待重新连接".into());
        ui.set_status_detail(
            "远程连接尚未接入 sglink-flow；本按钮仅演示 Rust 侧事件与 Slint 属性联动。".into(),
        );
    } else {
        ui.set_connected(true);
        ui.set_state_text("占位连接".into());
        ui.set_status_text("占位连接中…".into());
        ui.set_status_detail(
            "下一阶段：接入 sglink-flow 四级回落（L1 局域网 → L4 TURN）与连接码握手。".into(),
        );
    }
}

/// Android 入口，由 NativeActivity 调用（`android.app.lib_name = sglink_android`）。
///
/// 注意：`android_main` 是 `cdylib` 的导出符号，必须 `#[unsafe(no_mangle)]`。
#[cfg(target_os = "android")]
#[allow(unsafe_code)] // 仅此处的 `#[unsafe(no_mangle)]` 导出 NativeActivity 入口所需
#[allow(improper_ctypes_definitions)] // Slint 官方约定：android_main(AndroidApp)，类型来自 android-activity
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: slint::android::AndroidApp) {
    slint::android::init(app).expect("Slint Android 后端初始化失败");

    let ui = AppWindow::new().expect("创建主窗口失败");
    let weak = ui.as_weak();
    ui.on_connect_clicked(move || {
        if let Some(ui) = weak.upgrade() {
            on_connect_clicked(&ui);
        }
    });
    ui.run().expect("Slint 事件循环异常退出");
}

/// 应用版本（宿主测试可见，不依赖 Android 后端）。
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    #[test]
    fn version_is_set() {
        assert_eq!(super::version(), "0.1.0");
    }
}
