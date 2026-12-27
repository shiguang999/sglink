# 调研：Android 被控端（Host）可行性（MediaProjection / 采集 / 无障碍注入）

- 日期：2026-12-26 ｜ WP10d（task-51）→ **WP10e（task-53）** ｜ 代码：`apps/android/host/`、`apps/android/rust/src/android_host.rs`、`scripts/android-host-probe.sh`
- **WP10e 更新（见 §8）**：授权结果不再走 `android-activity` 的 `onActivityResult`；改用 APK `classes.dex` 里的透明 `AgentActivity` + `CaptureService`，已实测拿到 `MediaProjection` 令牌并抓一帧存 PNG（1080×2220、多次复测 272030–277684 字节、非黑 94.4%）。本页 §1–§7 保留为 WP10d 的基线调研记录。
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

`AndroidManifest.xml`、`apps/android/gradle/**`、`scripts/build-android-rust.sh`、`packages/**` 均未改。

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

## 8. WP10e（task-53）：HostAgent 透明 Activity → 授权 → 抓一帧（已实测）

### 8.1 方案（为什么是透明 Activity + Gradle `hasCode=true`）

- **不改 vendor、不补丁 `android-activity`**：Rust 入口 `NativeActivity` 依旧由 `android-activity 0.6.1` 提供（它确实没有 `onActivityResult`，见 `/tmp/cargo-home/.../android-activity-0.6.1/src/native_activity/{glue.rs,mod.rs}` 无此回调）。
- 另加一个**透明 Activity** `com.sglink.hostprobe.AgentActivity`（`Theme.Translucent.NoTitleBar`、`exported=false`、`noHistory`、独立空 taskAffinity、`excludeFromRecents`）：Rust 只负责 `startActivity` 拉起它；它自己 `startActivityForResult(createScreenCaptureIntent(), 0x5148)`，系统把结果回给**它自己的** `onActivityResult`，在同一个方法里完成令牌 → 采集 → 收尾。Rust 与 Java 之间**只通过文件**交换状态（`filesDir/host_capture.json` + `filesDir/host_frame.png`），不跨 ClassLoader 传系统对象。
- **类必须进 APK 的 classes.dex**：系统用 app 默认 ClassLoader 实例化 Manifest 里的 Activity，看不到 `InMemoryDexClassLoader` 加载的探针 DEX（这正是任务里点名的卡点）。做法：`apps/android/gradle/build.gradle.kts` 的 `sourceSets.getByName("main").java.setSrcDirs(listOf("../host/src"))` + Manifest `android:hasCode="true"`（原「Gradle 只打包、不编译 Java」的规则由 WP10e 起放宽：只编 `com.sglink.hostprobe.*`，为 HostAgent 服务）。Gradle 合并出 `classes.dex` + `classes2..4.dex`，`dexdump` 确认 `classes4.dex` 含 `Lcom/sglink/hostprobe/AgentActivity;`（+ `CaptureService`、`HostProbe`）。探针 DEX 仍由 `scripts/android-host-probe.sh` 编出、被 Rust `include_bytes!` 内嵌、`InMemoryDexClassLoader` 加载，里面的 `HostProbe` 只做类加载探测 / 构造 Intent（与 WP10d 相同）。
- **Android 14（targetSdk 36）的两个硬约束**（实测踩到的）：
  1. `getMediaProjection(resultCode, data)` 要求进程里有 `foregroundServiceType="mediaProjection"` 的前台服务在跑，否则 `SecurityException: Media projections require a foreground service of type ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION`。→ 新增 `CaptureService`（`startForeground` + `ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION` 通知），Manifest 加 `FOREGROUND_SERVICE`、`FOREGROUND_SERVICE_MEDIA_PROJECTION`、`POST_NOTIFICATIONS`（未请求运行时通知权限：不授权只是通知不显示，前台服务本身照常）。
  2. 拿到 `RESULT_OK` 后**不能在主线程上阻塞等 `CaptureService` 起来**（`startForegroundService` 的启动回调也在主线程队列；阻塞 1.5s 实测导致 10s 后 `ForegroundServiceDidNotStartInTimeException` 崩溃）。→ `onActivityResult` 里先 `startForegroundService`，再 `Handler(getMainLooper()).postDelayed(this::acquireTokenAndCapture, 250)`；期间服务在 30ms 内 `startForeground`，250ms 后主线程才调 `getMediaProjection`。若服务没起来则 `getMediaProjection` 抛 `SecurityException` → `catch` → `fail()` 清理，不崩。
- **JNI 侧（`apps/android/rust/src/android_host.rs` 的 `start_host_capture`）**：`ComponentName(context.getPackageName(), "com.sglink.hostprobe.AgentActivity")` → `Intent.makeMainActivity(comp)` → `context.startActivity(intent)`；并检查 JNI 异常（`exception_check/describe/clear`）后 `logcat SgLinkHostProbe: startActivity(AgentActivity) dispatched`。踩坑：`jni 0.22` 的 `new_object(&JClass, …)` 会把 `&JClass` 当作**类名字符串**去 FindClass（`Desc<JClass> for T: AsRef<JNIStr>`），报 `<init> not found`；且 ComponentName 的包名要用应用包名 `com.sglink.android`，不能写 namespace `com.sglink.hostprobe`（否则 `ActivityNotFoundException`）——所以改用静态工厂 `Intent.makeMainActivity` + `getPackageName()`。
- **采集细节（`AgentActivity`）**：`WindowManager.getDefaultDisplay().getRealMetrics` 取 W×H（1080×2220，dpi 440）→ `ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)` → `projection.registerCallback(cb, handlerThread)` → `createVirtualDisplay("SgLinkHostAgent", w, h, dpi, AUTO_MIRROR, reader.getSurface(), null, handler)` → 轮询 `acquireLatestImage()`（50ms 间隔，3s 超时）→ 按 `plane.getRowStride()` 逐行拷贝（实测 rowStride=4320、pixelStride=4；最后一行不足整行时不越界）→ `Bitmap.createBitmap(ARGB_8888)` → `compress(PNG)` → `filesDir/host_frame.png`；状态写 `filesDir/host_capture.json`（`status`/`detail`/`width`/`height`/`png_bytes`/`non_black`/`row_stride`/`pixel_stride`/`avg_rgb`/`checksum`/`path`/`timestamp`）；`Log.i("SgLinkHostAgent", ...)`, 结束时 `display.release()`、`projection.stop()`（触发 `Callback.onStop`）、`reader.close()`、`HandlerThread.quitSafely()`、`stopService(CaptureService)`、`finish()`。超时/取消/RESULT_CANCELED 也写 `status=failed` 并清理。
- **Rust 读结果（`read_host_capture`）**：`context.getFilesDir()` → `FileInputStream` 读 `host_capture.json`、再 `length()` 校验 `host_frame.png` 存在且大小等于 `png_bytes` → 纯函数 `summarize_capture_state` 生成 UI 摘要（「抓帧成功：1080×2220 · PNG 272030 字节 · 非黑像素 2264007（94.4%） · host_frame.png 已落盘」或「HostAgent 状态=failed：用户取消授权 (RESULT_CANCELED)」）；不引 serde，平铺 `"k":"v"` / `"k":123` 手解析（`json_field`）。
- **UI（`apps/android/rust/ui/main.slint` + `lib.rs`）**：连接页探针卡下新增「被控端 HostAgent · 授权 → 抓一帧（MediaProjection）」卡，两个按钮：**「抓一帧（被控）」**（`host-frame-clicked` → 后台线程 `start_host_capture`，UI 显示「已拉起 HostAgent：请在弹出的系统框点 Start now…」）、**「读取抓帧结果」**（`host-result-clicked` → `read_host_capture`）。新 property `host-agent-status`。

### 8.2 代码/文件（WP10e）

| 文件 | 变更 |
|---|---|
| `apps/android/host/src/com/sglink/hostprobe/AgentActivity.java` | 新增：透明 Activity，全流程（见上）；显式 `public AgentActivity() {}` 构造器 |
| `apps/android/host/src/com/sglink/hostprobe/CaptureService.java` | 新增：`FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION` 前台服务（`START_NOT_STICKY`，抓完即 `stopSelf`） |
| `apps/android/gradle/build.gradle.kts` | `sourceSets.main.java.setSrcDirs(listOf("../host/src"))` |
| `apps/android/gradle/src/main/AndroidManifest.xml` | `hasCode="true"`；`AgentActivity`、`CaptureService` 声明；`FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_MEDIA_PROJECTION` / `POST_NOTIFICATIONS` 权限 |
| `apps/android/rust/src/android_host.rs` | 新增 `start_host_capture`、`read_host_capture`、`read_files_dir`、`json_field`、`summarize_capture_state`（模块注释补 HostAgent 流程） |
| `apps/android/rust/src/lib.rs` | `install_host_probe_handlers` 加 `on_host_frame_clicked` / `on_host_result_clicked`；新增纯函数 `host_capture_summary` + 测试 `host_capture_state_summary_is_readable`（总 9 个测试） |
| `apps/android/rust/ui/main.slint` | 新卡「被控端 HostAgent · 授权 → 抓一帧（MediaProjection）」+ `host-agent-status` + 2 个 callback |
| `scripts/android-host-probe.sh` | `javac` 同时编 `AgentActivity.java`、`CaptureService.java` 做源码检查；探针 DEX 仍只收 `HostProbe.class`（`InMemoryDexClassLoader` 加载）；注释更新（HostAgent 由 Gradle 打进 APK） |

未改：`packages/**`、`scripts/build-android-rust.sh`、`Cargo.lock`（本次未新增依赖）、根 `Cargo.toml`、`vendor/`（不需要）。

### 8.3 实测证据（emulator-5554，Android 14 / API 34，`Pixel_3a_API_34`，APK 2026-12-26 12:54 安装后复测；最终一轮 13:04）

完整 logcat（`adb logcat -d -s SgLinkHostProbe SgLinkHostAgent`，pid 9432）：

```
12-26 13:04:20.713  9432  9475 I SgLinkHostProbe: start_host_capture: launch com.sglink.hostprobe.AgentActivity (jar class)
12-26 13:04:20.762  9432  9475 I SgLinkHostProbe: startActivity(AgentActivity) dispatched
12-26 13:04:20.876  9432  9432 I SgLinkHostAgent: onCreate: AgentActivity (transparent) pid=9432
12-26 13:04:20.882  9432  9477 I SgLinkHostAgent: startActivityForResult(createScreenCaptureIntent, req=20808)
12-26 13:04:26.836  9432  9432 I SgLinkHostAgent: onActivityResult: resultCode=-1 data=true
12-26 13:04:26.854  9432  9432 I SgLinkHostAgent: startForegroundService(CaptureService) dispatched
12-26 13:04:26.883  9432  9432 I SgLinkHostAgent: CaptureService started in foreground (mediaProjection)
12-26 13:04:27.110  9432  9432 I SgLinkHostAgent: MediaProjection token acquired (getMediaProjection ok)
12-26 13:04:27.282  9432  9432 I SgLinkHostAgent: VirtualDisplay created: 1080x2220 dpi=440
12-26 13:04:28.089  9432  9499 I SgLinkHostAgent: frame captured: 1080x2220 png_bytes=272030 rowStride=4320 pixelStride=4 non_black=2264007 avg_rgb=39.1 sample_checksum=8657734366735725941 path=/data/user/0/com.sglink.android/files/host_frame.png
12-26 13:04:28.131  9432  9432 I SgLinkHostAgent: CaptureService stopped
12-26 13:04:28.132  9432  9499 I SgLinkHostAgent: finished: status=ok
12-26 13:04:28.134  9432  9499 I SgLinkHostAgent: MediaProjection.Callback.onStop
```

- `adb shell run-as com.sglink.android cat files/host_capture.json`（最终一轮）：
  `{"status":"ok","width":1080,"height":2220,"png_bytes":272030,"non_black":2264007,"row_stride":4320,"pixel_stride":4,"avg_rgb":39.1,"checksum":8657734366735725941,"path":"/data/user/0/com.sglink.android/files/host_frame.png","timestamp":1798261468089}`
- `adb exec-out run-as com.sglink.android cat files/host_frame.png > /tmp/android-host-frame.png`：**1080×2220、RGBA、272030 字节**；`read_image` 目视 = **真实的 SgLink 连接页**（深色 UI、标题栏、连接表单、HostAgent 卡「已拉起 HostAgent…」文字）——不是黑/白/占位。PIL 抽样（隔 2 像素）非黑比例 **94.43%**、非黑像素平均 RGB **41.4**（与 Java 侧 `avg_rgb=39.1` 对全量像素的统计一致量级；差异来自采样与「仅非黑」口径）。
- 同一流程在本次会话中还成功过：pid 8974（13:01，277684 字节 / 2264312 非黑，帧里是 SgLink 界面）、pid 9355（13:03，273077 字节 / 2264001 非黑）——说明**非偶然、可重复**；PNG 大小随状态栏时钟/UI 文字变化而略有不同，`sample_checksum` 稳定。
- 取消路径（pid 9259，13:03）：`onActivityResult: resultCode=0 data=false` → `capture failed: 用户取消授权 (RESULT_CANCELED)` → `finished: status=failed`，状态文件 `{"status":"failed","detail":"用户取消授权 (RESULT_CANCELED)",…}`；点「读取抓帧结果」→ UI：`HostAgent 状态=failed：用户取消授权 (RESULT_CANCELED)`；进程存活、无 crash；未启动 `CaptureService`。
- UI「读取抓帧结果」成功路径（pid 9432，13:08）：logcat `read_host_capture: 抓帧成功：1080×2220 · PNG 272030 字节 · 非黑像素 2264007（94.4%） · host_frame.png 已落盘`；截图 `78-android-host-result-ui.png` 可见同文案。
- 构建：APK `apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk`（`BUILD SUCCESSFUL`，`classes.dex` + `classes2/3/4.dex`，`lib/x86_64/libsglink_android.so` + `libc++_shared.so`）；`adb install -r` Success。`aapt2 dump xmltree`：`hasCode=true`、`AgentActivity` exported=false、`CaptureService` 存在。
- 宿主：`cargo test -p sglink-android` → **9 passed**（新增 `host_capture_state_summary_is_readable`）；`cargo fmt -p sglink-android -- --check` 通过；`cargo clippy -p sglink-android --all-targets` 仅既有 1 处 `redundant_locals`（`lib.rs` 既有的 `dimensions`，非本次代码）。
- 截图：`docs/design/live/76-android-host-consent-s14.png`（AgentActivity 拉起后的系统授权框「Start recording or casting with SgLink?」）、`77-android-host-frame.png`（抓到的帧）、`78-android-host-result-ui.png`（UI 显示成功摘要）、`79-android-host-agent-card.png`（新卡初始态）；`apps/android/screenshots/09-host-frame.png`、`10-host-result-ui.png`。

### 8.4 明确未做 / 限制（WP10e 范围内）

- **只抓一帧**（首次 `acquireLatestImage` 后立即停止投影）；无连续帧、无 `MediaCodec` H.264 硬编、无编码流。
- **无网络**：被控端没有与 `sglink-flow` 会话/推流对接；抓到的帧只落盘在 app 私有目录。
- **无触控注入**：没有 `AccessibilityService` 声明与 `dispatchGesture`；无障碍查询仍是只读探测（旧结论不变）。
- **无前台常驻**：`CaptureService` 只在抓帧期间存活（约 1–2 秒）后 `stopSelf`；不是被控端会话常驻服务。
- **无通知权限申请**：`POST_NOTIFICATIONS` 已声明但未运行时请求（不影响前台服务与抓帧）。
- **仅 x86_64 模拟器 API 34 实测**；arm64 真机、厂商 ROM（ColorOS/小米/HarmonyOS 等 FGS 与 MediaProjection 策略差异）未验证。
- 调试期用 `adb shell input tap` 点授权框「Start now」/「Cancel」；未改系统设置。期间观察到模拟器上另一进程（pid 8965，非本 agent 发起）曾 `force-stop com.sglink.android` 一次（12:58，恰在测试窗口内）——与代码无关，之后用干净进程复跑通过；若并行有别的脚本在动模拟器，复测时需避开。
- 控制端 L3 e2e 本次**未复跑**（只保证 App 启动不崩、连接页正常、单元测试通过）。

### 8.5 下一步（被控端产品化）

1. **连续采集 + 编码**：`AgentActivity`/`CaptureService` 改成常驻前台服务（`mediaProjection`），`VirtualDisplay` 的 Surface 换成 `MediaCodec.createInputSurface()`（`video/avc`），从 `ImageReader` 抓帧切换到编码输出 `MediaFormat`（SPS/PPS + 帧）——可参考旧 `apps/android-shell` 的 `ScreenCaptureService` 骨架。
2. **网络对接**：Rust 侧把被控端接入 `sglink-flow`（被控端用 `FlowClient::connect_peer` / `accept_incoming` 一侧等待，控制端是 `connect_peer_as_offerer`，见 `packages/core/sglink-flow/src/flow.rs` 模块注释），把 H.264 帧按 `sglink-stream` 的 Host 会话发给控制端；状态经 `host_capture.json` 之外的通道（或 JNI 回调）通知 Rust。
3. **输入注入**：Java `AccessibilityService`（Manifest `BIND_ACCESSIBILITY_SERVICE` + `canPerformGestures`）→ `dispatchGesture`；Rust 收 `InputEvent::{Tap,Swipe,Key}` 后转发（需处理受限制设置与各 ROM 差异）。
4. **UI**：连接页可加「本机被控开关」；失败/取消状态回显已具备（`host-agent-status`）。
5. arm64 真机与多 ROM 验证；如需「多帧/连续」时 `ImageReader` 行拷贝要按 `rowStride` 逐帧处理并可复用 Bitmap/ByteBuffer。

### 8.6 复现（WP10e）

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME="$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home"
ADB="adb -s emulator-5554"

./scripts/android-host-probe.sh       # javac 检查 HostProbe+AgentActivity+CaptureService；探针 DEX 只含 HostProbe
./scripts/build-android-rust.sh       # 交叉编译 libsglink_android.so + Gradle（classes.dex 含 AgentActivity/CaptureService）
$ADB install -r apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk
$ADB shell am start -n com.sglink.android/android.app.NativeActivity
# 连接页「被控端 HostAgent」卡点「抓一帧（被控）」→ 系统框点「Start now」→ 点「读取抓帧结果」
$ADB logcat -d -s SgLinkHostProbe SgLinkHostAgent
$ADB shell run-as com.sglink.android cat files/host_capture.json
$ADB exec-out run-as com.sglink.android cat files/host_frame.png > /tmp/android-host-frame.png
```

坐标备注（本机 Pixel_3a_API_34，1080×2220）：「抓一帧（被控）」≈ (310, 2010)、「读取抓帧结果」≈ (770, 2010)；授权框「Start now」≈ (843, 1434)、「Cancel」≈ (215, 1434)。不同 ROM/分辨率需重新定位。

## 9. WP10g（task-58）：连续多帧探针 + MediaCodec H.264 探针（已实测，模拟器 16:38 最终一轮）

> 结论先行：**MediaCodec 走通了**——`VirtualDisplay` 直接输出到 `MediaCodec.createInputSurface()`（`video/avc`，`COLOR_FormatSurface`）→ drain 出真实 H.264 包（1 个 config 33B + 1 个关键帧 50031B + 9 个 P 帧，3s 共 11 帧 / 120746B / 321 kbps）；挂的是模拟器软件编码器 `c2.android.avc.encoder hw=false`。**多帧探针**能连续取帧并统计 fps/耗时，但模拟器上静态页面（连接页无画面变化）`VirtualDisplay` 几乎不产新帧：**尽快模式实测 10 帧只拿到 4 帧（9.87 fps，时间窗 304 ms，4 帧内容相同=静态画面）**，**限速 80ms 模式实测 2–3 帧（1.24 fps，每帧处理 0.86s）**；两者都标 `completion: partial`。没拿到 10/10 —— 瓶颈是模拟器 `VirtualDisplay` 在静态 UI 下的刷新节拍（~850ms 一帧、处理期间再来的 3 张成了同内容突发帧），不是 PNG 处理或 ImageReader 容量。未做编码流→Rust→`sglink-stream` 发送。

### 9.1 改动清单

| 文件 | 改动 |
|---|---|
| `apps/android/host/src/com/sglink/hostprobe/AgentActivity.java` | Intent extras：`frames`(1..120, 默认 1)/`interval_ms`(0..5000, 默认 80)/`save_all`(1=每帧存 `files/host_frames/frame_XX.png`)/`encoder`(`avc`=MediaCodec 探针)/`bitrate`/`fps`/`duration_ms`/`width`/`height`。`ImageReader` maxImages=3 → `acquireLatestImage` 10ms 轮询；每帧 `arrival/acquire/pixels/compress/write/completed`（elapsedRealtime 基准）→ JSON 数组。多帧收尾算 `fps`（帧到达首尾跨度）、`fps_moving`/`moving_frames`（画面有变化）、`duplicate_frames`（相邻 checksum 相同且间隔≥10ms）、`burst_frames`、`checksum`/`png_bytes_per_frame`。单帧（frames=1）与 WP10e 字段完全兼容（`png_bytes`/`non_black`/`row_stride`/…）。**`interval_ms=0` → 异步模式**：acquire 循环只在捕获 HandlerThread 上跑（不碰 PNG），每帧在 3 线程池里做像素统计+PNG；收齐/到点后停投影、release display、close reader、等 PNG 线程结束 → `finishImageSession`。新增 `MediaCodec` 探针（`startCodecCapture`/`drainCodec`/`finishCodecSession`）：默认 1280 长边等比缩放、偶数对齐（1080×2220→622×1280；注：`(int)floor(src*scale)/2*2`，宽 622 非 16 对齐），`KEY_BIT_RATE`/`KEY_FRAME_RATE`/`KEY_I_FRAME_INTERVAL=1`/`KEY_REPEAT_PREVIOUS_FRAME_AFTER`，`video/avc` 失败回退 `video/hevc`，drain 统计 `encoded_frames`/`key_frames`/`config_packets`/`total_bytes`/`key_bytes`/`kbps`/`first_output_ms`/`first_key_ms`/`frames_per_sec`，只写 `host_capture.json` 不写 PNG。 |
| `apps/android/host/src/com/sglink/hostprobe/CaptureService.java` | 先用最小通知 `startForeground(FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)`（5 秒约束），再建通知渠道并用同一 id `notify` 成「正在抓取 N 帧」；Intent extra `frames`。 |
| `apps/android/rust/src/android_host.rs` | 纯函数部分：`json_field` 支持 `.`（fps/avg_rgb）与 `[...]` 数组（duplicate_frames）；新增 `summarize_capture_state` 的 `mode=avc` 与多帧分支（「多帧抓取成功：W×H · n/req 帧（未收齐） · X fps（画面变化 Y fps · S ms）…」「MediaCodec H.264 探针：N 帧 · X fps · R kbps…」）。 |
| `apps/android/rust/src/android_host_jni.rs`（新） | **JNI 与原 `android_host.rs` 的 JNI 部分拆开**：`jni 0.22.4` 只在 Android 目标启用，原文件被拆为「纯函数（宿主测试也编译）+ `#[cfg(target_os = "android")] pub mod jni { include!("android_host_jni.rs") }`」，使 `cargo test -p sglink-android`（非 Android 宿主）也能测摘要纯函数。原 WP10d/10e 函数本体未改；`start_host_capture` 改走 `launch_agent(app, extras, encoder, summary)`：`Intent.putExtra(String,int)` ×N +（可选）`putExtra("encoder","avc")`。新增 `start_host_sequence(app, frames, interval_ms, save_all)`、`start_host_encoder_probe(app, duration_ms)`、`HOST_MAX_FRAMES=120`、`HOST_DEFAULT_INTERVAL_MS=80`。 |
| `apps/android/rust/src/lib.rs` | `mod android_host` 不再整体 `cfg(target_os="android")`（纯函数宿主可测）；`host_capture_summary` 委托 `android_host::summarize_capture_state`；`install_host_probe_handlers` 调 `android_host::jni::*`；新增 `host-sequence-clicked`（10 帧，`interval=0` 尽快/异步 PNG）与 `host-codec-clicked`（`duration_ms=3000`）回调；单测 `host_capture_multi_frame_and_codec_summaries_are_readable`（共 11 个测试）。 |
| `apps/android/rust/ui/main.slint` | HostAgent 卡（高 138）：标题「被控端 HostAgent · 抓 1 / 10 帧 · H.264 探针」，状态文本最多 46px（3 行），按钮行「抓一帧 / 抓 10 帧 / H.264 探针」+ 独立一行「读取抓帧结果」。 |

### 9.2 实测数据（emulator-5554，Pixel_3a_API_34，`x86_64`，APK 2026-12-26 16:31 安装后多轮复测，最终一轮 16:37）

**A. 多帧：10 帧 · 尽快（`interval_ms=0`，异步 PNG）**（pid 13983，16:36:41 授权 → 16:36:57 收尾；另 3 轮同量级：4/10 @9.65、9.77、9.87 fps）
```
SgLinkHostAgent: VirtualDisplay created: 1080x2220 dpi=440 reader=RGBA_8888 maxImages=8 target_frames=10
SgLinkHostAgent: frame 1/10 (async): arrival_ms=115.0 acquire_ms=115.0 pixels_ms=326.0 png=272747B compress_ms=348.0 write_ms=3.0 checksum=-6561058287201780397 dropped>=0 non_black=2264939 avg_rgb=39.1 rowStride=4320 pixelStride=4 path=…/host_frame.png
SgLinkHostAgent: frame 2/10 (async): arrival_ms=215.0 … pixels_ms=58.0 png=272229B compress_ms=339.0 checksum=… (stats=checksum-only) path=(not written)
                      frame 3/10: arrival_ms=319.0 …; frame 4/10: arrival_ms=419.0 …
SgLinkHostAgent: acquire end: got 4/10 frames within 5500ms
SgLinkHostAgent: frame wait timeout after 4/10 frames; finishing with received frames
SgLinkHostAgent: frames finished: frames=4/10 fps=9.87 fps_moving=9.87 span_ms=304.0 duplicates=3 png_first=272747B size=1080x2220
```
`files/host_capture.json`（该轮，关键字段）：`frames=4, requested_frames=10, interval_ms=0, async=true, fps=9.87, fps_moving=9.87, moving_frames=1, span_ms=304.0, frame_arrival_ms=[115,215,319,419], inter_arrival_ms=[0.100,0.104,0.100], pixels_ms=[326,58,85,55], compress_ms=[348,339,341,346], duplicate_frames=[1,2,3], burst_frames=3, completion="partial", png_bytes=272747, non_black=2264939, avg_rgb=39.1, checksum=-6561058287201780397`。
- 解读：4 帧在 304ms 里到达（≈9.9 fps），正是 ImageReader 队列里处理首帧（~680ms）期间 display 新画的 3 张（**同一静态连接页 → checksum 全同、PNG 只差状态栏时钟几像素**）。之后 3.4s 内 display 不再产帧（看门狗在 `acquireEndMs` 处收尾）。**`fps` 是「到达到达间隔」的队列突发速率，不是屏幕真实刷新率**；对真实屏幕（有动画/滑动）应接近模拟器 display 刷新节拍。
- **未收齐是已知限制**：静态模拟器页面做不到 10/10；`completion=partial` 如实标注，UI 摘要显示「4/10 帧（未收齐）」。

**B. 多帧：10 帧 · 限速 80ms（逐帧同步 PNG，兼容 WP10e 行为）**：pid 13464，`frames/10: fps=1.24`（2/10 帧，span 809ms；单帧像素 127–408ms + PNG 压缩 309–421ms + 写盘 0–3ms ≈ 0.86s/帧）。其它轮（修复 JSON/节拍 bug 后）：2/10 @1.24–3.89 fps。说明 80ms 目标间隔小于单帧处理成本，实测受单帧处理限制。

**C. MediaCodec H.264 探针（`encoder=avc`，`duration_ms=3000`，`bitrate=4000000`，`fps=30`）**——pid 13268，16:19:38 拉起、42.8 建好：
```
SgLinkHostAgent: VirtualDisplay created (MediaCodec input surface): 622x1280 dpi=440 mime=video/avc codec=c2.android.avc.encoder hw=false color=COLOR_FormatSurface bitrate=4000000 fps=30 duration_ms=3000
SgLinkHostAgent: codec output format changed: {max-bitrate=4000000, crop-right=621, level=4096, mime=video/avc, profile=65536, bitrate=4000000, intra-refresh-period=0, color-standard=1, csd-1=…[10], color-transfer=3, crop-bottom=1279, width=622, color-range=2, frame-rate=30, height=1280, csd-0=…}
SgLinkHostAgent: codec sample #1: mime=video/avc bytes=33 pts_us=… flags(key=false,config=true) at_ms=192
SgLinkHostAgent: codec sample #2: mime=video/avc bytes=50031 pts_us=… flags(key=true,config=false) at_ms=196
SgLinkHostAgent: codec sample #3..: 416, 222, 692, 877, 9817, 24026, 371, 28538 … (P 帧，at_ms 200,230,266,301,335,374,405,443)
SgLinkHostAgent: {"status":"ok","mode":"avc","encoder":"video/avc","codec":"c2.android.avc.encoder hw=false","width":622,"height":1280,"target_bitrate":4000000,"target_fps":30,"duration_ms":3000,"elapsed_ms":3009,"encoded_frames":11,"key_frames":1,"config_packets":1,"total_bytes":120746,"key_bytes":50031,"kbps":321.0,"first_output_ms":192,"first_key_ms":196,"frames_per_sec":3.66,…}
```
- 读法：边长比 `622×1280`（非 16 对齐，crop-right=621）；SPS/PPS（csd-0/csd-1）在 `OUTPUT_FORMAT_CHANGED` + 一个 config buffer；首帧~192ms 出包（4ms 后关键帧 50KB，可见初始画面是真实连接页、不是黑帧）；总码率 321 kbps（目标 4000 kbps 远未打满=桌面/静态页编码）；实际帧率 3.66 fps（30 目标）——这是 **VirtualDisplay 产帧节拍（~850ms 新帧）** 的限制，叠加上 `REPEAT_PREVIOUS_FRAME_AFTER` 的重复帧被编码器省略/合并。
- UI「读取抓帧结果」→ logcat `read_host_capture: MediaCodec H.264 探针：11 帧 · 3.66 fps · 321 kbps · 120746 字节 · 关键帧 1 · 622×1280 @ 4000000 bps · c2.android.avc.encoder`；截图 `83`。
- 同一探针连跑 2 次均成功输出（另一轮见 logcat 16:19:43 附近），未做 720p/1080p 或真机硬编（`hw=true`）验证；`duration_ms` 3000 内 `encoded_frames` 随页面变化 9–11，稳定性待真机复测。

**D. 回归**：`cargo test -p sglink-android` → **11 passed**（新增多帧/MediaCodec 摘要测试）；`cargo fmt -p sglink-android -- --check` 通过；`./scripts/android-host-probe.sh` javac 0 错误；`./scripts/build-android-rust.sh` → BUILD SUCCESSFUL；`adb install -r` Success；旧「抓一帧」路径仍可（另：应用冷启动后连接页可用；本轮未重跑控制端 L3 e2e）。
- 截图：`apps/android/screenshots/11-host-multiframe-result.png`（多帧结果 UI「4/10 帧（未收齐）· 9.87 fps」）、`12-host-codec-result.png`（MediaCodec 探针结果 UI）、`13-host-frame-multiframe.png`（该轮 `files/host_frame.png`，1080×2220 真实连接页）；`docs/design/live/84-android-host-agent-card-s15.png`（新卡初始态，3 按钮 + 读取结果）、`85-android-host-consent-s15.png`（10 帧流程系统授权框）、`86-android-host-multiframe-result.png`、`87-android-host-codec-result.png`。
- 注：`docs/design/live/84–87`（Android 被控 S15）；`80–83` 为 UI 屏幕墙截图。

### 9.3 调试踩坑（供后续复用）
1. **模拟器 Handler 长延迟过冲/倍率**：`postDelayed(20ms)` 实测 ~75ms；按绝对目标 `postDelayed(wait)` 80ms 目标醒在 ~800ms 后。→ 节流改为 10ms 粒度短轮询；尽快模式改为 `postDelayed(…, 0)`。
2. **ImageReader 队列 ≠ 帧间隔**：PNG 处理 ~350ms 期间 display 继续写满 `maxImages` 槽；下一张 acquire 立刻可得（间隔 0.1ms），是队列突发而非帧率。`acquireLatestImage` 会把队列里的中间帧丢掉；`maxImages=8` 时先后看到「只拿 2 张」「4 张全同 checksum」。→ 单列 `burst_frames`，`duplicate_frames` 只计间隔≥10ms 的同 checksum 相邻帧。
3. **Image.getTimestamp() 不是 elapsedRealtime 基准**（实测相对 session 起点为负几秒）：统一用 elapsedRealtime 记时；Image 自带时间戳只用于诊断。
4. **`MediaProjection` 的 `VirtualDisplay` 在静态页面上 ~850ms 才产一帧**（尝试过每 70ms 注入 `KEYCODE_VOLUME_MUTE`、overlay 小点，未提速且静音键会改系统音量状态），最终不改系统状态、接收该限制。
5. 异步模式里 `frameIndex++` 先于工作线程 `processFrame`（工作线程读 `frameIndex-1` 会错位/空列表）→ 显式传 `ordinal`；finish 时把 `frameArrivalMs` 按 `arrivalUsList` 重排。
6. 模拟器前台服务的时间窗：`startForeground` 用最小通知先满足 5s 约束，再更新通知文案。

### 9.4 下一步（被控端产品化，按收益排序）
1. **真机验证硬编**：ARM 真机上 `MediaCodec INFO` `hw=true`（如 qcom/MTK/Exynos AVC 编码器），验证 622×1280→1280×720/1080p、H.264 Annex-B 输出（关键帧+SPS/PPS 缓存），码率/帧率/延迟；接入现有 `packages/core/sglink-media` 的解码验证互通。
2. **编码输出 → Rust**：JNI 回调/共享环形缓冲（或 JNI 读 Java 队列）；Rust 用 `sglink-flow` 被控端会话 + `sglink-stream` Host 会话发给控制端；替代当前「`host_capture.json` 文件交换」。
3. **帧率驱动**：真机屏幕有变化时，`ImageReader`/编码器自然达 30fps；如需静态屏也 30fps，可在 VDisplay 上叠加无害画面变化或用编码器的 `KEY_REPEAT_PREVIOUS_FRAME_AFTER`（已设，模拟器上实测未补齐）——待真机。
4. **对齐/颜色**：把编码尺寸向下对齐到 16（622→608/1280→1280）并配置 `KEY_COLOR_FORMAT=COLOR_FormatSurface` + crop；H.264 profile/level 适配控制端解码器（openh264 软解对 4:2:0 8bit level 4.0 兼容）。
5. 无障碍注入（`dispatchGesture`）与前台服务常驻仍未做（同 WP10e §8.4）。

## 10. WP10h（task-59）：编码码流落盘 → 宿主 OpenH264 解码验证（已实测，模拟器 19:22 一轮）

> 结论先行：**「采集 → 编码 → 可解码」闭环打通**。MediaCodec 探针新增 `save_stream=1`，把每个输出缓冲按 Annex-B（4 字节起始码）追加写入 `files/host_encoded.h264`（SPS/PPS 先于 IDR）。3s 探针落盘 **121579 B / 15 NAL / 11 帧**（`622×1280`，`c2.android.avc.encoder hw=false`，Constrained Baseline + Level 4.0）；`adb exec-out run-as … cat` 取回宿主后，新增 example `decode_h264_file` 用 `sglink-media::VideoDecoder`（OpenH264）**解出 11 帧、尺寸 622×1280、首帧非黑 94.42%，OpenH264 0 报错**。码流里 SPS/PPS 出现 2 次（`output format` 的 `csd-0/csd-1` + 编码器 config 包各一份），解码器容忍重复参数集。

### 10.1 改动清单

| 文件 | 改动 |
|---|---|
| `apps/android/host/src/com/sglink/hostprobe/AgentActivity.java` | 新增 Intent extra `save_stream`（1=落盘）；编码模式在 `codec.start()` 前创建/截断 `filesDir/host_encoded.h264`。`INFO_OUTPUT_FORMAT_CHANGED` 时先写 `csd-0`/`csd-1`（保证 SPS/PPS 位于码流开头，且只在还没有 SPS 时写一次），随后 drain 的每个输出缓冲调 `appendEncodedPacket`：以起始码开头则原样写入，否则按 AVCC（4 字节大端长度前缀）逐 NAL 转 `00 00 00 01` + NAL。扫描起始码统计 `nal_count` 与 SPS(7)/PPS(8)（`has_sps_pps`）。`finishCodecSession` 先 `closeStream()` 再写 JSON：新增 `encoded_path`/`encoded_bytes`/`nal_count`/`has_sps_pps`（未开保存时 path 为空、字节/NAL 为 0；`encoded_frames` WP10g 已有）。`finishWith` 兜底关闭文件。 |
| `apps/android/rust/src/android_host_jni.rs` | `start_host_encoder_probe(app, duration_ms, save_stream: bool)`：多带一个 `putExtra("save_stream", 0/1)`；日志摘要加 `save_stream=`。 |
| `apps/android/rust/src/android_host.rs` | `mode=avc` 摘要追加码流段：`码流 118.7 KB / 15 NAL / 11 帧 / SPS+PPS`（`encoded_bytes=0` 时不追加；`has_sps_pps=0` 显示「缺 SPS/PPS」）。 |
| `apps/android/rust/src/lib.rs` | `host-codec-clicked` 改传 `CODEC_SAVE_STREAM=true`，状态文案说明「保存 Annex-B 码流」；单测 `host_capture_multi_frame_and_codec_summaries_are_readable` 增码流断言（含 `encoded_bytes=0` 不出码流段）。 |
| `apps/android/rust/ui/main.slint` | HostAgent 卡标题 → 「被控端 HostAgent · 抓 1 / 10 帧 · H.264 探针（存码流）」（按钮布局不变）。 |
| `packages/core/sglink-media/examples/decode_h264_file.rs`（新） | 读 `.h264` Annex-B → 按 `00 00 01` 切 NAL（统计 SPS/PPS/IDR/非 IDR 切片）→ 非 VCL 参数集先喂 `VideoDecoder`、再逐 VCL NAL `decode` → 打印字节数/NAL 数/解码帧数/尺寸/首帧非黑比例/平均 Y/Y checksum；`--file`/`--max-frames`/`--dump-pgm`（首帧 Y 平面写 P5 PGM，便于肉眼确认非黑帧）。退出码 0=至少解出一帧。 |

### 10.2 实测数据（emulator-5554，Pixel_3a_API_34，x86_64；APK 19:21 构建安装，19:22:26 一轮）

**A. 被控端（logcat `SgLinkHostAgent`，pid 14721）**
```
onCreate: AgentActivity (transparent) pid=14721 frames=1 interval_ms=80 save_all=false encoder=avc save_stream=true
码流保存已开启: /data/user/0/com.sglink.android/files/host_encoded.h264
VirtualDisplay created (MediaCodec input surface): 622x1280 dpi=440 mime=video/avc codec=c2.android.avc.encoder hw=false color=COLOR_FormatSurface bitrate=4000000 fps=30 duration_ms=3000
codec output format changed: {max-bitrate=4000000, crop-right=621, level=4096, profile=65536, csd-0=[pos=0 lim=23 cap=23], csd-1=[pos=0 lim=10 cap=10], width=622, height=1280, frame-rate=30, …}
codec sample #1: bytes=33 flags(key=false,config=true) at_ms=228
codec sample #2: bytes=53004 flags(key=true,config=false) at_ms=251
codec sample #3..#10: 359, 218, 703, 868, 10297, 25298, 65, 1012 …（P 帧）
{"status":"ok","mode":"avc","encoder":"video/avc","codec":"c2.android.avc.encoder hw=false","width":622,"height":1280,"target_bitrate":4000000,"target_fps":30,"duration_ms":3000,"elapsed_ms":3007,"encoded_frames":11,"key_frames":1,"config_packets":1,"total_bytes":121546,"key_bytes":53004,"kbps":323.4,"first_output_ms":228,"first_key_ms":251,"frames_per_sec":3.66,"encoded_path":"/data/user/0/com.sglink.android/files/host_encoded.h264","encoded_bytes":121579,"nal_count":15,"has_sps_pps":1,…}
```
- `encoded_bytes(121579) = total_bytes(121546) + 33`：多出的 33 B 正是 `csd-0`(23B) + `csd-1`(10B) 两个参数集（start code 已在原始 csd 里）。`nal_count=15 = csd 2 + config 包 2（SPS+PPS，33B）+ 11 帧各 1`。
- `profile=65536`（`AVCProfileConstrainedBaseline`）、`level=4096`（`AVCLevel4`）；尺寸 622×1280，宽 622 非 16 对齐（`crop-right=621`）。

**B. 取回宿主 + 解码（`packages/core/sglink-media/examples/decode_h264_file.rs`）**
```bash
adb exec-out run-as com.sglink.android cat files/host_encoded.h264 > /tmp/android-host-encoded.h264   # 121579 B，sha256 e291b0e8…c577
cargo run -p sglink-media --example decode_h264_file -- --file /tmp/android-host-encoded.h264
```
```
文件: /tmp/android-host-encoded.h264
字节数: 121579
NAL 数: 15（SPS 2 / PPS 2 / IDR 1 / 非IDR切片 10 / SEI 0 / AUD 0）
参数集: SPS=有 PPS=有 · 首个 VCL 前已有 SPS/PPS（首个 SPS 偏移 1 B）
首个 VCL NAL: #4（0 起）
解码帧数: 11
尺寸: 622×1280 · 首帧非黑 751727 px（94.42%，Y>24）· 平均 Y=47.1 · Y checksum=-7022883455520802585
末帧: 622×1280 · 非黑 94.42% · 平均 Y=47.0 · 总亮度采样 751720
```
- **OpenH264 0 报错**：11 个 VCL 全部解出，首帧就是真实 SgLink 连接页（`--dump-pgm` 转 PNG 目视确认，非黑比例 94.42% 与 WP10e 抓帧的 RGBA 非黑 94.4% 一致）；尺寸与 `width/height` 一致，无 crop 偏差 → profile/level/尺寸/参数集均兼容（Constrained Baseline L4.0 是 OpenH264 软解最稳的档）。
- 两个 SPS/PPS 重复不影响解码（H.264 允许参数集重复；OpenH264 以最新参数集为准）。若后续要省字节，可在 `writeCsdFromFormat` 后把 config 包里的参数集跳过（需解析 NAL 类型，本轮保留冗余换取「码流开头一定有参数集」的确定性）。

**C. UI 摘要（「读取抓帧结果」）**
```
MediaCodec H.264 探针：11 帧 · 3.66 fps · 323 kbps · 121546 字节 · 关键帧 1 · 622×1280 @ 4000000 bps · c2.android.avc.encoder · 码流 118.7 KB / 15 NAL / 11 帧 / SPS+PPS
```

**D. 截图**：`docs/design/live/88-android-host-encoded-result.png`（结果 UI 含码流摘要）、`89-android-host-encoded-first-frame.png`（解出的首帧 Y 平面灰度图，622×1280，可见 SgLink 连接页）；`apps/android/screenshots/14-host-encoded-result.png`、`15-host-encoded-first-frame.png`。

### 10.3 复现命令
```bash
./scripts/android-host-probe.sh                     # javac 检查 AgentActivity（0 错）+ 探针 DEX
./scripts/build-android-rust.sh                     # .so + gradle assembleDebug → BUILD SUCCESSFUL
adb install -r apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk
adb shell am start -n com.sglink.android/android.app.NativeActivity
# 点「H.264 探针」（1080×2220 上约 (841,1981)）→ 系统授权框「Start now」约 (825,1386) → 等 ~9s
adb shell input tap 540 2065                        # 「读取抓帧结果」，日志可见码流摘要
adb exec-out run-as com.sglink.android cat files/host_encoded.h264 > /tmp/android-host-encoded.h264
cargo run -p sglink-media --example decode_h264_file -- --file /tmp/android-host-encoded.h264 --dump-pgm /tmp/first.pgm
```
回归：`cargo test -p sglink-android` 11 passed；`cargo test -p sglink-media` 全绿；`./scripts/android-host-probe.sh` 0 错；`./scripts/build-android-rust.sh` BUILD SUCCESSFUL；`cargo fmt`/`cargo clippy`（android、media）干净（见下）。

### 10.4 踩坑
1. **编码器输出是 Annex-B 还是 AVCC 没有保证**：本机模拟器 `c2.android.avc.encoder` 的帧包是 Annex-B、`csd-0/csd-1` 也是 Annex-B；但厂商编码器可能给 AVCC（长度前缀）。因此 `toAnnexB()` 两种都接受：首字节是 `00 00 01`/`00 00 00 01` 原样写，否则按 4 字节大端长度切 NAL 逐个加起始码；非法包（长度越界）跳过并打日志，不写坏文件。
2. **SPS/PPS 有两个来源**：`MediaFormat` 的 `csd-0/csd-1` 与 `BUFFER_FLAG_CODEC_CONFIG` 的 config 包内容重复。若只写后者，解码器必须等 config 包才拿到参数集（且 `INFO_OUTPUT_FORMAT_CHANGED` 先于首包，顺序上没问题，但有的实现首个 config 包可能被吞）；本轮在 format 变化时先写 csd，再做 config 包原样写入 → 码流开头必有参数集，代价是 SPS/PPS 各 2 份（33 B，可忽略）。
3. **`encoded_bytes` 与 `total_bytes` 不等**：`total_bytes` 只统计 drain 到的编码包，`encoded_bytes` 还含额外写入的 csd（+33 B）。两者都在 JSON 里明确列出，避免误读。
4. **`adb exec-out run-as … cat` 比 `adb pull /data/...` 可靠**（debug 包 `run-as` 可用，无需 root）；取回后先比字节数/`shasum`，再解码。
5. **OpenH264 对 622 宽（非 16 对齐）也可解**：解码尺寸就是 SPS 里的 622×1280，无 crop 需求；若接 WebRTC/SDK 解码器（要求 16 对齐）再改编码尺寸。

### 10.5 下一步
1. **编码帧 → Rust（脱离文件交换）**：Java 侧把每个 output buffer 交给 JNI 回调（或写共享环形缓冲），Rust 收到 Annex-B 后直接 `VideoDecoder` 自检并交给 `sglink-flow` 被控端会话 + `sglink-stream` Host 会话发给控制端；`host_encoded.h264` 只保留为调试落盘开关。
2. **真机硬编**（`hw=true`）验证 profile/level、16 对齐、码率/延迟；模拟器软编 3.66 fps 是 `VirtualDisplay` 静态页产帧节拍限制，不是编码瓶颈。
3. 把 `nal_count`/`has_sps_pps` 之外的编码质量指标（首帧到达延迟、关键帧间隔、每帧字节分布）接到 QoS；码流落盘做成调试开关（避免常驻写盘）。
4. 控制端解码路径复用同一 example 的 NAL 切分/解码逻辑（`sglink-media` 内可抽 `AnnexBReader`），统一宿主/Android 两端的码流校验。
