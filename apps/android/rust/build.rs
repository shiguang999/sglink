// SPDX-License-Identifier: AGPL-3.0-or-later
//! 编译 `ui/main.slint` 生成 Rust 界面代码。

fn main() {
    println!("cargo:rerun-if-changed=ui/main.slint");
    slint_build::compile("ui/main.slint").expect("编译 Slint 界面失败");
}
