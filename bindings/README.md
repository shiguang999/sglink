# bindings/ — 移动端与鸿蒙绑定（M1 骨架）

Rust 核心通过 `crates/sglink-ffi` 的 **C ABI**（[sglink.h](../crates/sglink-ffi/include/sglink.h)）暴露能力。
本目录存放各端绑定骨架；目标工具链未安装时不会参与构建。

| 端 | 方案 | 目录 | 状态 |
|---|---|---|---|
| Android | JNI（Kotlin → C ABI） | `android/` | 骨架（需 NDK 构建） |
| 鸿蒙 | NAPI（ArkTS → C ABI） | `harmony/` | 骨架（需 DevEco/OH SDK 构建） |
| Flutter | 后续统一走 `sglink-ffi` 的 C ABI（FFI 插件） | — | 规划 |

## 构建顺序（通用）

1. 先构建 Rust 静态库/动态库：
   ```bash
   cargo build --release -p sglink-ffi --target aarch64-linux-android   # Android
   cargo build --release -p sglink-ffi --target aarch64-unknown-linux-ohos  # 鸿蒙（需 ohos target）
   ```
2. 用各端工具链编译本目录下的桥接源码，链接 `libsglink_ffi.a`（或加载 `libsglink_ffi.so`）。
3. 运行 `crates/sglink-cli`/`sglink-control` 或桌面端验证同一套 ABI 行为一致。

## 许可

绑定代码与 Rust 核心一致：AGPL-3.0-or-later。
