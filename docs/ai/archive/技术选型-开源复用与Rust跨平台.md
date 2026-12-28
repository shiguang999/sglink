# 技术选型：开源复用 + Rust 跨平台

> 2026-12-21 · 回答你的两个问题：
> 1. **「尽量不自研、都用开源项目」——参考项目都用什么框架？哪些能直接抄？**
> 2. **我们用 Rust 开发 —— Rust 是全平台的吗？Windows / macOS / Android / Linux 都能用吗？**
>
> 相关：[产品设计-v3.md](../产品设计-v3.md)（§0 决策、§6 技术方案）· [参考-DD-Remote-功能分析.md](../参考-DD-Remote-功能分析.md) · [参考项目.md](../参考项目.md)

---

## 0. 先给结论

1. **参考项目没有统一框架**，大致四条路线：
   - **Rust 核心 + Flutter UI** → RustDesk
   - **C++ + Slint** → CrossDesk
   - **Rust 核心 + 原生 UI**（cxx-qt / Kotlin Compose）→ NectarLink
   - **Go core + 一套 Web UI + 各平台 WebView 壳** → DD-Remote
   - 其它：PiuLink（.NET WPF + Rust 引擎）、LocalSend（Flutter）、KDE Connect（C++/Qt + Kotlin）、mxpyrd（Go/Wails + Flutter）
2. **Rust 本身是全平台的**：Windows / macOS / Linux / Android / iOS 都有官方编译目标（Web 可编 wasm）。我们**已经**用 Rust 跑通了 Windows（打包 `SgLink.exe`）、Linux（容器构建）、Android（`.so` + APK，经 JNI）。
   **但「语言跨平台」≠「UI 框架跨平台」**，也 ≠「系统能力写一次」；采集 / 注入 / 权限 / 打包 / 签名仍要按平台处理。
3. **「尽量不自研」可行**：最值得直接抄的是 **DD-Remote（Apache-2.0）** 的 Android 被控引擎 + Web 控制端；桌面采集/注入可借 RustDesk 的 `libs/scrap`/`enigo`（AGPL）；P2P 隧道借 PiuLink 的 Rust tunnel（GPL-3.0）；互联协议借 NectarLink core（MPL-2.0）；文件传输借 LocalSend（Apache-2.0）。
   我们仓库是 **AGPL-3.0-or-later**，以上许可证全部兼容；**唯一不能碰**的是 PiuLink 自有组件的 **PolyForm Noncommercial**（禁商用）。
4. **一个要提醒你的点**：你选了 D06=A（Slint 桌面）+ D08=B（Kotlin+Compose Android）+ D26=B（Web）→ 等于 **3 套 UI**。
   如果「尽量不自研」也包括 UI，那可以改走「一套 UI 给所有端」的路线（Flutter / Compose Multiplatform / Web+WebView）。见 §4。

---

## 1. 参考项目技术栈对照（据 demo 源码）

| 项目（版本） | UI / 前端 | 核心 / 传输 | 平台 | 许可证 | demo 证据 |
|---|---|---|---|---|---|
| **RustDesk** 1.5.3 | **Flutter**（Dart；143 个 `.dart`） | **Rust**（343 个 `.rs`）：`libs/scrap` 采集、`libs/enigo` 注入、`hwcodec` 硬编；`hbbs`/`hbbr` 信令+中继（Rust） | Win / macOS / Linux / Android / iOS | **AGPL-3.0**（官方 `LICENCE`） | `demo/rustdesk/rustdesk/{flutter,libs}`、`demo/rustdesk/rustdesk-server` |
| **CrossDesk** v1.7.8 | **C++17 + Slint**（桌面）+ Java Android + ArkTS 鸿蒙 + iOS + Web JS | **MiniRTC**（WebRTC/ICE/SRTP/TURN，C++）；`crossdesk-server`（WSS + coturn + SQLite） | Win / mac / Linux / Android / iOS / 鸿蒙 / Web / CLI | 客户端 **GPL-3.0-only**；server / web / MiniRTC **LGPL-3.0** | `demo/crossdesk`；**我们仓库 `client/`、`apps/web/`、`services/server/` 就是它的派生** |
| **DD-Remote** 0.3.2 | Android：**Kotlin + Jetpack Compose**；控制端：**一套 Web UI（`app.js` 4359 行）+ Go core（5439 行）+ 五端 WebView 壳**（Swift / C# / C / Kotlin / Swift） | **WebRTC DataChannel**（`org.webrtc`）；内嵌 **Tailscale**（Go `tsnet`）；**mDNS**；MediaCodec H.264；App 引擎为 Java | Android 被控（13+）；控制端 macOS / Win / Linux / Android / iOS | **Apache-2.0** | `demo/DD-Remote/{host/android,controller/core,controller/web,host/android/tsnet}` |
| **PiuLink** | **.NET 8 WPF**（Windows 前端） | **Rust 引擎**（quinn QUIC + ICE）；Go rendezvous | Win / Linux / Android / iOS / 鸿蒙 / mac | 自有组件 **PolyForm-NC 1.0.0**（禁商用）；Rust 引擎 **GPL-3.0** | `demo/piulink/PiuLink-Community/engines/rust`、`services/rendezvous` |
| **NectarLink** v0.1.7 | **Rust core**（iroh QUIC）；桌面 **cxx-qt**；Android **Kotlin/Compose** | iroh QUIC、配对 / SAS、能力协商 | Win / Linux / mac(预览) / Android | core **MPL-2.0**；apps **GPL-3.0-or-later** | `demo/nectarlink/nectarlink` |
| **LocalSend** | **Flutter (Dart)**，全平台 | HTTP/HTTPS 局域网传输 | Win / mac / Linux / Android / iOS | **Apache-2.0** | `demo/localsend` |
| **KDE Connect** | 桌面 **C++/Qt**；Android **Kotlin** | 自有 TCP/UDP 协议 + 插件（通知 / 剪贴板 / 文件 / 电量） | Linux/KDE、Windows、Android、macOS | 混合（GPL-2.0+ 等） | `demo/kdeconnect-kde`、`demo/kdeconnect-android` |
| **mxpyrd** 2.1.0 | Go + **Wails/WebView2**、Flutter、Kotlin | Go server | Win / mac / Android | GPL-3.0 | `demo/mxpyrd` |

> 哪些**像我们**：我们的形态 = 自研 Rust core + Slint 桌面 + Java shell Android +（待做）Web 端。
> 最接近的是 **RustDesk（Rust 核心 + 一套 Flutter UI 全平台）** 和 **DD-Remote（core + 一套 Web UI + 薄壳）**。
> 许可证上最友好的是 **DD-Remote / LocalSend（Apache-2.0）**。

### 1.1 各项目"UI 与核心怎么接的"

| 项目 | 核心 ↔ UI 桥接 |
|---|---|
| RustDesk | `flutter_rust_bridge`（Rust ↔ Dart） |
| CrossDesk | C++ 直连（Slint C++ 同一进程）；Rust 核心 C ABI |
| DD-Remote | Go core 起本地 HTTP/WebSocket（`127.0.0.1:47829`），页面用 WebView 加载；Android 由 Go/Java 混合 |
| NectarLink | `nectarlink-ffi`（UniFFI / cxx-qt） |
| **SgLink 现状** | 桌面 Slint 同进程调 Rust；Android `sglink-ffi`（C ABI）+ JNI；Android 新界面是 Java View |

---

## 2. Rust 是全平台的吗？

### 2.1 语言层面：是（而且我们已经跑通 3 个平台）

| 平台 | Rust 目标三元组 | 我们现状 | 备注 |
|---|---|---|---|
| **Windows x64** | `x86_64-pc-windows-msvc` | ✅ CI `windows-build` 产出 `SgLink.exe`（19.9 MB，Rust+Slint）+ `sglink_ffi.dll` | MSVC + xmake（旧壳） |
| **Windows arm64** | `aarch64-pc-windows-msvc` | — | 未尝试 |
| **Linux x64** | `x86_64-unknown-linux-gnu` | ✅ 容器里 `cargo build -p sglink-ui` 通过 | 未产品化打包 |
| **macOS（Intel / Apple Silicon）** | `x86_64-apple-darwin` / `aarch64-apple-darwin` | ⚠️ Rust 可编译；**app 还没构建**（GitHub macOS runner 不可用；本机是 Intel Mac） | 需要 codesign / TCC 权限 |
| **Android arm64 / x86_64** | `aarch64-linux-android` / `x86_64-linux-android` | ✅ `scripts/build-android-apk.sh` 编出 `.so` + APK（经 JNI 调 Rust） | 需要 NDK |
| **iOS** | `aarch64-apple-ios` | ❌ 未尝试 | 需要 Mac + Xcode |
| **Web / WASM** | `wasm32-unknown-unknown` | ❌ 未做；Web 端用 JS（D26） | Rust 也能编 wasm，但当前不必须 |
| **鸿蒙** | 社区支持（ohos-rs 等） | ❌ | D05 未选，暂不考虑 |

> 结论：**Rust 写核心 / 网络 / 协议 / 加密 / 编解码 → 全平台没问题**；而且我们的 `sglink-interconnect` / `sglink-p2p` / `sglink-relay` 等核心 crate 已经是平台无关的。

### 2.2 但「写一次」只到核心层；以下三件事要按平台来

#### ① UI 框架要选对

| UI 方案 | 覆盖 | 优点 | 代价 | 谁在用 |
|---|---|---|---|---|
| **Slint**（Rust，DSL） | Win / macOS / Linux / **Android** / **iOS**（Android 用 `android-activity` 后端，iOS 走 winit+skia） | Rust 原生；一套 `.slint` 可到桌面+移动；我们桌面已在用（1.17） | 生态较新；Android 纯 Rust 需 `NativeActivity`；Web 不支持（要另写） | CrossDesk（C++ Slint）、我们 |
| **Flutter**（Dart） | 全平台（含 iOS/Web） | 一套 UI 全平台；成熟；RustDesk/LocalSend 都在用 | 引入 Dart + Flutter 引擎（包大，~20 MB+）；要 `flutter_rust_bridge` | RustDesk、LocalSend、mxpyrd |
| **Compose Multiplatform**（Kotlin） | Android / 桌面 / iOS / Web | Kotlin 生态；Android 原生 | 要 Kotlin 栈；与 Rust 仍要 JNI/FFI | NectarLink（Android 端 Compose） |
| **Web UI + WebView 壳** | 桌面 / Android / iOS（壳很薄） | 一套 HTML 全端；最快；DD-Remote 验证过 | 每平台一个 WebView 壳；性能/系统集成弱一些 | **DD-Remote**、mxpyrd |
| **Tauri 2**（Rust + WebView） | 桌面 + Android + iOS | Rust 后端 + Web UI；壳由 Tauri 管 | 移动端插件生态还不全 | — |

**我们现状**：Slint 桌面（Rust）是已成型的一套；Android 是 Java Activity + JNI 调 Rust。
**D06=A + D08=B + D26=B 的含义**：桌面 Slint、Android Kotlin+Compose、Web JS —— 三套 UI。
**「尽量不自研」的另一种选择**：改一套 UI 全端（见 §4）。

#### ② 系统能力按平台写（但可以抄现成）

| 能力 | Windows | macOS | Linux | Android |
|---|---|---|---|---|
| 屏幕采集 | DXGI / WGC | ScreenCaptureKit | PipeWire / X11 | MediaProjection |
| 输入注入 | `SendInput` | `CGEvent` | uinput / XTest | AccessibilityService |
| 硬编 | MF / NVENC / QSV | VideoToolbox | VAAPI | MediaCodec |
| 权限 | UAC / 服务 | TCC 辅助功能 / 录屏 | — | 录屏 / 无障碍 / 通知 |

这些 **RustDesk 的 `libs/scrap`（采集）+ `libs/enigo`（注入）+ `hwcodec`（硬编）已是 Rust 实现**，可直接抄（AGPL 兼容）。Android 被控引擎可直接抄 **DD-Remote**（Apache-2.0）。

#### ③ 打包 / 签名 / CI 是平台相关的

- Windows：MSVC + 打包 zip/exe（已有 CI）
- macOS：codesign + notarize + TCC 权限（未做）
- Linux：系统库依赖（X11/Wayland/PipeWire）、AppImage/deb（未做）
- Android：NDK + Gradle 壳 + keystore（已有脚本）
- iOS：Xcode + 签名（未做）

> 所以「Rust 全平台」在工程上 = **一份 Rust 核心 + 每个平台一份构建/打包**。核心不用重写，构建要各自配。

---

## 3. 「尽量不自研」——可以直接复用的开源清单

> **2026-12-22 修订**：DD-Remote 的「虚拟屏 / 手机被控」需要 **shell 身份**（无线调试 / 网络调试 / Shizuku / Root，还要开发者选项与配对码）——
> 门槛高，**不参考**（D03 改为 A 不做）。我们继续用 MediaProjection（录屏授权）+ 无障碍（AccessibilityService）+ NotificationListener——
> 只要系统授权弹窗，**不需要 USB 调试 / 开发者选项**。DD-Remote 里不依赖 shell 的部分（Web 控制页、RemoteKeyboard 的 IME 思路、Tailscale 零服务器、配对安全）仍可参考。

> 原则（沿用 `docs/dev/开发规范.md` / AGENTS.md）：复制第三方代码必须登记 `third_party/ATTRIBUTION.md`，保留版权头与 SPDX；只复制需要的部分（最小 diff）。

### 3.1 建议直接抄 / 直接用的（按价值排序）

| 能力 | 直接抄谁 | 语言 / 许可证 | 怎么用 | 对应决策 |
|---|---|---|---|---|
| ~~Android 被控引擎（虚拟屏、shell 启动）~~ **不采用** | DD-Remote `engine/`（需 shell 身份：无线调试 / Shizuku / Root，门槛高） | Kotlin/Java · Apache-2.0 | **2026-12-22 决定不参考**（D03 改 A 不做） | D03 |
| **文本输入**（IME / 远程键盘） | DD-Remote `RemoteKeyboard.java`（思路/实现可借；**不需要 shell**——它用 InputMethodService，普通权限） | Java · Apache-2.0 | D19=B 文本输入 | D19=B |
| **Web 控制端 + WebRTC 数据通道** | **DD-Remote** `controller/web/app.js`（`new RTCPeerConnection`、`ctl/video/audio` DataChannel）+ `rtc/RtcLink.kt` | JS/Kotlin · **Apache-2.0** | D26 Web 端；或作 P2P 媒体备选 | D26=B、D15=A |
| **桌面采集 / 注入 / 硬编（Rust）** | **RustDesk** `libs/scrap`（DXGI/ScreenCaptureKit/PipeWire/MediaCodec）、`libs/enigo`、`hwcodec` | Rust · **AGPL-3.0** | D07 迁 MiniRTC 到 Rust 时直接抄（同许可证） | D07=A |
| **P2P 打洞 / QUIC tunnel** | **PiuLink** `engines/rust/tunnel`（stun/sim_nat/tunnel，quinn + ICE）；`services/rendezvous/punch.go` | Rust · **GPL-3.0** | 与我们 `sglink-p2p` 同构，可换/可借 | D13=A |
| **互联协议 / 配对 / 能力协商** | **NectarLink** core（配对+SAS+能力） | Rust · **MPL-2.0** | 我们已有 `sglink-interconnect`；配对可借 | D11=A |
| **文件传输** | **LocalSend**（HTTP 局域网）；或 KDE Connect 文件插件 | Dart · **Apache-2.0** | D23=B 断点续传可借协议 | D17、D23 |
| **mDNS 局域网发现** | DD-Remote `controller/core/lan.go`（mDNS 224.0.0.251:5353）；Rust 侧 `mdns-sd` crate | Go（Apache）/ Rust crate | D12=A | D12=A |
| **零服务器跨网** | **NectarLink 用的 iroh**（Rust）；或 DD-Remote 的 **Tailscale `tsnet`**（Go） | Rust / Go · Apache/MIT | D04=C 的「零服务器」路线：iroh 更契合 Rust | D04=C |
| **中继 WebSocket** | **RustDesk** `relay_server.rs`（`port` 裸 TCP + `port+2` WebSocket，可跨传输配对） | Rust · AGPL-3.0 | 加 19092 WS 端口 | D15=A |
| **信令 / 中继服务** | 我们自己的 `sglink-relay`；或 RustDesk `hbbs`/`hbbr` | Rust · AGPL-3.0 | 保留自研 relay（已可用） | D13/D14 |
| **Android 端身份/连接 UI 参考** | DD-Remote 的配对页、访问密码、白名单 | Kotlin · Apache-2.0 | D09/D11 的交互 | D09=B、D11=A |
| **WebSocket 客户端/服务端** | `tokio-tungstenite`（Rust） | MIT | D15 | D15=A |

### 3.2 不能碰的

- **PiuLink 自有组件**（`services/rendezvous`、鸿蒙补丁等）：**PolyForm Noncommercial 1.0.0**，禁止商用 → 只看思路，**不复制代码**。
  PiuLink 的 Rust 引擎部分是 GPL-3.0，可以按 GPL 用（我们的 AGPL 兼容）。
- 其它项目里若有单独标注的第三方代码，按各自许可证处理。

### 3.3 许可证兼容性（我们 LICENSE = AGPL-3.0-or-later）

| 上游许可 | 能否吸收 | 说明 |
|---|---|---|
| **AGPL-3.0**（RustDesk 客户端/服务端） | ✅ | 同一许可证；复制后整体继续 AGPL 开源 |
| **GPL-3.0**（CrossDesk 客户端、PiuLink 引擎、mxpyrd） | ✅ | 与 AGPL-3.0 兼容（合并作品按 AGPL 分发） |
| **LGPL-3.0**（MiniRTC、CrossDesk server/web） | ✅ | 动态链接 / 独立进程；保留 LGPL 声明 |
| **MPL-2.0**（NectarLink core） | ✅ | 文件级 copyleft：保留文件头、改了什么写清楚 |
| **Apache-2.0**（DD-Remote、LocalSend） | ✅ | 与 GPLv3 兼容；保留版权 / NOTICE |
| **PolyForm-NC**（PiuLink 自有组件） | ❌ | **非商用许可，禁止商用** → 只参考思路，不抄代码 |

> 统一要求：登记 `third_party/ATTRIBUTION.md`，保留 SPDX 头与版权行；不要整仓搬运。

---

## 4. 关于「三套 UI」的提醒（D06 + D08 + D26）

你的选择：**D06=A 桌面 Slint 一套**、**D08=B Android Kotlin+Compose 重写**、**D26=B 做 Web 控制端**。
→ 会有 Slint（桌面）、Compose（Android）、Web JS 三套界面要维护。

如果「尽量不自研」也包括 UI，可以变成 1 套，但**要改决策**：

| 方案 | 改动 | UI 套数 | 优点 | 风险 |
|---|---|---|---|---|
| **A. 现状（你已选）** | 不改 | 3（Slint / Compose / Web） | 桌面 UI 已成型；平台各自原生 | 三套 UI 要同步改 |
| **B. Flutter 一套** | D06→Flutter、D08→Flutter、D26 仍 Web(same Flutter web?) | 1 | RustDesk / LocalSend 验证过；全平台一致 | 重写桌面；引入 Dart + Flutter 引擎 |
| **C. Web UI + WebView 壳** | D06→B（Rust core+Web UI）、D08→WebView 壳、D26 同一套 Web | 1.2（Web 一套 + 极薄壳） | 最省 UI 人力；DD-Remote 做法 | 重写现有 Slint；桌面端性能/系统集成弱一点 |
| **D. Compose Multiplatform** | D06→Kotlin Compose、D08 已有 Compose | 1（+Web） | Android 原生 | 改桌面栈为 Kotlin；与 Rust 仍 JNI |

**我的建议（不改也行）**：
- 短期：按你已选做——**保留 Slint 桌面**（已成型），Android 先用现有 Java shell 跑 MVP，**Android Compose 重写与 Web 端排 V1**；
- 长期若觉得三套 UI 太累，再考虑 C（Web UI + 薄壳，DD-Remote 的成熟做法，Apache 可直接抄）。

---

## 5. 按已确认决策的落地建议（技术视角）

| 事项 | 推荐做法 | 依据 |
|---|---|---|
| 桌面 UI | 保留 Slint（D06=A）；不要同时维护旧 C++ 壳 → 旧壳能力迁 Rust 后删（D07=A） | `packages/ui/sglink-ui` |
| Android | MVP 先用现有 Java shell；V1 换 Kotlin + Compose（D08=B，F02） | 现有 802 行 MainActivity |
| Web | D26=B → WebSocket 中继（D15=A，19092）+ Web 控制页（DD-Remote app.js 可抄） | §3 |
| 采集/编码 | 桌面采集/注入/硬编抄 RustDesk `scrap`/`enigo`/`hwcodec`；Android 抄 DD-Remote 引擎 | Apache/AGPL 兼容 |
| P2P | 保留现有 `sglink-p2p`；可参考/替换 PiuLink tunnel | 已测 |
| 零服务器 | iroh（Rust）首选；Tailscale tsnet 备选 | D04=C |
| 账号 + 云同步 | 需要新增后端（D10=B + D21=C）：账号、设备列表、聊天/缩略图存储 | 新工作 |
| 安全基线 | 传输加密 + 设备密钥认证 + 密码校验 + 首次确认 + 白名单 + 锁定（D11=A） | 现状最弱一环 |
| 4K 高刷 | 画质档位：自动 / 720p30 / 1080p30 / 4K60（D22 备注） | 编码器/带宽要评估 |

---

## 6. 一句话总答

- **Rust 全平台：是。** 我们核心已跑 Windows / Linux / Android；macOS 可编译未打包；iOS/Web 未做。
- **UI 得选一个跨平台方案**：Slint（Rust 原生，已用）、Flutter（RustDesk/LocalSend）、Compose（NectarLink）或 Web+WebView（DD-Remote）；你已选 Slint 桌面 + Compose Android + Web。
- **不自研：能抄的都列在 §3。** 首选 DD-Remote（Apache）——Android 被控引擎、Web 控制端；其次 RustDesk（AGPL）的 Rust 采集/注入/硬编；PiuLink 的 Rust tunnel；NectarLink 的配对；LocalSend 的文件传输。**PiuLink 的 PolyForm 部分不能抄。**

---

*相关：[产品设计-v3.md](../产品设计-v3.md) · [参考-DD-Remote-功能分析.md](../参考-DD-Remote-功能分析.md) · [参考项目.md](../参考项目.md) · [开发规范.md](../../dev/开发规范.md)*

---

## 7. PiuLink 的能力边界（2026-12-22 复核）

> 你问：PiuLink 有没有「电脑控制手机」？为什么看不到手机端的码？

**没有。** 据 demo 源码与文档：

- `docs/user-guide/quickstart.md:3`：「**Windows / macOS / Linux 桌面端**为单包一体化应用（同时集成控制端与被控端能力）；**Android / iOS / HarmonyOS 移动端均为纯控制端**」
- `apps/android/README.md`：「PiuLink Android 使用标准 Moonlight 串流链路连接自己的电脑，提供局域网发现、手动地址、证书配对、键鼠、触控与手柄…」
- `apps/` 目录下只有 `windows-host`、`linux-host`（macOS 一体），**没有 android-host**。
- PiuLink 的**连接密码 / P2P 邀请链接 / 二维码都在 PC（Host）端**显示；手机是客户端——扫码或粘贴邀请链接、输入密码，然后串流电脑桌面。

→ 「手机端的码」不存在，因为**手机不是被控端**。

**对我们的含义**

- 「电脑控制手机」（手机被控）**不能照 PiuLink 抄**——它的方向是反的（手机 → 电脑）。
- PiuLink 对得上的是 D01 的另一半「**手机看/控电脑**」：可参考它的手机控制端 + PC Host「连接密码 + P2P 邀请」的流程。
- 仍然只借它的 **Rust tunnel（quinn + ICE）/ 打洞** 思路；自有组件是 PolyForm-NC，不能抄。
- 手机被控继续走我们自己的路线：MediaProjection（录屏授权）+ AccessibilityService（无障碍）+ NotificationListener。
