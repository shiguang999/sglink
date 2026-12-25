# SgLink Android（Rust + Slint）

Android 客户端的新实现：**界面与逻辑全部用 Rust**（Slint 1.19 + `backend-android-activity-06`），
Android 侧只保留一个 `android.app.NativeActivity` 入口和 Gradle 打包工程。
旧 `apps/android-shell/`（Java 壳 + `sglink-ffi` JNI）冻结为 legacy，不再演进。

> 决策与选型依据见 [ADR 0004](../../docs/adr/0004-Android-Rust路线.md) 与
> [调研-Android-Rust方案](../../docs/调研-Android-Rust方案.md)。

## 目录

```
apps/android/
├── rust/                         # Rust crate `sglink-android`（workspace member）
│   ├── Cargo.toml                # crate-type = ["cdylib"]；slint 1.19.1 + android 后端
│   ├── build.rs                  # slint-build: ui/main.slint → Rust
│   ├── ui/main.slint             # 首页：SgLink 品牌 +「远程连接」占位 + 能力卡片
│   └── src/lib.rs                # android_main（NativeActivity 入口）+ 占位点击逻辑
├── gradle/                       # 仅负责打包（无 Java/Kotlin 源码）
│   ├── build.gradle.kts          # AGP 9.1.0，compileSdk 36 / minSdk 26
│   ├── settings.gradle.kts
│   ├── gradlew + gradle/wrapper/ # Gradle 9.9.0 wrapper
│   └── src/main/
│       ├── AndroidManifest.xml   # NativeActivity + android.app.lib_name=sglink_android
│       ├── res/                  # 图标（来自 assets/brand）+ 深色启动主题
│       └── jniLibs/<abi>/        # 由构建脚本生成的 libsglink_android.so（不入库）
└── screenshots/                  # 模拟器运行截图（验证证据）
```

## 架构

```
android.app.NativeActivity
  └─ dlopen libsglink_android.so → android_main(app)
        └─ slint::android::init(app)        # i-slint-backend-android-activity 0.6
             ├─ android-activity 0.6        # 生命周期 / 输入 / 窗口
             └─ i-slint-renderer-skia        # Skia 渲染（预编译 libskia.a，AGPL 兼容性同桌面）
  └─ AppWindow（ui/main.slint，slint::include_modules!）
        └─ 回调 → Rust 侧修改 in-out property（connected / state-text / status-text / status-detail）
```

- Gradle **不编译任何 Java/Kotlin**；Slint 的 Java 辅助类由 `i-slint-backend-android-activity`
  的 build.rs 用 `javac` + `d8` 编译成 DEX 并嵌入 `.so`，运行时用 `InMemoryDexClassLoader` 加载，
  所以 Manifest 使用 `android:hasCode="false"`。
- 应用层可复用 `crates/` 的 Rust 库（后续接 `sglink-flow`、`sglink-stream`）；骨架阶段还没有接线。
- 目录与根 workspace 的关系：`apps/android/rust` 是根 workspace 的 member（crate 名 `sglink-android`）。
  本 crate 的交叉编译 `CARGO_TARGET_DIR` 默认放在 `apps/android/rust/target`（已在 `.gitignore`），
  与根 workspace 的 `target/` 隔离，避免和桌面构建争抢锁。

## 环境

- Android SDK：platform `android-36`、build-tools（本机 36.0.0）、NDK（本机验证 `28.2.13676358`）
- JDK：Android Studio 自带 JBR（本机 25.0.4.1）；`JAVA_HOME` 可覆盖
- Rust：stable 1.100.1 + `rustup target add x86_64-linux-android aarch64-linux-android`
- Gradle 9.9.0（wrapper 已带；本机在 `~/.gradle/wrapper/dists` 已有缓存）

## 构建

```bash
# 模拟器（x86_64）：Rust cdylib → jniLibs → APK
./scripts/build-android-rust.sh

# 真机（arm64-v8a）
./scripts/build-android-rust.sh arm64-v8a

# 两个 ABI
./scripts/build-android-rust.sh all

# 构建 + adb 安装 + 启动（确保 emulator-5554 在线）
INSTALL=1 ./scripts/build-android-rust.sh
```

APK 输出：`apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk`。

脚本内部就是三步（可单独执行）：

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME="$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home"
export CARGO_HOME=/tmp/cargo-home
export CARGO_TARGET_DIR="$PWD/apps/android/rust/target"

# 1) NDK 交叉编译（x86_64 示例；aarch64 同理，clang 用 aarch64-linux-android26-clang）
export CC_x86_64_linux_android="$ANDROID_HOME/ndk/28.2.13676358/toolchains/llvm/prebuilt/darwin-x86_64/bin/x86_64-linux-android26-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$CC_x86_64_linux_android"
cargo build -p sglink-android --target x86_64-linux-android --release --lib

# 2) 拷贝 .so 到 Gradle 的 jniLibs
cp "$CARGO_TARGET_DIR/x86_64-linux-android/release/libsglink_android.so" \
   apps/android/gradle/src/main/jniLibs/x86_64/libsglink_android.so

# 3) 打包
(cd apps/android/gradle && ./gradlew assembleDebug)
```

## 当前功能（骨架）

- 首页：SgLink 品牌图标（`assets/brand/png/sg-120.png`）、「远程连接」主视觉卡、状态胶囊、
  「开始连接」占位按钮、4 张能力卡（设备 ID / 四级回落 / 端到端 / 跨平台）、状态与版本信息。
- 「开始连接 / 断开占位连接」按钮会通过 Slint callback 调 Rust，切换 `connected` 与状态文案，
  证明 Rust ↔ UI 双向接线可用；**并未发起真实网络连接**。

## 未做

- 未接 `sglink-flow` / 连接码握手 / 四级回落；未接 `sglink-stream` 视频解码与输入；
- 未做 Android 被控端（MediaProjection / MediaCodec / Accessibility）；
- 仅验证 x86_64 模拟器；arm64-v8a 真机未在本机实测；
- 未处理刘海/状态栏安全区（Android 15 强制 edge-to-edge 时需再调）。

## 许可

AGPL-3.0-or-later。Slint 采用 `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR
LicenseRef-Slint-Software-3.0` 三选一许可，与桌面 `sglink-ui` 同一条依赖线（见 ADR 0004 的风险说明）。
