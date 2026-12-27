# SgLink Android（Rust + Slint）

Android 客户端的新实现：**界面与逻辑全部用 Rust**（Slint 1.19 + `backend-android-activity-06`），
Android 侧只保留一个 `android.app.NativeActivity` 入口和 Gradle 打包工程。
旧 `apps/android-shell/`（Java 壳 + `sglink-ffi` JNI）已于 2026-12-27（WP19h）删除。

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
├── host/                         # 被控端（Host）Java 辅助层 com.sglink.hostprobe.*（HAND-WRITTEN）
│   ├── src/com/sglink/hostprobe/HostProbe.java      # 探针：类加载探测 / createScreenCaptureIntent → Parcel（WP10d）
│   ├── src/com/sglink/hostprobe/AgentActivity.java  # HostAgent 透明 Activity：授权 → 抓帧（ImageReader，WP10e）/ MediaCodec 探针 + Annex-B 码流落盘（WP10h）
│   ├── src/com/sglink/hostprobe/CaptureService.java # 抓帧期间的前台服务（mediaProjection 类型，API 34 必需）
│   └── build/                    # 探针 DEX 等构建产物（不入库）：scripts/android-host-probe.sh 产出
├── gradle/                       # AGP 打包；仅额外编译 host/src 的 com.sglink.hostprobe.* 进 classes.dex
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

- Slint 的 Java 辅助类由 `i-slint-backend-android-activity` 的 build.rs 用 `javac` + `d8` 编译成 DEX
  并嵌入 `.so`，运行时用 `InMemoryDexClassLoader` 加载。**WP10e 起** `hasCode="true"`：Gradle 把
  `apps/android/host/src` 的 `com.sglink.hostprobe.*`（HostAgent：`AgentActivity` + `CaptureService`）
  一并编进 APK 的 `classes.dex`（`android-activity 0.6` 无 `onActivityResult`；系统也只能用 app 默认
  ClassLoader 实例化 Manifest 声明的 Activity，看不到内存 DEX）。探针 `HostProbe` 仍由
  `scripts/android-host-probe.sh` 编成独立 DEX 内嵌 `.so`，仅用于类加载探测/Intent 构造。
- 应用层可复用 `packages/` 的 Rust 库（后续接 `sglink-flow`、`sglink-stream`）；骨架阶段还没有接线。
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

- Android 被控端目前只到 **WP10e：授权 → 拿令牌 → 抓一帧存 PNG**（见下节）；未做 MediaCodec H.264 编码、未接网络推流、未做 AccessibilityService 输入注入；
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

## WP10e（task-53）：被控端 HostAgent —— 授权 → 令牌 → 抓一帧（2026-12-26 实测通过）

> 详细调研与踩坑：[docs/调研-Android被控端.md](../../docs/调研-Android被控端.md) §8。结论先行：**点击「抓一帧（被控）」→ 系统授权框「Start now」→ `onActivityResult` 拿到 `MediaProjection` 令牌 → `VirtualDisplay`+`ImageReader` 抓到真实屏幕帧 → 存 `files/host_frame.png`（1080×2220、272030 字节、非黑 94.4%）**，已实测；取消路径、读取结果 UI 也都实测。

- **架构**：不改 vendor / 不打补丁 `android-activity`。新增透明 `AgentActivity`（`Theme.Translucent.NoTitleBar`、`exported=false`）自己 `startActivityForResult(createScreenCaptureIntent())`，在**它自己的** `onActivityResult` 里 `getMediaProjection(resultCode, data)` → `registerCallback` → `createVirtualDisplay(..., ImageReader.getSurface())` → 轮询 `acquireLatestImage` → 按 `rowStride` 拷行 → PNG。Rust 只 `startActivity(Intent.makeMainActivity(ComponentName(getPackageName(), "com.sglink.hostprobe.AgentActivity")))`，并通过 `files/host_capture.json` + `files/host_frame.png` 读结果（不跨 ClassLoader 传系统对象）。
- **Android 14 前台服务要求**：`getMediaProjection` 需要进程里有 `foregroundServiceType="mediaProjection"` 的 FGS → 新增 `CaptureService`（抓完即停，`START_NOT_STICKY`）；Manifest 加 `FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_MEDIA_PROJECTION` / `POST_NOTIFICATIONS`。不能在主线程阻塞等 FGS 就绪（会 `ForegroundServiceDidNotStartInTimeException`）→ `startForegroundService` 后 `postDelayed(250ms)` 再调 `getMediaProjection`。
- **Gradle/Manifest**：`build.gradle.kts` 加 `sourceSets.getByName("main").java.setSrcDirs(listOf("../host/src"))`；`AndroidManifest.xml` `hasCode="true"`，声明 `AgentActivity`（不导出）与 `CaptureService`（`foregroundServiceType="mediaProjection"`）。`dexdump` 确认 `classes4.dex` 含 `Lcom/sglink/hostprobe/AgentActivity;`。
- **Rust**（`src/android_host.rs`、`src/lib.rs`、`ui/main.slint`）：新增 `start_host_capture` / `read_host_capture` / `summarize_capture_state`；连接页新卡「被控端 HostAgent · 授权 → 抓一帧（MediaProjection）」+ 按钮「抓一帧（被控）」「读取抓帧结果」+ property `host-agent-status`；纯函数 `host_capture_summary` 带单测 `host_capture_state_summary_is_readable`。
- **脚本**：`scripts/android-host-probe.sh` 的 `javac` 同时检查 `AgentActivity.java`、`CaptureService.java`；探针 DEX 仍只含 `HostProbe.class`。

### WP10e 验证（emulator-5554，Android 14 / API 34，2026-12-26 13:04 最终一轮）

- `./scripts/android-host-probe.sh` → 探针 DEX 2.5KB；`./scripts/build-android-rust.sh` → `BUILD SUCCESSFUL`（APK 含 `classes.dex`+`classes2/3/4.dex`、`lib/x86_64/libsglink_android.so`、`libc++_shared.so`）；`adb install -r` Success。
- logcat（tag `SgLinkHostProbe` / `SgLinkHostAgent`，pid 9432）：`startActivity(AgentActivity) dispatched` → `onCreate: AgentActivity (transparent)` → `startActivityForResult(createScreenCaptureIntent, req=20808)` → `onActivityResult: resultCode=-1 data=true` → `CaptureService started in foreground (mediaProjection)` → **`MediaProjection token acquired (getMediaProjection ok)`** → `VirtualDisplay created: 1080x2220 dpi=440` → `frame captured: 1080x2220 png_bytes=272030 rowStride=4320 pixelStride=4 non_black=2264007 avg_rgb=39.1` → `finished: status=ok` → `MediaProjection.Callback.onStop`。
- `files/host_capture.json`：`{"status":"ok","width":1080,"height":2220,"png_bytes":272030,"non_black":2264007,"row_stride":4320,"pixel_stride":4,"avg_rgb":39.1,…}`；`files/host_frame.png` 拉出 1080×2220 RGBA PNG，`read_image` 目视为真实 SgLink 界面（非黑）；PIL 抽样非黑 94.43%、平均 RGB 41.4。
- 同会话另两次成功（277684 / 273077 字节，非黑 94.4%）说明可重复；取消路径：`resultCode=0 data=false` → `status=failed：用户取消授权 (RESULT_CANCELED)`，进程存活；`read_host_capture` 在 UI 显示「抓帧成功：1080×2220 · PNG 272030 字节 · 非黑像素 2264007（94.4%） · host_frame.png 已落盘」/「HostAgent 状态=failed：用户取消授权 (RESULT_CANCELED)」。
- 截图：`apps/android/screenshots/09-host-frame.png`（抓到的帧）、`10-host-result-ui.png`（结果 UI）；`docs/design/live/76-android-host-consent-s14.png`、`77-android-host-frame.png`、`78-android-host-result-ui.png`、`79-android-host-agent-card.png`。
- `cargo test -p sglink-android` → **9 passed**；`cargo fmt -p sglink-android -- --check` 通过；`cargo clippy -p sglink-android --all-targets` 仅既有 1 处 `redundant_locals` 警告。
- **未做/未验证**：仅抓一帧（无连续流、无 MediaCodec H.264、无网络推流、无 AccessibilityService 注入）；`CaptureService` 只在抓帧期间存活；`POST_NOTIFICATIONS` 未运行时请求；仅 x86_64 模拟器 API 34，arm64 真机/厂商 ROM 未测；控制端 L3 e2e 本次未复跑。


## WP10g（task-58）：多帧探针 + MediaCodec H.264 探针（2026-12-26 实测）

> 详细数据与踩坑：[docs/调研-Android被控端.md](../../docs/调研-Android被控端.md) §9。结论先行：**MediaCodec 探针跑通**（`VirtualDisplay` → `MediaCodec.createInputSurface()`（`video/avc`, `COLOR_FormatSurface`）→ drain：3s 11 帧 / 120746 B / 321 kbps，1 关键帧 50KB，`c2.android.avc.encoder hw=false`）；**多帧探针**能连续取帧 + 统计 fps/耗时，但模拟器静态页面 `VirtualDisplay` 产帧很慢，10 帧只收到 4 帧（尽快/异步模式，9.87 fps，304ms 内 4 张同画面突发帧）+ 限速 80ms 模式 2–3 帧（1.24–3.89 fps）——均 `completion: partial`，未达 10/10。

- **AgentActivity**：Intent extras `frames`(1..120, 默认 1)/`interval_ms`(0..5000, 默认 80)/`save_all`(1=全部存 `files/host_frames/frame_XX.png`)/`encoder=avc`(MediaCodec 探针)/`bitrate`/`fps`/`duration_ms`/`width`/`height`。`host_capture.json` 新增 `mode`/`frames`/`requested_frames`/`fps`/`fps_moving`/`moving_frames`/`span_ms`/`frame_times_ms`/`frame_arrival_ms`/`inter_arrival_ms`/`pixels_ms`/`compress_ms`/`write_ms`/`completed_ms`/`png_bytes_per_frame`/`checksums`/`duplicate_frames`/`burst_frames`/`completion`/`async`；MediaCodec 模式写 `codec`/`encoded_frames`/`key_frames`/`config_packets`/`total_bytes`/`kbps`/`frames_per_sec`。
- **Rust**：`android_host.rs` 拆为纯函数 + `jni` 子模块（`android_host_jni.rs`，`include!`）；新增 `start_host_sequence(app, frames, interval_ms, save_all)` / `start_host_encoder_probe(app, duration_ms)`；`summarize_capture_state` 支持多帧（「多帧抓取成功：… 4/10 帧（未收齐） · 9.87 fps …」）与 `mode=avc`（「MediaCodec H.264 探针：11 帧 · 3.66 fps · 321 kbps …」）。单测 11 个（+`host_capture_multi_frame_and_codec_summaries_are_readable`）。
- **UI**：HostAgent 卡三按钮「抓一帧 / 抓 10 帧 / H.264 探针」+「读取抓帧结果」。截图：`apps/android/screenshots/11-host-multiframe-result.png`、`12-host-codec-result.png`、`13-host-frame-multiframe.png`；`docs/design/live/84-android-host-agent-card-s15.png`、`85-android-host-consent-s15.png`、`86-android-host-multiframe-result.png`、`87-android-host-codec-result.png`。
- **回归**：`cargo test -p sglink-android` 11 passed；`./scripts/android-host-probe.sh` 0 错；`./scripts/build-android-rust.sh` BUILD SUCCESSFUL；`adb install -r` 成功；模拟器点击流程实测（授权框 `Start now` ≈ (843,1434)；卡按钮坐标 (285,1998)/(540,1998)/(882,1998)；读取结果 (540,2052)）。
- **未做/未验证**：编码输出→Rust→`sglink-stream` 网络发送；真机硬编（`hw=true`）与 arm64；静态页面补齐 30fps；10/10 帧完整收齐；控制端 L3 e2e 未复跑。

## WP10h（task-59）：编码码流落盘 + 宿主 OpenH264 解码验证（2026-12-26 实测）

> 详细数据与踩坑：[docs/调研-Android被控端.md](../../docs/调研-Android被控端.md) §10。结论先行：**「采集 → 编码 → 可解码」闭环打通**。MediaCodec 探针加 `save_stream=1` 后把每包编码输出（Annex-B；AVCC 长度前缀会转起始码）落成 `files/host_encoded.h264`，SPS/PPS 先于 IDR；3s 一轮 **121579 B / 15 NAL / 11 帧**（`622×1280`，`c2.android.avc.encoder hw=false`，Constrained Baseline + Level 4.0）。`adb exec-out run-as … cat` 取回宿主，用新 example `decode_h264_file` + `sglink-media::VideoDecoder`（OpenH264）**解出 11 帧、622×1280、首帧非黑 94.42%、0 报错**。

- **AgentActivity**：新 Intent extra `save_stream`（1=落盘；默认 0 只统计）。`codec.start()` 前创建/截断 `filesDir/host_encoded.h264`；`INFO_OUTPUT_FORMAT_CHANGED` 先写 `csd-0`/`csd-1`（保证参数集在码流开头），drain 每个输出缓冲经 `toAnnexB()`（起始码原样 / AVCC 4 字节长度前缀 → `00 00 00 01`）追加写入；扫描起始码统计 `nal_count`、SPS(7)/PPS(8) → `has_sps_pps`。`host_capture.json` 增 `encoded_path`/`encoded_bytes`/`nal_count`/`has_sps_pps`（`encoded_frames` WP10g 已有）。未开保存时 path 为空、字节/NAL 为 0。
- **Rust**：`start_host_encoder_probe(app, duration_ms, save_stream: bool)`（JNI 多带 `putExtra("save_stream",0/1)`）；`summarize_capture_state` 的 `mode=avc` 追加「码流 118.7 KB / 15 NAL / 11 帧 / SPS+PPS」（`encoded_bytes=0` 不追加）；`lib.rs` 的「H.264 探针」按钮固定 `save_stream=true`；单测保持 11 个（码流断言已加）。
- **UI**：HostAgent 卡标题 →「被控端 HostAgent · 抓 1 / 10 帧 · H.264 探针（存码流）」；「读取抓帧结果」显示上例码流摘要。截图：`apps/android/screenshots/14-host-encoded-result.png`、`15-host-encoded-first-frame.png`；`docs/design/live/88-android-host-encoded-result.png`、`89-android-host-encoded-first-frame.png`（解出的首帧 Y 平面灰度图，可见连接页）。
- **宿主验证 example**：`packages/core/sglink-media/examples/decode_h264_file.rs` —— 按 `00 00 01` 切 NAL、统计类型，参数集先喂 `VideoDecoder` 再逐 VCL NAL 解码，打印字节数/NAL 数/帧数/尺寸/首帧非黑比例/平均 Y/checksum；`--dump-pgm` 可导出首帧灰度。实测输出：「NAL 数: 15（SPS 2 / PPS 2 / IDR 1 / 非IDR切片 10）」「解码帧数: 11」「622×1280 · 首帧非黑 751727 px（94.42%，Y>24）· 平均 Y=47.1 · Y checksum=-7022883455520802585」，OpenH264 0 报错。
- **复现**：`./scripts/android-host-probe.sh` → `./scripts/build-android-rust.sh` → `adb install -r` → 点「H.264 探针」（1080×2220 上约 (841,1981)）→ 授权框 `Start now` 约 (825,1386) → 等 ~9s →「读取抓帧结果」(540,2065) → `adb exec-out run-as com.sglink.android cat files/host_encoded.h264 > /tmp/android-host-encoded.h264` → `cargo run -p sglink-media --example decode_h264_file -- --file /tmp/android-host-encoded.h264`。
- **回归**：`cargo test -p sglink-android` **11 passed**；`cargo test -p sglink-media` 全绿；`./scripts/android-host-probe.sh` javac 0 错；`./scripts/build-android-rust.sh` BUILD SUCCESSFUL；`cargo fmt --check`（android/media）通过；`cargo clippy`（android/media）无新增告警。
- **未做/未验证**：编码帧 → JNI → Rust → `sglink-stream` 网络发送（当前仍是文件交换）；真机硬编（`hw=true`）与 arm64；16 对齐尺寸；控制端 L3 e2e 未复跑。
