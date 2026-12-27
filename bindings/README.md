# bindings/ — 移动端与鸿蒙绑定（M1 骨架）

Rust 核心通过 `crates/platform/sglink-ffi` 的 **C ABI**（[sglink.h](../crates/platform/sglink-ffi/include/sglink.h)）暴露能力。
本目录存放各端绑定骨架；目标工具链未安装时不会参与构建。

| 端 | 方案 | 目录 | 状态 |
|---|---|---|---|
| Android | JNI（Kotlin → C ABI） | `android/` | **已实编验证**（NDK r26d，aarch64 `libsglink_jni.so`） |
| 鸿蒙 | NAPI（ArkTS → Rust，`crates/platform/sglink-napi`） | `harmony/` | **SDK 7.0 交叉编译 ✅；NAPI 互联 API + ArkTS 示例 + Node E2E ✅；DevEco 工程壳（未构建 HAP）** |
| Flutter | 后续统一走 `sglink-ffi` 的 C ABI（FFI 插件） | — | 规划 |

## 构建顺序（通用）

1. 先构建 Rust 静态库/动态库：
   ```bash
   cargo build --release -p sglink-ffi --target aarch64-linux-android   # Android
   cargo build --release -p sglink-ffi --target aarch64-unknown-linux-ohos  # 鸿蒙（需 ohos target）
   ```
2. 用各端工具链编译本目录下的桥接源码，链接 `libsglink_ffi.a`（或加载 `libsglink_ffi.so`）。
3. 运行 `crates/tools/sglink-cli`/`sglink-control` 或桌面端验证同一套 ABI 行为一致。

## 许可

绑定代码与 Rust 核心一致：AGPL-3.0-or-later。


## 实测记录（2026-12-07：Android 模拟器）

- 本机 SDK `~/Library/Android/sdk`（NDK 26.1.10909125、android-34、AVD `Pixel_3a_API_34_...`）
- `rustup target add x86_64-linux-android` → `libsglink_ffi.so`（x86_64）交叉编译成功
- Rust link 探针交叉编译后在模拟器运行，与 PC 对端完成握手 + 剪贴板/电量/通知事件互通
- JNI 桥 `libsglink_jni.so`（x86_64）也已用 NDK clang++ 链接 Rust 静态库成功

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


## NAPI 模块（`crates/platform/sglink-napi`，2026-12-06）

Rust 直出 NAPI（不经过 C ABI），供 ArkTS 使用；桌面 Node 可先做冒烟验证：

```bash
cargo build -p sglink-napi
cp target/debug/libsglink_napi.dylib /tmp/sglink-napi/sglink_napi.node
node bindings/harmony/test-napi.js /tmp/sglink-napi/sglink_napi.node
```

实测输出（macOS Node 22）：

```
version: 0.1.0
host: 54f8475997bb73d8763d7f2bc9153ba6 seed bytes: 32
ticket: 487e580c1a236af477165bf807a5df14 cbor b64 len: 524
NAPI smoke test: ok
```

导出 API：`getVersion()`、`createDevice()`、`deviceFromSeed(seedHex)`、`sign(seedHex, messageHex)`、
`issueTicket(seedHex, peerIdHex, scopeCsv, ttlSeconds, label)`（返回 ticket id / CBOR base64 / 过期时间）。
鸿蒙编译：安装 DevEco/OHOS SDK 后用 `cargo build -p sglink-napi --target aarch64-unknown-linux-ohos`，
本机缺 SDK sysroot 暂未交叉编译。


## 鸿蒙交叉编译（2026-12-07 验证）

SDK：OpenHarmony **7.0-Release**（`ohos-sdk-mac-public.tar.gz`，sha256 校验通过，native 包 26.0.0.38）

```bash
export OHOS_SDK_NATIVE=/path/to/sdk/packages/ohos-sdk/.../native/native
./bindings/harmony/build.sh
# -> bindings/harmony/libs/arm64-v8a/libsglink_ffi.so    (ELF64 AArch64)
#    bindings/harmony/libs/arm64-v8a/libsglink_napi.so   (ELF64 AArch64, 导出 napi_register_module_v1)
```

说明：`crates/platform/sglink-ffi` 与 `crates/platform/sglink-napi` 均已成功交叉编译；clang 使用 SDK 自带
`aarch64-unknown-linux-ohos-clang`，sysroot 为 SDK 内 OpenHarmony sysroot。
