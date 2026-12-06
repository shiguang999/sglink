# bindings/ — 移动端与鸿蒙绑定（M1 骨架）

Rust 核心通过 `crates/sglink-ffi` 的 **C ABI**（[sglink.h](../crates/sglink-ffi/include/sglink.h)）暴露能力。
本目录存放各端绑定骨架；目标工具链未安装时不会参与构建。

| 端 | 方案 | 目录 | 状态 |
|---|---|---|---|
| Android | JNI（Kotlin → C ABI） | `android/` | **已实编验证**（NDK r26d，aarch64 `libsglink_jni.so`） |
| 鸿蒙 | NAPI（ArkTS → C ABI） | `harmony/` | 骨架（需 DevEco/OH SDK：host clang 不支持 `aarch64-unknown-linux-ohos`） |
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


## 实测记录（2026-12-06）

Android（NDK r26d + rustup `aarch64-linux-android`）：

```bash
ANDROID_NDK_HOME=/path/to/android-ndk-r26d ./bindings/android/build.sh
```

产物：

```
bindings/android/libs/arm64-v8a/libsglink_jni.so
ELF 64-bit LSB shared object, ARM aarch64
导出符号: Java_com_sglink_ffi_SgLinkFfi_{version,createDevice,deviceFromSeed,deviceSeed,sign}
```

鸿蒙：`rustup target add aarch64-unknown-linux-ohos` 可用，但本机缺 OHOS SDK sysroot，
`blake3` 的 C 编译步骤因 `cc` 不识别 ohos target 失败；安装 DevEco Studio / OHOS SDK 后
用 `CC=<ohos clang> cargo build --target aarch64-unknown-linux-ohos` 即可。
