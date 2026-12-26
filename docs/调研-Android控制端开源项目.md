# 调研 · T06 「Android 控制端」开源项目盘点

> 2026-12-23 · 对应 **T06=Android 控制端**（你选了 A：Kotlin + Compose 重写）
> 你问：「帮我看下那个开源项目支持安卓控制的，先整理汇报」→ 本页盘 `desk-gitea-demo` 7 个项目。
> 相关：[技术方案-v4-远程控制.md](技术方案-v4-远程控制.md) §2 · [计划-v4-远程控制.md](计划-v4-远程控制.md) M2

---

## 0. 结论

**支持「Android 当控制端」的项目有 5 个**：**CrossDesk、RustDesk、PiuLink、NectarLink、mxpyrd**；
另 **DD-Remote** 的 controller/android 是「Android 控 Android」（被控端需 shell，我们不采用）。
**LocalSend 不做远程控制**。

| 项目 | Android 控制端？ | 它控制谁 | UI 栈 | 许可 | 对我们的参考价值 |
|---|---|---|---|---|---|
| **CrossDesk** | ✅ **原生 Android 控制端** | Windows/macOS/Linux 桌面 | Java + JNI + MiniRTC（无 WebView） | GPL-3.0-only | ⭐⭐ **交互最全**：原生触控/外接键鼠/悬浮球/游戏模式/按键映射/画中画 |
| **RustDesk** | ✅（Flutter App） | 桌面 & 其它 | Flutter（Dart）+ Rust core（flutter_rust_bridge） | AGPL-3.0 | ⭐⭐ **Rust↔Android** 最成熟；也被控（MediaProjection+无障碍） |
| **NectarLink** | ✅（手机看/控电脑） | 电脑（Win/Linux/mac） | **Kotlin + Compose + UniFFI + Rust core** | core MPL-2.0 / apps GPL-3.0-or-later | ⭐⭐ **栈最像我们**（Compose + Rust FFI + MediaCodec 解码 + 触控/键盘/手柄） |
| **PiuLink** | ✅（纯客户端） | 自己的电脑（Win/mac/Linux） | Android Moonlight 衍生 | piulink-android GPL-3.0（引擎 GPL-3.0；自有组件 NC） | ⭐ 触控/手柄/串流 UI 参考；**无被控** |
| **mxpyrd** | ✅（Flutter） | Windows 电脑 | Flutter（Android）+ Go | GPL-3.0-only | ⭐ 同时支持 Android 被控（0.4.0+）参考 |
| **DD-Remote** | ✅ controller/android | **Android 手机**（Android→Android） | Kotlin + WebView + Go core（gomobile） | Apache-2.0 | ⭐ 只控 Android；被控需 shell → 不用 |
| **LocalSend** | ❌ | — | Flutter | Apache-2.0 | 无远程控制（文件传输，本期不做） |

> 许可：参见 [参考-许可审计-desk-gitea-demo.md](参考-许可审计-desk-gitea-demo.md)。除 PiuLink 自有 PolyForm-NC 外，均可按各自 GPL/AGPL/MPL/Apache 义务参考/复用（我们 AGPL-3.0-or-later 兼容）。

---

## 1. 逐项目证据

### 1.1 CrossDesk —— 原生 Android 控制端（⭐ 交互参考）

- 位置：`desk-gitea-demo/crossdesk/crossdesk/apps/android`（`README.md`）
- 原文：「**原生 Android 控制端**，使用 **Java 界面、JNI 和 MiniRTC**，与桌面端使用相同的信令、ICE、SRTP 和输入协议。**没有 WebView**。支持 Android 8.0（API 26）及以上的 arm64 手机和平板。」
- 功能（README 小节）：原生触控（多指手势）、外接键盘与按键替代（右 Ctrl→Win、Alt+Caps→Alt+Tab）、外接鼠标捕获、游戏模式（WASD 摇杆/按键布局）、悬浮球/悬浮菜单、画中画、主题模式、IP 直连。
- 被控端：`docs/USER_GUIDE.md`：「Windows、macOS、Linux 普通桌面客户端可以发起或接受 IP 直连。Android、iOS 和鸿蒙手机或平板可以**发起**连接。」→ 手机端是控制端。
- 许可：GPL-3.0-only。

**可借鉴**：交互与手势模型、悬浮菜单、外接键鼠/按键映射、游戏模式、`IP:端口` 连接入口。

### 1.2 RustDesk —— Flutter Android（可控 + 可被控）

- 位置：`desk-gitea-demo/rustdesk/rustdesk/flutter/`（Flutter Android 工程）、`libs/scrap/src/android`（采集）、`flutter/android/app/src/main/kotlin/com/carriez/flutter_hbb/`（`InputService.kt`、`FloatingWindowService.kt`、`AudioRecordHandle.kt` 等）。
- 技术：Flutter UI + Rust core（`flutter_rust_bridge`）；Android 被控用 MediaProjection + 无障碍/InputService。
- 许可：AGPL-3.0。
- 特点：Android App 既能控制别人，也能「分享屏幕」被别人控（被控时需系统授权 + 无障碍）。

**可借鉴**：Rust↔Android 的桥接方式、被控端的 MediaProjection/无障碍实现、键鼠注入细节。

### 1.3 NectarLink —— Kotlin/Compose + Rust core（⭐ 栈最像我们）

- 位置：`desk-gitea-demo/nectarlink/nectarlink/android`（`Kotlin + Jetpack Compose (Material 3) + UniFFI`，README）。
- 控制功能证据：`android/app/src/main/kotlin/app/nectarlink/android/ui/remote/`：
  `PcMirrorView.kt`、`PcMirrorDecoder.kt`、`PcMirrorVideoSurface.kt`、`PcMirrorGestures.kt`、`PcMirrorPointerGestures.kt`、`PcMirrorKeysRow.kt`、`GamepadScreen.kt`、`DecoderSession.kt` …
- README：「在手机上看到电脑屏幕，并可用手机操控」「触控板、空射鼠标、键盘、语音输入和演示遥控」。
- 许可：core MPL-2.0；apps GPL-3.0-or-later。

**可借鉴**：Compose 下的 PC 画面显示（视频 Surface）、MediaCodec 解码、触控→鼠标映射、键盘行、手柄；**Rust core ↔ Android 的 UniFFI 绑定**。

### 1.4 PiuLink —— Android 纯客户端（Moonlight 衍生）

- 位置：`desk-gitea-demo/piulink/PiuLink-Community/piulink-android`；`apps/android/README.md`。
- 原文：「PiuLink Android 使用标准 **Moonlight 串流链路**连接自己的电脑，提供局域网发现、手动地址、证书配对、键鼠、触控与手柄。」
- 角色：**纯控制端**（host 仅 Win/mac/Linux）→ 只能控电脑，不能当被控。
- 许可：piulink-android GPL-3.0；自有组件 PolyForm-NC 不能抄。
- 触控/手柄/串流 UI 可参考，但整体是 Moonlight 体系，和我们协议不搭。

### 1.5 mxpyrd —— Flutter Android（可控 + 可被控）

- 位置：`desk-gitea-demo/mxpyrd/mxpyrd_android`（`lib/`、`pubspec.yaml` → Flutter）。
- README（0.4.0，2026-12-03）：「安卓手机也可以**被电脑控制**」「用安卓 / iOS 手机控制装了…的 Windows 电脑」。
- Android 被控：MediaProjection 采集 + MediaCodec H.264 硬编（编不出则 JPEG）+ 无障碍；ID 由服务器分配、8 位随机密码。
- 许可：GPL-3.0-only。
- 可借鉴：安卓被控（MediaProjection + 无障碍）与「ID/密码」显示/复制的完整产品流程；Flutter 栈不采用。

### 1.6 DD-Remote —— controller/android（Android→Android）

- 位置：`desk-gitea-demo/DD-Remote/controller/android`；README：「The Android controller: controlling an **Android device** from another Android phone or tablet. … Go core (`../core/mobile`, gomobile) … same pages show in a WebView」。
- 许可：Apache-2.0。
- 特点：仅控 Android；被控 Android 需要 shell 身份（无线调试/Shizuku/Root）→ 已决定不采用（D03=A）。

### 1.7 LocalSend —— 无远程控制

Flutter/Dart；只做局域网文件互传（下一期互联可能参考）。

---

## 2. 对 SgLink 的建议（T06=A：Kotlin + Compose 重写）

**架构参考优先级：NectarLink（栈） → CrossDesk（交互） → RustDesk（Rust 桥 / 被控实现）**

| 我们 Android 控制端要做的 | 参考谁 | 说明 |
|---|---|---|
| Compose 页面骨架（远程页 / 屏幕墙 / 设备） | NectarLink Android（Compose + Material 3） | 同 D08=B 的栈 |
| Rust core 桥接 | NectarLink（UniFFI）或 RustDesk（flutter_rust_bridge）/ 我们现用 JNI | 现有 `sglink-ffi` 是 C ABI + JNI，可继续；也可评估 UniFFI |
| 解码显示（H.264 → Surface） | NectarLink `PcMirrorDecoder` + `PcMirrorVideoSurface`；RustDesk Android | MediaCodec 硬解 + TextureView/SurfaceView |
| 触控→鼠标/触摸映射 | NectarLink `PcMirrorGestures` / `PcMirrorPointerGestures`；CrossDesk Android「原生触控」 | 单指移动、点按、双指滚轮/右键 |
| 键盘/文本输入 | NectarLink `PcMirrorKeysRow`；CrossDesk Android 外接键盘/按键映射 | 发 `InputEvent::Key/Text`（已有协议） |
| 手势/悬浮球/悬浮菜单 | CrossDesk Android | 后续打磨 |
| 游戏手柄/虚拟摇杆 | NectarLink `GamepadScreen`；CrossDesk 游戏模式 | 可选（不在本期核心） |
| 被控（Android host） | RustDesk Android（MediaProjection/无障碍）；mxpyrd | 我们已有 MediaProjection + 无障碍，可对照完善 |

**不建议照搬**：DD-Remote（Android→Android、需 shell）、PiuLink（Moonlight 串流体系）、Flutter 栈（RustDesk/mxpyrd 的 UI 技术，与我们 D08=B Compose 冲突）。

**结论**：Android 控制端照 **NectarLink（Compose + Rust core + MediaCodec 解码）** 的架构 + **CrossDesk Android** 的交互功能做；这两家的许可都允许参考/复用（GPL/MPL → 我们 AGPL 兼容，保留声明）。
