<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# 调研：Android 音频（sglink-audio / cpal 0.18.2 可行性）

> 日期：2026-12-26 · 状态：**只做交叉编译可行性验证，未改 cpal、未改 sglink-audio 代码**。
> 相关：[sglink-audio README](../../packages/core/sglink-audio/README.md)、
> [Android Rust 方案](调研-Android-Rust方案.md)、[Android 被控端](调研-Android被控端.md)。

## 1. 结论（TL;DR）

1. **`cpal 0.18.2` 有 Android 后端，而且是 AAudio**（不是 OpenSL ES / Renderscript / Oboe）。
   源码 `src/host/mod.rs` 对 `cfg(target_os = "android")` 挂 `aaudio` 模块；依赖 `ndk 0.9`
   （features `audio` + `api-level-26`）、`jni 0.22`、`ndk-context 0.1`、`libc`、`num-traits`
   （`realtime` feature 下的 `audio_thread_priority 0.35` 为可选延迟）。AAudio 需要 **Android 8.0（API 26）**。
2. **`cargo check -p sglink-audio --target x86_64-linux-android` 通过**（`Finished dev profile ... in 1m 13s`，
   0 error / 0 warning）。`cpal 0.18.2` + `opus 0.4.0`（bundled libopus，CMake + NDK clang）+ `ndk 0.9` +
   `jni 0.22` 全部在 NDK r30（30.0.16248370，API 26）下编译成功。**不是「cpal 不支持 Android」**。
3. **但今天还不能在 App 里出声**：App 还没集成 `sglink-audio`（`apps/android/rust/Cargo.toml` 未依赖它），
   没有 `RECORD_AUDIO` 权限 / 运行时授权流程，也没有音频线程与音频 UI；本机只做了 `cargo check`
   （交叉编译静态类型检查），**没有把 `libsglink_audio` 打进 APK、没在模拟器/真机上 `dlopen` 或跑过流**。
   运行时是否真正可用（AAudio 在模拟器的输入/输出设备枚举、麦克风权限弹窗、回声消除）**全部未验证**。
4. 下一步：**优先复用 `cpal 0.18.2` 的 AAudio 后端**（已能在 NDK 下编译，零新依赖），而不是急着换
   `oboe` / `aaudio` crate；若之后遇到延迟或厂商 ROM 的 AAudio 兼容问题，再评估 Oboe（Google 推荐的 AAudio
   C++ 封装，需 C++ 构建）或 `aaudio-rs` / `oboe-rs` 等 Rust 绑定（未实测）。

## 2. 验证命令与结果

环境：NDK r30（`$HOME/Library/Android/sdk/ndk/30.0.16248370`），API 26，Rust 1.100.1，
`CARGO_HOME=/tmp/cargo-home`。

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
export ANDROID_NDK_HOME=$HOME/Library/Android/sdk/ndk/30.0.16248370
NDK=$ANDROID_NDK_HOME
TC="$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin"
CLANG=x86_64-linux-android26-clang
export CC_x86_64_linux_android="$TC/$CLANG"  CXX_x86_64_linux_android="$TC/${CLANG}++"
export AR_x86_64_linux_android="$TC/llvm-ar"  RANLIB_x86_64_linux_android="$TC/llvm-ranlib"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$TC/$CLANG"
cargo check -p sglink-audio --target x86_64-linux-android
```

输出（节选）：

```text
   Compiling cpal v0.18.2
   Compiling dasp_sample v0.11.0
   Compiling ndk-context v0.1.1
   Compiling opusic-sys v0.7.9
   Compiling ndk-sys v0.6.0+11769913
   Compiling ndk v0.9.0
   Compiling jni v0.22.4
   Compiling opus v0.4.0
    Checking sglink-audio v0.1.0 (/Volumes/HDD_1T/WorkSpace/my/sglink/packages/core/sglink-audio)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1m 13s
```

（完整日志见本轮执行记录 `/tmp/audio-check/check.log`；`packages/core/sglink-audio` 源码与 `Cargo.toml` 未改。）

## 3. cpal 0.18.2 Android 后端细节（源码阅读）

- `src/host/mod.rs`：`#[cfg(target_os = "android")] pub(crate) mod aaudio;`；Linux 的 ALSA、macOS 的 CoreAudio、
  Windows 的 WASAPI 都不在 Android 上编译。
- `src/host/aaudio/mod.rs`：把 `ndk::audio::aaudio` 包成 cpal 的 `Host / Device / Stream`；数据回调在 AAudio
  专用线程上触发（文档注释：AAudio 回调线程不访问 Stream 的锁）；错误回调上报 `Xrun` 等；
  `realtime` feature 打开时在回调里用 `audio_thread_priority` 尝试提优先级。
- `Cargo.toml` 的 Android 依赖：`jni 0.22`、`libc`、`ndk 0.9 (audio, api-level-26)`、`ndk-context 0.1`、
  `num-traits`、`num-derive`；`audio_thread_priority 0.35` 仅在 `realtime` 下。
- 不是 Oboe：cpal 直接调 AAudio C API，所以不需要拉 Oboe C++ 源码 / CMake 工程。

## 4. 已知风险 / 待验证（要在真机上逐项确认）

| 项 | 现状 | 说明 |
|---|---|---|
| APK 链接 / 打包 | **未验证** | 本 crate 是独立 `cargo check`；尚未把 `sglink-audio` 加进 `apps/android/rust` 的 `cdylib` 依赖，也没有 ARM64 交叉检查。 |
| 设备枚举 / 打开流 | **未验证** | cpal 的 AAudio host 需要 `ndk-context` 里的 `JavaVM`（Android 入口已初始化）；模拟器可能没有真实麦克风/扬声器或只给静音。 |
| `RECORD_AUDIO` 权限 | **未实现** | 采集要 `RECORD_AUDIO` 运行时授权；App 目前是 `NativeActivity`，Manifest 里没声明该权限，也没有 `requestPermissions` 流程（android-host 的任务里已看到 `onActivityResult` 缺失的同类问题）。 |
| 音频线程 / 集成 | **未实现** | 现有 `MicCapture` / `SpeakerPlayback` / `Opus` 管线是桌面同步/通道模型；Android 要单独起线程驱动，并避免在 UI 线程建流。 |
| 回放路由 / 外放 | **未验证** | 默认可能走听筒 / 媒体流；需要 `AudioManager` 设置 `USAGE_MEDIA` / `setSpeakerphoneOn` 等（cpal 不暴露流类型）。 |
| 回声消除 | **未验证** | `webrtc-audio-processing` 的 `aec` 特性需要 meson/ninja，Android 交叉编译成本高；App 里还没启用。 |
| 最低系统版本 | API 26 | AAudio 从 Android 8.0 开始；CPAL 的 ndk 依赖固定 `api-level-26`。 |
| 厂商 ROM | **未验证** | AAudio 在部分低端机的延迟/设备枚举差异；Oboe 内部也有 AAudio fallback 到 OpenSL 的逻辑，cpal 没有。 |

## 5. 可选替代（仅作备选，未引入）

- **Oboe**（Google，Apache-2.0）：C++ 库，封装 AAudio（API 26+）并在旧设备回退 OpenSL ES；需要给 APK 加
  CMake/C++ 构建或预编译 `.a`。等 cpal 的 AAudio 在真机实测出问题再考虑。
- **`oboe` / `oboe-rs` Rust 绑定**、**`aaudio-rs`**：社区 crate，成熟度/维护状态未核实，不推荐现在直接换。
- **Kotlin `AudioRecord` / `AudioTrack` 经 JNI**：能更细控制 `AudioAttributes` 与系统音频，但需要给 NativeActivity
  加 Java 侧代码（当前纯 Rust `.so` + 内存 DEX 的架构会复杂化）。

## 6. 建议的下一步（按优先级）

1. 在真机（arm64-v8a）上写一个最小验证二进制 / 或临时在 App 启动时调 `sglink_audio::enumerate_inputs/outputs`，
   确认 AAudio 枚举与打开流（加 `RECORD_AUDIO` 后）。
2. 给 App 加 `RECORD_AUDIO` 权限与授权请求（`NativeActivity` 可用 `ActivityCompat.requestPermissions` 经 JNI，
   或像 `apps/android/host` 那样新增一个透明 Java Activity 做权限中转）。
3. App 引入 `sglink-audio` 依赖后跑 `./scripts/build-android-rust.sh all`（x86_64 + arm64），确认能链接进 APK。
4. 接通 `MicCapture → AudioPipe(Opus) → 传输 → 播放` 前先解决回声消除（WebRTC APM 交叉编译或先只做单向监听）。
5. 如 AAudio 延迟 / 兼容性不达标，再用 Oboe 做 A/B。

---

## 7. 附：同轮 task-55 Android 连接页 IME 校验修复记录（2026-12-26）

> 与音频同属 android-ime 工作项，记在此处便于追溯；音频部分（§1–§6）结论不变。

### 7.1 现象与复现（修复前，模拟器 emulator-5554，API 34 x86_64，Google 输入法）

- 操作：点「对方设备 ID」输入框 → `adb shell input keyevent 123`（移动到行尾）→ 逐字符 `keyevent 67`
  删除 9 位默认值 `RUSTHOST1` → `adb shell input text ABC234XYZ` → `keyevent 4` 隐藏键盘
  （`dumpsys input_method` 确认 `mInputShown=false`）→ 点「连接」。
- 结果 1（删 9 位后输入 `ABC234XYZ`，8 位）：键盘收起后文本框显示 `ABC234XYZ`，点连接后状态卡详情为
  `对方设备 ID 需为 9 位大写字母 / 数字 [A-Z0-9]，当前为「ABC234XYZ」`。
  说明：**在未构造成合法 9 位值时，修复前 `ui.get_peer_id()` 并没有读到空串**——
  该次 `get_peer_id()` 读到的就是文本框当前内容，校验按 8 位错误值报错，不是 IME 空值问题。
- 结果 2（未先聚焦其他框、刚启动就点输入框并 `input text`，文本框显示 `ABC234RUSTHOST1XYZ`）：点连接后
  状态卡报同一串长文本，`get_peer_id()` 与界面一致。
- 结果 3（在打开键盘期间先 `input text` 再按 `keyevent 4`，时序很快）：偶发出现隐藏键盘会把 Slint
  `preedit` 提交 / 丢弃的竞态，文本框与校验结果出现不一致（修复前未稳定复现为「当前为「」」空值）。
- 结论：**S10/S12 文档里的「当前为「」」空值在本次模拟器复现路径中没有稳定复现**；
  但 Slint 在 Android IME 下 `text <=> root.peer-id` 双向绑定与 `edited`/点击校验之间确实存在时序窗口
  （Slint 1.19 主循环在接收输入法 `CommitComposition` 事件后批量更新 TextInput，Rust 回调在事件循环里跑）。
  修复按「点击那一刻以 TextInput 实时文本为准」做防御式同步，覆盖真机 IME 提交延迟 / `preedit` 提交竞态。

### 7.2 修复（apps/android/rust/ui/main.slint + src/lib.rs，最小改动）

- `main.slint`：新增 4 个 `live-*` 实时镜像属性（`live-server-address` / `live-local-id` /
  `live-peer-id` / `live-code-input`），初始值与各输入框默认值一致；四个 `TextInput` 增加
  `edited => { root.live-xxx = input.text; }`；「连接」按钮 `TouchArea.clicked` 先把 4 个
  `input.text` 再镜像一遍，再调用 `root.connect-clicked()`。
- `src/lib.rs`：新增纯函数 `live_or_bound(live, bound)`（实时镜像非空优先，否则退回双向绑定属性，
  统一 `trim`）；`on_connect_clicked` 改为读 `get_live_*()` 经 `live_or_bound` 取值，校验 / 建连均用此值。
  其余（连接编排、worker、界面布局、host 探针卡片）未动。新增单测
  `live_or_bound_prefers_live_mirror_and_falls_back_to_bound`。
- 未改 `packages/core/sglink-audio`、未改 cpal、未改 `apps/android/host/**`。

### 7.3 验证

- `cargo test -p sglink-android`：**10 passed, 0 failed**（含新单测；另 9 个为原有）。
- `./scripts/build-android-rust.sh`：**exit 0 / BUILD SUCCESSFUL in 9s**，APK
  `apps/android/gradle/build/outputs/apk/debug/sglink-android-debug.apk` 内含新
  `libsglink_android.so`。
- **未做**：最新 APK 装回模拟器后的二次交互复测（lead 要求 5 分钟内收尾；构建成功即止）；
  真机 / 中文输入法 / 剪贴板粘贴路径未验证。`cargo test` 仅验证纯函数，组件级 `on_connect_clicked`
  在无窗口事件循环的宿主测试中无法稳定驱动（已移除未采用的测试脚手架与 dev 依赖）。
