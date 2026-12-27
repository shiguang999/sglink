# 调研：Android Rust 化方案（WP10 / task-34）

> 日期：2026-12-25 ｜ 决策记录：[ADR-0004 Android Rust 路线](adr/0004-Android-Rust路线.md)
> 相关：[技术框架选型 v5 §Android](技术框架选型-v5-全平台与音视频.md)（D08=B「Kotlin + Compose」已由 ADR-0004 取代）、
> [`apps/android/README.md`](../apps/android/README.md)、[计划 v8](计划-v8-实施计划.md)

## 0. 先回答问题

**之前不是 Rust。** 旧 `apps/android-shell/` 是 **Java**（`MainActivity` 等 13 个 `.java`）＋
`bindings/android/jni/sglink_jni.cpp` → Rust `sglink-ffi`（旧 JNI 核心），UI 由 Java 写；
v5 的 D08=B 计划（Kotlin + Compose）也一直没开工。
**现在按你的要求改成 Rust 开发**：新 `apps/android/` 的 **UI 与逻辑全部是 Rust（Slint 1.19.1）**，
Gradle 只负责把 Rust cdylib 打成 APK（不写 Java/Kotlin 业务代码）。
旧 `apps/android-shell/` 已于 2026-12-27（WP19h）删除（见 [目录清理清单](调研-目录清理清单.md) §0.2）。

## 1. 候选对比

| 方案 | 优点 | 缺点 | 结论 |
|---|---|---|---|
| **A. Slint + `android-activity`（NativeActivity）** | 官方 Android 后端 `backend-android-activity-06`；与桌面 `sglink-ui` 同一套 Slint DSL / Rust API；官方模板 `cdylib` + `android_main(app)` + `slint::android::init(app)`；Skia 渲染 | 需 Gradle 工程 + NDK；Slint 三选一许可（见 §5）；minSdk 26 | ✅ **选 A** |
| B. egui / eframe + `android-activity` | 纯 Rust 即时模式 UI；MIT/Apache-2.0 | 官方 Android 示例仍要 patched `cargo-apk` fork 或自建生命周期；与桌面 Slint 不统一 | 不选 |
| C. Dioxus mobile | Rust 逻辑、`dx` 生成工程 | 移动端用系统 **WebView** 渲染 HTML/CSS（不是纯 Rust UI）；生成 Kotlin `MainActivity` | 不选 |
| D. winit + `android-activity` 自绘 | 完全可控 | 自建 EGL/GLES/wgpu surface、生命周期、输入法、控件 | 不选（成本最高） |
| E. Kotlin + Compose（原 D08=B） | 原生控件生态 | **用户要求作废**；UI 非 Rust；需维护 JNI 桥 | ❌ 作废 |

## 2. 本机工具链（实测）

- Android SDK：`~/Library/Android/sdk`，platforms **34/36**、build-tools 34/36、NDK **26.1 / 28.2**
- Gradle：缓存 8.7 / 9.9.0（本项目用 **Gradle 9.9.0 wrapper + AGP 9.1.0**，compileSdk 36、minSdk 26、targetSdk 36）
- Rust：stable 1.100.1，已装 `x86_64-linux-android` 与 `aarch64-linux-android`
- JDK：Android Studio 自带 JBR 25（`JAVA_HOME` 可覆盖）
- 模拟器：`Pixel_3a_API_34_extension_level_7_x86_64`（`emulator-5554`，1080×2220）
- `cargo-ndk` 未用（脚本直接设 `CC_*` / `CARGO_TARGET_*_LINKER` 指向 NDK clang）

## 3. 落地结构（`apps/android/`）

```
apps/android/
├── rust/                      # crate `sglink-android`（workspace member，cdylib）
│   ├── Cargo.toml             # slint 1.19.1 + backend-android-activity-06；slint-build
│   ├── build.rs               # slint-build 编译 ui/main.slint
│   ├── ui/main.slint          # 首页：品牌 +「远程连接」主视觉 + 能力卡 + 状态
│   └── src/lib.rs             # android_main(app)（NativeActivity）+ Slint 交互占位
├── gradle/                    # 只做打包：AGP 9.1.0、Manifest（android:hasCode="false"）、
│                              # res/、jniLibs/<abi>/（构建生成，不入库）、gradlew
├── screenshots/               # 模拟器运行截图（01-home、02-connect-placeholder）
├── README.md                  # 构建/架构/限制
└── .gitignore                 # rust/target、gradle/build、jniLibs *.so 等
```

- Manifest 用 `android.app.NativeActivity` + `android.app.lib_name=sglink_android`；
  Slint 的 Java 文本输入辅助类由 `i-slint-backend-android-activity` 的 build.rs 编译成 DEX 并内嵌 `.so`，
  运行时 `InMemoryDexClassLoader` 加载，所以 `hasCode="false"`，Gradle 不编译任何 Java/Kotlin。
- 交叉编译的 `CARGO_TARGET_DIR` 默认 `apps/android/rust/target`（隔离桌面 `target/` 锁）。
- 规范：`docs/adr/0005` 将其登记为 L4 应用层；因 `#[unsafe(no_mangle)]` 入口需要，
  crate 不继承 workspace lints，改 crate 级 `#![deny(unsafe_code)]` + 入口定点 allow。

## 4. 验证证据（2026-12-25 本机）

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
# 一键：Rust cdylib → jniLibs → Gradle → APK（可选 INSTALL=1 adb 安装启动）
./scripts/build-android-rust.sh
# 输出：apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk
```

- `cargo build -p sglink-android --target x86_64-linux-android --release --lib` → **成功**
  （`libsglink_android.so`；aarch64 未在本机实测）
- `./gradlew assembleDebug` → **APK 17,100,992 字节**，路径
  `apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk`（构建产物不入库）
- `adb install` + `am start` → Pixel_3a_API_34 模拟器启动成功：
  - `apps/android/screenshots/01-home.png`（1080×2220）：SgLink 品牌 +「远程连接」首页 + 状态「未连接」+ 4 能力卡
  - `apps/android/screenshots/02-connect-placeholder.png`：「开始连接」点击后 → Rust 侧更新 `connected`/状态文案
    （证明 Slint callback ↔ Rust 双向接线可用；**并未发起真实网络连接**）
- 首页底部「本机 ID 待接入 sglink-flow」「Android 骨架已可启动；远程连接流程将在下一阶段接入 sglink-flow」。

### 目前做到 / 未做

- ✅ Rust UI（Slint）在 Android 上启动、绘制、回调；APK 构建；模拟器截图
- ⬜ 接 `sglink-flow`（WS 信令 / L2/L3/L4）、连接码握手、设备 ID / 连接页
- ⬜ 接 `sglink-stream`（H.264 解码 → Slint 画面）+ 镜像触摸/按键 → `InputEvent` 发送
- ⬜ 音频（`sglink-audio` / cpal on Android 未验证）
- ⬜ Android 被控端（MediaProjection / MediaCodec / Accessibility）— 与旧 shell 的能力不通用，后续
- ⬜ arm64-v8a 真机实测；刘海/状态栏安全区（edge-to-edge）；release 签名

## 5. 风险 / 许可

- **Slint 许可**：`GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`。
  本项目整体 **AGPL-3.0-or-later**，选 **GPL-3.0-only** 分支与 AGPL 兼容（与桌面 `sglink-ui` 同一条依赖线）；
  商业授权不是必须。需在 `third_party/ATTRIBUTION.md` 登记（由维护者补，本轮未改该文件）。
- **AGP 9.1.0 / Gradle 9.9.0**：较新，首次构建依赖下载耗时；本机缓存可用。
- **只验证了 x86_64 模拟器**；arm64 真机、不同厂商 ROM、Android 15 edge-to-edge 未验证。
- 构建产物（APK、`.so`、target）均未入库；`scripts/build-android-rust.sh` 可重建。
- 骨架未接网络/媒体，不能当作「Android 控制端已完成」。

---

## 6. S10 进展（2026-12-25 晚）与 NDK r30 修订

### 6.1 NDK r30 是硬要求（2026-12-25 实测修订）

- 接入 `sglink-flow`/`stream` 后，重编 APK 在模拟器启动时 `dlopen` 失败：
  `cannot locate symbol "_ZNSt6__ndk113__hash_memoryEPKvm" referenced by libsglink_android.so`。
- 原因：**Skia 预编译库（skia-bindings 0.157.0）按 NDK r30 的 libc++ 构建**；
  NDK r28 的 `libc++_static.a`/`libc++_shared.so` 没有 `std::__ndk1::__hash_memory`。
  （上游：[rust-skia#1375](https://github.com/rust-skia/rust-skia/issues/1375)、[slint#14824](https://github.com/slint-ui/slint/issues/14824)；
  Slint 文档：预编译 Skia 需要 NDK r30+，老 NDK 可用 `FORCE_SKIA_BUILD=1` 从源码编 Skia。）
- 解决：`sdkmanager "ndk;30.0.16248370"` 安装 NDK r30；`scripts/build-android-rust.sh` 取 SDK 最新 NDK（r30）；
  重编后 APK 启动正常。**`apps/android/gradle/build.gradle.kts` 的 `ndkVersion` 也已改 30.0.16248370**。
- 之前「骨架阶段」（只 Slint 首页）用 r28 可运行，是因为当时没有代码路径拉起引用该符号的 Skia 对象；
  接上媒体/图像解码后才会暴露 → 不要再用 r28 构建。
- 另一个坑：`openh264`（C++）→ 需要把 NDK 的 `libc++_shared.so` 打进 APK（脚本已自动复制）；
  `cc-rs`（ring）只认小写 `CC_x86_64_linux_android`（脚本已同时导出大小写）。

### 6.2 S10 Android 控制端（WP10b）

- 连接页：服务器地址 / 本机设备 ID / 对方设备 ID / 连接·取消 / 状态（未连接、连接中、已连接、输入有误、对端已断开）；
- Rust：`Endpoint::connect()` → `connect_peer_as_offerer()` → `ControllerSession` → 收 H.264 → `sglink-media` 解码 →
  YUV420→RGBA → `slint::Image::from_rgba8`；触摸 → `InputEvent::Tap/Swipe` → `send_input`；返回/主页键 → `Key`。
- 验证：`./scripts/build-android-rust.sh` → APK；模拟器安装启动；
  **L3 端到端**：宿主 `sglink-server` + `web_host_stream --l3-only`（640×360@10fps, 1000 帧）↔ Android `10.0.2.2:9585`：
  - host：`ACCEPTED peer_id=ANDROID01 level=TcpRelay transport=TCP 中继`、`frames_sent=1000`；
  - App：`已连接：TCP 中继`、`8.6 fps · 640×360`、远程画面可见；
  - 点画面中心：`input_events=1 desktop_events=3`（`mouse_move 320,170` + left down/up）。
- 截图：`apps/android/screenshots/03-connect-page.png`（连接页）、`04-remote-video.png`（远程画面）、
  `05-remote-input.png`；`docs/design/live/64–66`。
- 未做：Android 被控端、L2 真 STUN / L4 TURN、音频、arm64 真机、公网。
- 已知小问题：远程画面到达后底部占位文案「正在等待远程画面…」仍未隐藏；IME 编辑后字段校验偶发读到空值。
