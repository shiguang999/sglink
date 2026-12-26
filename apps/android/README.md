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

- Android SDK：platform `android-36`、build-tools（本机 36.0.0）
- **NDK：r30（`30.0.16248370`）** ← **必须**：Skia 预编译库（skia-bindings 0.157.0）需要 NDK r30 的 libc++；
  用 NDK r28 构建会**启动崩溃**（`dlopen failed: cannot locate symbol "__hash_memory"`）。
  安装：`sdkmanager "ndk;30.0.16248370"`。`scripts/build-android-rust.sh` 取 `$ANDROID_NDK_HOME` 或 SDK 里最新 NDK。
  详见 [docs/调研-Android-Rust方案.md](../../docs/调研-Android-Rust方案.md) §6（2026-12-25 晚实测修订）。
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

## 当前功能（S10 / WP10b：可用的控制端）

- **连接页**：服务器地址（默认 `10.0.2.2:9585`＝模拟器到宿主）、本机设备 ID（默认 `ANDROID01`，可编辑）、
  对方设备 ID（默认 `RUSTHOST1`）、连接/取消连接按钮、状态胶囊（未连接 / 连接中 / 已连接 / 输入有误 / 对端已断开）、
  四级回落提示（L2 P2P → L3 TCP 中继 → L4 TURN）；设备 ID 校验（9 位 `[A-Z0-9]`）。
- **连接**：Rust 侧 `Endpoint::new(server, local_id).connect()` →
  `connect_peer_as_offerer(remote_id)`（`sglink-flow`：L1→L2→L3→L4 自动回落，L2 约 5s 超时后落 L3）→
  `ControllerSession`（`sglink-stream`）。
- **远程画面**：`ControllerSession::recv_frame_timeout` 收 H.264 → `sglink-media` 解码 → YUV420→RGBA（BT.601）→
  `slint::Image::from_rgba8` → Slint `Image` 显示（等比 contain）；状态条显示 `已连接：<层级>` 与 fps/分辨率。
- **触摸输入**：远程画面 `TouchArea` → 归一化坐标 → `InputEvent::Tap`（点击）/`Swipe`（拖动）→
  `ControllerSession::send_input`；底部「返回键 / 主页键 / 断开连接」（`Key{code,down}` 成对）。
- **断开/取消**：取消连接、对端断开 → 回到连接页并可重新连接；清理会话/输入通道。
- 依赖：`sglink-flow` / `sglink-stream` / `sglink-media` / `sglink-interconnect`（workspace 路径），
  交叉编译 `x86_64-linux-android` 实测通过（含 webrtc-rs / openh264 / opus 等）。
- 截图：`apps/android/screenshots/03-connect-page.png`、`04-remote-video.png`、`05-remote-input.png`
  （另有 `docs/design/live/64–66`；S12 新图 `06-connect-code.png` / `07-remote-video-s12.png` /
  `08-remote-input-s12.png` 与 `docs/design/live/67–69`）。

### S10 验证（2026-12-25 晚，本机）

- `./scripts/build-android-rust.sh`（NDK r30）→ APK 成功（含 `libsglink_android.so` + `libc++_shared.so`）
- 模拟器 Pixel_3a_API_34 安装启动 → 连接页截图
- **L3 端到端**（宿主 `sglink-server` 127.0.0.1:9585 + `cargo run -p sglink-flow --example web_host_stream -- --l3-only --device-id RUSTHOST1 --frames 1000 --width 640 --height 360 --fps 10`，模拟器经 `10.0.2.2:9585`）：
  - host 日志：`ACCEPTED peer_id=ANDROID01 level=TcpRelay transport=TCP 中继` → `frames_sent=1000`；
  - App：`已连接：TCP 中继`、`8.6 fps · 640×360`，远程 test pattern 正常显示；
  - 点画面中心 → host `input_events=1 desktop_events=3`：`mouse_move (320,170)` + left down/up（Tap 0.5,0.472）。
- 未测 L2 真 STUN / L4 TURN / 公网；tap 后 Slint 输入框（IME）删除再填可能出现字段与校验不同步的小问题（见下）。

### S12 修复（2026-12-26）

- **首帧占位文案**：`has-frame` 首次变 true 时把状态详情从「正在等待远程画面…」改成
  `远程画面 · 640×360 · 触摸操作`（`src/lib.rs`）；截图 `07-remote-video-s12.png` 验证。
- **连接码字段**：连接页加「连接码（可选，6 位 [A-Z0-9]）」输入（`code-input` property）；非空 →
  `FlowConfig::with_connection_code(code)`（`sglink-flow` D09=B challenge-response）；格式不对直接提示「连接码格式不对」；
  留空 → 不做连接码认证（兼容旧对端 / demo host）。
- 重编 APK（含 `sglink-identity` 依赖）→ 模拟器安装；**L3 e2e 复跑**：host `ACCEPTED peer_id=ANDROID01 level=TcpRelay`、
  `frames_sent=800`；App `已连接：TCP 中继` `8.7 fps · 640×360`；状态详情 `远程画面 · 640×360 · 触摸操作`（占位已换掉）。
- **未验证**：带连接码的 Android↔host 认证（host example 不配码，未跑）；IME 校验 bug 的修复**未实测复现**（原问题为
  输入后 Hide keyboard 再点连接读空值，本次重构 `code-input` 用新 property，旧 `peer-id` 绑定未改）。

## 未做 / 已知问题

- 未做 Android 被控端（MediaProjection / MediaCodec / Accessibility）——手机当被控端；
- 未做 LAN L1（连被控端 9587：Android 侧没接 `LanListener`/`lan_connect`）；flow 的 L2/L3/L4 已支持连接码（见上）；
- 仅验证 x86_64 模拟器；arm64-v8a 真机未实测；
- IME 校验 bug（输入框点开键盘再收起后点连接）可能仍在（旧 `peer-id` 绑定读值问题）；
- 未处理刘海/状态栏安全区（edge-to-edge）；未接音频/麦克风。
## 许可

AGPL-3.0-or-later。Slint 采用 `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR
LicenseRef-Slint-Software-3.0` 三选一许可，与桌面 `sglink-ui` 同一条依赖线（见 ADR 0004 的风险说明）。

## WP10d：被控端（Host）可行性骨架（2026-12-26）

> 详细调研：[docs/调研-Android被控端.md](../../docs/调研-Android被控端.md)。结论先行：**授权前的 JNI 路径已实测打通
> （类加载 + 弹出系统录屏授权框）；授权结果回调（`onActivityResult`）在 `android-activity` 0.6 缺失，
> 因此还拿不到 `MediaProjection` 令牌，VirtualDisplay / ImageReader / MediaCodec 采集与 Accessibility 注入均未实现。**

- 新增 `apps/android/host/src/com/sglink/hostprobe/HostProbe.java`（小 Java 辅助类：`probe()` /
  `captureIntent(Context)` 经 Parcel 序列化授权 Intent / `requestedSetup(Activity)` 只读查无障碍服务）。
- `scripts/android-host-probe.sh`：`javac`（android-36 的 android.jar）→ `d8 --min-api 26` → `apps/android/host/build/android-host-probe.dex`；
  Rust 侧 `include_bytes!` 内嵌进 `.so`，运行时 `InMemoryDexClassLoader`（parent 为 activity 的 ClassLoader）加载。
  APK 仍 `hasCode=false`，Manifest / Gradle 未改。
- `apps/android/rust/src/android_host.rs`（仅 `target_os = "android"` 编译，`jni 0.22.4` 与 Slint 后端同一依赖线）：
  `run_class_loader_probe` / `request_screen_capture` / `enabled_accessibility_services`。
- 连接页新增「被控端探针 · ScreenCapture（可行性骨架）」卡（Slint 属性 `host-probe-status` + 3 个回调：
  类加载探测 / 请求录屏授权 / 无障碍查询），结果写 Logcat（tag `SgLinkHostProbe`）。
- UI 微调：连接表单卡 386→412px（4 个输入框 + 连接按钮不再被底边裁切）。

### WP10d 验证（emulator-5554，Android 14 / API 34，2026-12-26）

- `./scripts/build-android-rust.sh` → `BUILD SUCCESSFUL`；`adb install -r` 成功。
- 类加载探测：Logcat `SgLinkHostProbe: probe= android.media.projection.MediaProjectionManager`；
  UI 显示「类加载 OK：HostProbe → android.media.projection.MediaProjectionManager」。截图 `docs/design/live/72-android-host-probe-classloader.png`。
- 请求录屏授权：Logcat `createScreenCaptureIntent -> Intent marshalled 228 bytes` → `Intent unmarshalled` →
  `startActivityForResult(MediaProjection consent intent, requestCode=20807) dispatched`；系统弹出
  「Start recording or casting with SgLink?」对话框（`topResumedActivity=com.android.systemui/.media.MediaProjectionPermissionActivity`）。
  截图 `docs/design/live/73-android-host-mediacapture-consent.png`。
- 点 Cancel / Start now 后都回到 `com.sglink.android/android.app.NativeActivity`、App 不崩溃，但没有 `onActivityResult`
  日志 → 令牌拿不回来、无法继续采集。截图 `docs/design/live/74-android-host-after-allow.png`。
- 无障碍查询：`enabled_accessibility_services` 为 `null` → UI 显示「本应用没有启用的 AccessibilityService…」
  （截图 `docs/design/live/75-android-host-a11y-query.png`，为 412px 表单修复后的最终 APK 实拍）。
- 截屏后补了 412px 表单修复并重新构建安装，`71–74` 为最终 APK 实拍；`cargo test -p sglink-android` 8 通过；
  宿主 `cargo clippy -p sglink-android` 仅既有 1 处 `redundant_locals` 警告（既有代码）。
- **未验证**：授权 `Start now` 后的真实采集；VirtualDisplay/ImageReader/MediaCodec（H.264 硬编）输出；
  AccessibilityService 声明与手势注入；arm64 真机；控制端连接 L3 e2e 未在本次复跑（仅保证编译/单元测试）。
