# 调研：Android 被控端（Host）可行性（MediaProjection / 采集 / 无障碍注入）

- 日期：2026-12-26 ｜ WP10d（task-51）｜ 代码：`apps/android/host/`、`apps/android/rust/src/android_host.rs`、`scripts/android-host-probe.sh`
- 目标场景：**手机作为被控端**——采集本机屏幕（MediaProjection → VirtualDisplay/ImageReader 或 MediaCodec H.264）并经 SgLink 推给控制端；接收控制端输入并用 AccessibilityService 注入触摸。
- 现有形态：`apps/android` 是 **Rust + Slint 1.19.1 + `backend-android-activity-06`**（`android.app.NativeActivity`，Gradle `hasCode=false`，无 Java/Kotlin 业务码；Slint 自己的 Java 辅助类由 backend 编成 DEX 内嵌 `.so`，运行时 `InMemoryDexClassLoader` 加载）；旧 `apps/android-shell`（Java 壳）冻结为 legacy。

## 1. 结论（一句话）

| 环节 | 可行性 | 实测/依据 |
|---|---|---|
| Rust → JNI 调 Android SDK（找 `MediaProjectionManager`、构造授权 Intent） | ✅ 可行，已实测 | `HostProbe` DEX 由 `InMemoryDexClassLoader`（parent = activity 的 ClassLoader）加载；`createScreenCaptureIntent()` 返回的 Intent 经 Parcel 往返后交给 `Activity.startActivityForResult`；系统授权框真实弹出 |
| 拿到用户授权结果（`onActivityResult` → `resultCode` + `Intent data` → `getMediaProjection`） | ❌ 当前栈拿不到 | `android-activity 0.6.1` 的 `MainEvent` 只有生命周期/输入/窗口/配置事件（`Start/Resume/Pause/Stop/Destroy/SaveState/InitWindow/TerminateWindow/WindowResized/RedrawNeeded/ContentRectChanged/GainedFocus/LostFocus/ConfigChanged/LowMemory/InsetsChanged/InputAvailable`），**没有 `onActivityResult`**，其 Java glue（NativeActivity/GameActivity）也不转发；点 Start now/Cancel 后 App 正常回到前台但没有任何回调（见 §4 日志） |
| VirtualDisplay + ImageReader（抓帧）或 MediaCodec（硬编 H.264） | ⏳ 未做，依赖上一行 | 旧 Java 壳（`ScreenCaptureService`）在 `onActivityResult` 里 `getMediaProjection` → `registerCallback`（Android 14+ 必需）→ `createVirtualDisplay(..., encoder.createInputSurface(), ...)` → MediaCodec 编 H.264；这套逻辑只有拿到令牌后才能搬 |
| AccessibilityService 手势注入（`dispatchGesture`） | ❌ 当前骨架做不到，需要 Java Service + Manifest 声明 | 旧壳 `SgLinkAccessibilityService extends AccessibilityService` + `InputInjector.dispatchGesture`，Manifest 有 `BIND_ACCESSIBILITY_SERVICE`；新壳没有无障碍服务声明（只读查询返回空，见 §4） |
| 静默/预授权 | ❌ 不可行 | Android 10+ MediaProjection 必须用户确认（系统弹框）；`adb` 只能模拟点击，且 API 34 下 `appops set PROJECT_MEDIA allow` 也不替代同意框 |

**结论**：**Rust NativeActivity 可以“发起”录屏授权（JNI 调 `createScreenCaptureIntent` + `startActivityForResult` 已跑通），但当前 `android-activity 0.6.1` 没有 `onActivityResult` 回调，无法把授权结果（`resultCode`/`Intent`）交回 Rust → `MediaProjection` 对象拿不到 → 采集管线无法开始。无障碍注入同样需要 Java `AccessibilityService` 服务声明与 Manifest 改动，当前 `hasCode=false` 架构未提供。**“点击按钮 → 授权 → 抓一帧”的目标在当前基线上不可达，本次交付的是可实测的授权前链路线缆 + 代码骨架 + 下一步方案。**

## 2. 方案对比（如何把 Java 系统 API 桥给 Rust NativeActivity）

| 方案 | 做法 | 优点 | 代价/阻塞 | 结论 |
|---|---|---|---|---|
| **A. 纯 JNI 调 SDK（无自己的 Java）** | `jni` crate 用 `AndroidApp::vm_as_ptr()/activity_as_ptr()`：`FindClass` → `getSystemService(MEDIA_PROJECTION_SERVICE)` → `createScreenCaptureIntent` → `startActivityForResult`；`GetMethodID`/`Call*Method` 手写签名 | 无 Java 源码；不需要 DEX | ① `FindClass("android/media/projection/MediaProjectionManager")` 在 NativeActivity 线程依赖调用栈上的 ClassLoader（Slint 后端的做法是挂在自定义 DEX loader 下打补丁）；② 授权结果回调缺失（同上）；③ 反射/签名维护成本高、跨 ClassLoader 的类型检查（`Intent.CREATOR.createFromParcel` 等）脆弱 | 适用于“语言绑定现有 Java API”的小工具函数，但解决不了 `onActivityResult` |
| **B. 自有 Java 辅助类编译进 DEX（本次采用，最小化）** | `HostProbe.java` 用 `javac`（android-36 的 android.jar 为 bootclasspath）+ `d8 --min-api 26` → `classes.dex` → Rust `include_bytes!` → `InMemoryDexClassLoader(parent = activity.getClassLoader())` → `Class.forName`；APK 仍 `hasCode=false`，不改 Gradle/Manifest | 可直接写 `MediaProjectionManager`/`Parcel` 等类型安全代码；系统类由系统 ClassLoader 解析；随 `.so` 内嵌，无 `classes.dex` 合并问题 | 需 JDK + d8（构建脚本做）；仍解决不了 `onActivityResult` | 本次用于 `probe()` / `captureIntent()` / `requestedSetup()`；是后续 Java 辅助层的落点 |
| **C. 改 Gradle `hasCode=true` + `classes.dex` 合并 + 自定义 Activity** | 把 Java 业务（Activity 子类 / Service / AccessibilityService）真正打进 APK；Manifest 换成自定义 Activity | 能重写 `onActivityResult`，最正统 | 偏离 ADR 0004 “Gradle 只打包”；NativeActivity 与 Slint 后端（它把 `AndroidApp` 当作 `NativeActivity` 包装）需一并改入口/类名；与 legacy 壳趋同；改动面大 | 只在“必须做被控端产品化”时考虑（见 §5 方案 3） |
| **D. 等/换上游 `android-activity` 支持 activity result** | 升级到支持 `onActivityResult` 的版本或 vendor 补丁 | 保留当前架构 | 0.6.1 源码里没有；上游是否有更新版本未核查（离线环境只看了 0.6.1 源码）；Slint 1.19.1 绑定 `backend-android-activity-06` | 需联网评估（见 §5 方案 2） |

其他候选（直接排除）：
- **AccessibilityService 走 `adb`/shell**：`input tap/swipe` 需要 shell 权限，普通 App 不可用；`adb shell settings put secure ...` 也需用户授权/模拟器调试，不能作为产品路径。
- **Shizuku / 设备管理员 / root**：额外依赖与授权，不适合作为默认方案。
- **`MediaProjection` `getMediaProjection` 不经过回调**：仍需 `resultCode/resultData` 来自 `onActivityResult`；没有别的公开入口。

## 3. 关键限制与细节（Android 14 / API 34 实测）

1. **授权框**：`startActivityForResult(createScreenCaptureIntent(), 20807)` 后 `topResumedActivity` 变为 `com.android.systemui/.media.MediaProjectionPermissionActivity`，系统弹「Start recording or casting with SgLink?」；点 Cancel 或 Start now 后前台回到 `com.sglink.android/android.app.NativeActivity`，进程不崩、无异常日志（logcat `SgLinkHostProbe` 只有请求那 3 行）。**没有 `onActivityResult` 被调用的痕迹**——因为 `android-activity` 根本没有转发。
2. **Android 14 前台服务**：正式采集需 `FOREGROUND_SERVICE` + `FOREGROUND_SERVICE_MEDIA_PROJECTION` 权限，用 `foregroundServiceType="mediaProjection"` 的前台 `Service` 启动（API 34 还要求 `POST_NOTIFICATIONS` 运行时权限的提示）；旧壳 `ScreenCaptureService` 即此模式。用户点同意后必须**马上**在授权的 Activity 里创建投影/前台服务，否则可能过期。
3. **MediaProjection 回调**：Android 14+ 必须 `projection.registerCallback(cb, handler)` 再 `createVirtualDisplay`（旧壳注释已标），`cb.onStop()` 要清理 VirtualDisplay / 前台服务。
4. **无障碍服务**：`AccessibilityService` 需 Manifest `<service android:permission="android.permission.BIND_ACCESSIBILITY_SERVICE">`（可选 `accessibility-service` meta-data/XML 配置 `canPerformGestures` 等），并在系统「无障碍」设置里由用户启用；`dispatchGesture` 需要 `canPerformGestures=true`（旧壳用 `GestureDescription` 做点按/滑动）。不支持静默开启。Android 13/14 还有“受限制设置”策略；不同 ROM 差异大。
5. **输入注入的替代**：`Instrumentation.sendPointerSync` 需 `INJECT_EVENTS` 权限（仅系统签名）；`UiAutomation` 仅 instrumentation 测试可用；普通 App 唯一正规路子是 AccessibilityService（或设备管理/ADB）。所以**被控端输入注入 = 必须有 Java 无障碍服务**。
6. **编码**：H.264 硬编 `MediaCodec.createEncoderByType("video/avc")` + `createInputSurface()` 进 VirtualDisplay 是旧壳验证过的路径；模拟器图像层（x86_64 AVD）支持情况需真机/模拟器实测（旧壳在模拟器可跑是历史结论，本次未复跑）。软编（openh264）已有 `sglink-media`，但与被控端采集链路是另一条线。

## 4. 本次已完成（可复核）

### 4.1 代码/文件

| 文件 | 说明 |
|---|---|
| `apps/android/host/src/com/sglink/hostprobe/HostProbe.java` | Java 辅助类：`probe()` 返回 `MediaProjectionManager` 类名；`captureIntent(Context)` 调 `createScreenCaptureIntent()` 并 Parcel.marshall 成 `byte[]`；`requestedSetup(Activity)` 读 `Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES` 匹配本包名（只读） |
| `apps/android/host/build/android-host-probe.dex` | 由脚本编译的产物（约 2.4 KB，不入库，脚本可重建） |
| `scripts/android-host-probe.sh` | `javac --release 11 -cp android-36/android.jar` + `d8 --min-api 26` → DEX；`BUILD=1` 触发 cargo；`INSTALL=1` 触发完整 APK 构建安装 |
| `apps/android/rust/src/android_host.rs` | 仅 Android 目标：`with_env` 用 `slint::android::AndroidApp`（即 `android-activity` 的 `AndroidApp`）→ `JavaVM::from_raw(vm_as_ptr())` → `attach_current_thread`（局部帧 32 槽）→ `InMemoryDexClassLoader`（`activity.getClassLoader()` 作 parent）→ `Class.forName(…, true, loader)`；再用 `jni 0.22` 调 `probe()`、`captureIntent(Context)`、`Parcel.obtain/unmarshall/setDataPosition` → `Intent.CREATOR.createFromParcel` → `startActivityForResult`；以及 `requestedSetup` |
| `apps/android/rust/src/lib.rs` | `android_main` 里 clone `AndroidApp` 给 `install_host_probe_handlers`：3 个回调各起一个短命线程（`host-probe` / `host-capture` / `host-a11y`），结果经 `invoke_from_event_loop` 写 `host-probe-status`；控制端逻辑未动 |
| `apps/android/rust/ui/main.slint` | 连接页加「被控端探针 · ScreenCapture（可行性骨架）」卡（3 个按钮）；连接表单卡 386→412px（4 个输入框+按钮不再被卡片底边裁切） |
| `apps/android/rust/Cargo.toml`、`Cargo.lock` | `[target.'cfg(target_os = "android")'.dependencies] jni = "0.22.4"`（与 android-activity 0.6.1/Slint 同一条线，lock 已有的 `jni 0.22.4`） |

`AndroidManifest.xml`、`apps/android/gradle/**`、`scripts/build-android-rust.sh`、`crates/**` 均未改。

### 4.2 实测日志（emulator-5554，Android 14 / API 34，`Pixel_3a_API_34`，新 APK 2026-12-26 11:41 安装）

```
$ adb logcat -s SgLinkHostProbe
12-26 11:42:17.426  6847  6909 I SgLinkHostProbe: probe start: load HostProbe DEX via InMemoryDexClassLoader
12-26 11:42:17.431  6847  6909 I SgLinkHostProbe: probe= android.media.projection.MediaProjectionManager
12-26 11:42:20.282  6847  6922 I SgLinkHostProbe: createScreenCaptureIntent -> Intent marshalled 228 bytes
12-26 11:42:20.285  6847  6922 I SgLinkHostProbe: Intent unmarshalled: action=(null) (creator=android.content.Intent$1)
12-26 11:42:20.334  6847  6922 I SgLinkHostProbe: startActivityForResult(MediaProjection consent intent, requestCode=20807) dispatched

$ adb shell dumpsys activity activities | grep topResumedActivity
topResumedActivity=ActivityRecord{... com.android.systemui/.media.MediaProjectionPermissionActivity ...}
（点 Cancel 后）
topResumedActivity=ActivityRecord{... com.sglink.android/android.app.NativeActivity ...}
```

- 授权框截图：`docs/design/live/73-android-host-mediacapture-consent.png`（「Start recording or casting with SgLink?」）
- 回到 App 后 UI 仍在「请求录屏授权」的提示文字，**没有任何结果回调**（`74-android-host-after-allow.png`）
- 无障碍查询：`settings get secure enabled_accessibility_services` = `null` → UI「本应用没有启用的 AccessibilityService（未声明无障碍服务；注入需要 Java Service + manifest）。」(`75-android-host-a11y-query.png`)
- 构建：`./scripts/build-android-rust.sh` → `BUILD SUCCESSFUL`（APK 含 `libsglink_android.so` + `libc++_shared.so`）；`adb install -r` 成功
- 宿主验证：`cargo test -p sglink-android` → 8 passed；`cargo fmt -p sglink-android` 已格式化；`cargo clippy -p sglink-android` 只有既有 `redundant_locals` 警告（`lib.rs:556`，非本次代码）
- 截图清单：`docs/design/live/71-android-host-probe-launch.png`（启动）、`72-android-host-probe-classloader.png`（类加载 OK）、`73-…consent.png`、`74-android-host-after-allow.png`、`75-android-host-a11y-query.png`

### 4.3 本次没做（明确未验证）

- ❌ 授权成功后的真实采集：VirtualDisplay / ImageReader / MediaCodec H.264 / 抓一帧存图 —— 因无 `onActivityResult` 令牌未做
- ❌ AccessibilityService 声明、开启、`dispatchGesture` 触摸/滑动注入
- ❌ 网络链路（SgLink 被控端会话、收编码帧推流）接入
- ❌ 与桌面控制端联调（控制端 L3 e2e 本次未复跑；仅保证 `sglink-android` 宿主测试通过）
- ❌ arm64 真机

## 5. 下一步（按推荐排序）

1. **补齐 `onActivityResult`（解锁采集的最短路径，约 1–2 天）**——二选一：
   - **1a. vendor `android-activity` 的 Java glue**：在 `NativeActivity`（`android_main` 目标）里覆写 `onActivityResult`，把 `(requestCode, resultCode, data)` 通过已有 `MainCallbacks`/waker 投递成新的 `MainEvent`（或其内部事件），Rust 侧用 `app.poll_events` 消费；Slint 后端已用 `poll_events` 的话需确认与自有轮询的协作（Slint 的 `AndroidPlatform` 持有事件循环；可在 `android_main` 里另起线程处理并 `invoke_from_event_loop`）。用 `[patch.crates-io]` 或 vendor 到 repo（登记 `third_party/ATTRIBUTION.md`）。改动后即可 `getMediaProjection(resultCode, data)` → `registerCallback` → `createVirtualDisplay`（ImageReader 抓 YUV/RGBA 帧，先抓一帧验证）。
   - **1b. 换 `GameActivity` 路线**（`android-activity` 的 `game-activity` feature 有回调体系但查询该 crate 0.6.1 也无 `onActivityResult`），需另评估；不优先。
   - **1c. 自有 Java Activity/SDK 壳**：偏离 ADR 0004，只在产品化且 1a 不可行时考虑。
2. **若 1a 完成**：被控端最小链路 = `MediaProjectionManager.createScreenCaptureIntent()` → `onActivityResult` → `getMediaProjection` → `registerCallback`（Android 14+ 必需）→ `createVirtualDisplay` + `ImageReader`（`Surface`）→ 抓一帧转 RGBA/BGRA → 经 `sglink-flow`/`sglink-stream` 发给控制端；其后换 `MediaCodec`（`createInputSurface`）硬编 H.264 走现有 `sglink-media` 解码链路；前台服务 + `FGS_MEDIA_PROJECTION` 权限按 §3-2。
3. **无障碍注入**（独立工作流，与采集可并行）：把 `SgLinkAccessibilityService` 做成 java 辅助类（DEX）并在 Manifest 加 `<service android:permission="android.permission.BIND_ACCESSIBILITY_SERVICE">` + `canPerformGestures`；Rust 侧用 `Settings.ACTION_ACCESSIBILITY_SETTINGS` 引导用户开启；`dispatchGesture` 收到 `InputEvent::Tap/Swipe` 时注入；需处理安全限制（受限制设置、不同 ROM）。
4. **若不做被控端产品化**：保留本探针作为“授权请求可达”的证据与回归用例；在被控端路线确认前不改 ADR 0004。

## 6. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME="$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home"

./scripts/android-host-probe.sh                 # javac + d8 → apps/android/host/build/android-host-probe.dex
./scripts/build-android-rust.sh                 # 交叉编译 libsglink_android.so + gradlew assembleDebug
adb -s emulator-5554 install -r apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk
adb -s emulator-5554 logcat -c
adb -s emulator-5554 shell am start -n com.sglink.android/android.app.NativeActivity
# 连接页「被控端探针」卡：点「类加载探测」「请求录屏授权」「无障碍查询」
adb -s emulator-5554 logcat -d -s SgLinkHostProbe
```

## 7. 风险/备注

- 许可：`HostProbe.java` 为本次新写（AGPL-3.0-or-later 头）；`jni 0.22.4` 已在 lock 内（android-activity/Slint 传递依赖），未新增第三方二进制。
- `InMemoryDexClassLoader` 需要 API 26+（APK `minSdk 26`），与现有配置一致。
- `HostProbe` 用 `Parcel.marshall` 往返 Intent 只是为了避免 Rust 侧连 `Intent` 构造器也手写；正式实现可改为在 `HostProbe` 里直接 `startActivityForResult`（仍需结果回调）。
- 调试期曾用 `adb logcat -c`、`input tap`（模拟器 UI 操作）；未改任何系统设置。
