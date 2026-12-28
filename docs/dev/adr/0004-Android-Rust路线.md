# 0004 Android Rust 路线（替代 D08=B Kotlin + Compose）

## 状态

已接受 ｜ 日期：2026-12-25 ｜ 决策人：SgLink 团队（android-rust 起草）

## 背景

- 用户明确要求：**Android 用 Rust 开发**。`docs/ai/技术框架选型-v5` 中 D08=B「Android 控制端 = Kotlin + Jetpack Compose，Rust core 走 JNI」作废；`apps/android-shell`（Java 壳 + `sglink-ffi` JNI）只保留为 legacy。
- 桌面 `sglink-ui` 已是 **Rust + Slint**（`slint = "1.17"`，Cargo.lock 解析到 1.19.1），团队有 Slint 经验与 UI 源码积累。
- 约束：AGPL-3.0-or-later；只用最新稳定版；同一能力只保留一套主实现；应用层放 `apps/`、可复用 `packages/` 的 Rust 库；本轮要拿到可构建、可安装启动的骨架。
- 本机可用：Android SDK（platforms 34/36、build-tools 34/36、NDK 26.1/28.2）、Gradle 缓存（8.7 / 9.9.0）、rustup 已装 `x86_64-linux-android` 与 `aarch64-linux-android`、Android Studio JBR 25、Pixel_3a_API_34 x86_64 AVD（已在线 `emulator-5554`）。

## 候选方案

| 方案 | 优点 | 缺点 | 许可/成本 |
|---|---|---|---|
| **A. Slint + `android-activity`（NativeActivity）** | 官方 Android 后端 `backend-android-activity-06`；与桌面同一 `.slint` DSL 和 Rust API；Rust 负责全部 UI 与逻辑；只需 `slint::android::init(app)`，无需自写 EGL/winit 胶水；本机验证 x86_64 构建成功 | 渲染器绑定 Skia（`i-slint-renderer-skia`，预编译 `libskia.a` 约 24 MB）；Slint 官方提示预编译 Skia 需 NDK r30+（本机 28.2 实测见下文）；许可为 GPL-3.0-only / 商业三选一（与桌面同一条线） | GPL-3.0-only OR 商业；无新增货币成本 |
| B. egui / eframe + `android-activity` | 纯 Rust 即时模式 UI；egui 官方已有 `hello_android` 示例（`eframe` + `glow` + `android-native-activity`）；MIT/Apache-2.0；生态大 | Android 路径更偏「示例 + 外部打包」：官方 README 要求安装打过补丁的 `cargo-apk` fork，或自建 Gradle/生命周期胶水；样式/组件与桌面 Slint 不统一；即时模式不适合复杂移动端列表/无障碍 | MIT/Apache-2.0 |
| C. Dioxus mobile | Rust 逻辑 + 热重载；`dx` 可生成 Gradle 工程 | **移动端用系统 WebView 渲染 HTML/CSS**（native WGPU 渲染器仍实验性）；`dx build --platform android` 会生成 Kotlin `MainActivity` + Gradle 模板，Rust 并不接管全部 UI；引入 WebView/JS 解释层，与「Rust 开发 Android」不一致 | MIT/Apache-2.0 |
| D. winit + `android-activity` 自绘 | 完全可控、无 UI 框架 | 需要自己处理 EGL/GLES/wgpu surface、resume/pause 生命周期、输入法与触摸；成本最高；无现成控件 | MIT/Apache-2.0，成本高 |
| E. Kotlin + Compose（D08=B） | 原生 Android 控件生态 | **用户明确要求作废**；UI 不是 Rust，且需维护 JNI/UniFFI 桥 | 不再评估 |

调研与实测细节见 [`docs/ai/调研-Android-Rust方案.md`](../../ai/调研-Android-Rust方案.md)。

## 决策

**Android 客户端的 UI 与逻辑全部用 Rust + Slint 1.19.1（`backend-android-activity-06` + `android-activity` NativeActivity + Skia 渲染器）开发；Gradle（AGP 9.1.0 / Gradle 9.9.0）只负责把 Rust cdylib 打进 APK。** 新工程在 `apps/android/`，旧 `apps/android-shell/` 冻结为 legacy。

## 理由

1. **与桌面同栈**：桌面 `sglink-ui` 已用 Slint，Android 复用同一套 `.slint` 语法、Rust API 与设计语言；后续接 `sglink-flow`、`sglink-stream` 可直接依赖 workspace 内的 Rust crate，不需要再维护 JNI/UniFFI 桥（旧 shell 的 JNI 层不再演进）。
2. **官方且完整的 Android 路径**：Slint 官方文档给出 `cdylib` + `android_main(app)` + `slint::android::init(app)` 的 NativeActivity 方案；Slint 的 Java 文本输入辅助类由构建脚本编译成 DEX 并内嵌到 `.so`，运行时用 `InMemoryDexClassLoader` 加载，因此 APK 可以 `hasCode="false"`、没有 Java/Kotlin 源码。
3. **对比淘汰**：egui 官方 Android 示例仍要求 patched `cargo-apk` fork 或自建生命周期胶水，且与桌面 Slint 不统一；Dioxus mobile 依赖 WebView + Kotlin Activity，不是纯 Rust UI；winit 自绘成本过高；Compose 被用户否决。
4. **本机验证**：`cargo build -p sglink-android --target x86_64-linux-android --release` 通过；`./gradlew assembleDebug` 产出 APK；模拟器安装启动并截图（证据见调研文档「验证证据」）。

## 后果

- 正面：
  - Android UI/逻辑一套 Rust 代码；应用层可复用 `packages/`。
  - 无 Java/Kotlin 源文件；Gradle 配置极小（单模块 AGP 9.1.0，无 Kotlin 插件）。
  - 桌面与 Android 可共享 Slint 组件/主题与 Rust 会话逻辑。
- 负面/代价：
  - **Skia 体积与构建**：预编译 `libskia.a`（本机 x86_64 下载 24 MB，依赖 rust-skia/skia-binaries 的预编译产物）；APK/`.so` 体积明显大于纯逻辑库。Slint 1.19 文档提示预编译 Skia 需 NDK r30+，本机 NDK 28.2 的构建/启动实测结论见调研文档，若在其它机器上运行期崩溃需升级 NDK 或 `FORCE_SKIA_BUILD=1`（源码编译 Skia，耗时很长）。
  - **版本绑定**：`i-slint-backend-android-activity` 只能与 `slint` 完全同版本（`=1.19.1`）；升级 Android 后端需与桌面 `sglink-ui` 同步升级。crate 名 `sglink-android`（`apps/android/rust`）已加入根 workspace。
  - **许可**：Slint 是 `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`（并非 LGPL/MIT）。SgLink 是 AGPL-3.0-or-later，桌面 `sglink-ui` 已在同一条依赖线上；本 ADR 沿用现状，不新增许可风险，但发行前需按法务意见确认 GPLv3/AGPLv3 兼容与源码义务。
  - **原生控件少**：所有界面由 Slint 自绘；文本输入依赖 Slint 的 Android Java helper（IME/选择手柄/剪贴板）；未做安全区、软键盘、系统返回键的完整适配。
  - **当前只验证 x86_64 模拟器**；arm64-v8a 只有交叉编译（未真机实测）。
- 需要同步修改的文档/代码：
  - `docs/ai/技术框架选型-v5-全平台与音视频.md`：D08=B 标记作废，Android 行改为 Rust + Slint（待 lead 同步，本文不改他处）。
  - `docs/ai/计划-v8-实施计划.md`：WP10 的「Compose」描述改为 Rust + Slint；旧 `apps/android-shell` 标注 legacy。
  - `apps/android/README.md`、`scripts/build-android-rust.sh`、根 `Cargo.toml`/`Cargo.lock`（新增 member `apps/android/rust`）。
- 何时重新评估（触发条件）：
  - Slint Android 后端在目标 NDK/CI 上无法构建或启动崩溃（NDK r30 预编译 Skia 要求成为硬阻塞）；
  - 需要系统级原生控件/MediaCodec/MediaProjection 深度集成，Slint 平台层无法支撑；
  - APK 体积或启动性能不达标；
  - 许可合规结论不接受 GPL-3.0-only 选项；
  - Slint Android 后端停止维护或与桌面 Slint 版本无法对齐。

## 修订（2026-12-26，WP10d：被控端可行性）

- 评估结论：被控端（手机当被控设备）与 ADR 原选型存在**硬边界**——`android-activity 0.6.1` 没有 `onActivityResult` 桥，MediaProjection 授权结果无法交回 Rust，VirtualDisplay/ImageReader/MediaCodec 采集无法从当前 NativeActivity 架构直接启动；AccessibilityService 注入还需要 Java 服务类 + Manifest 声明（`hasCode=false` 架构不含）。
- 已落地可复核的最小探针（不改 Gradle/Manifest）：`apps/android/host`（`HostProbe.java` → DEX，`InMemoryDexClassLoader` 加载）+ `apps/android/rust/src/android_host.rs`（JNI 调 `createScreenCaptureIntent` → `startActivityForResult`）+ 连接页「被控端探针」卡；系统授权对话框在模拟器上可真实弹出，但无结果回调。
- 尚未改变本 ADR 的决策：**控制端仍走 Rust + Slint NativeActivity**。若要把 Android 被控端产品化，需要重新评估并另立 ADR：优先 vendor/补丁 `android-activity` 增 `onActivityResult` 回调（保持 Rust 主逻辑），否则考虑 Gradle 编 Java 的自定义 Activity/Service 壳（接近 legacy `android-shell`）。
- 详见 `docs/ai/调研-Android被控端.md`。
