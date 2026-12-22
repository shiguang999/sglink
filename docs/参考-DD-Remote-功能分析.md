# DD-Remote 功能与架构分析

> 仓库：https://github.com/ybblab/DD-Remote · 克隆于 `demo/DD-Remote`（`demo/` 不入库）
> 版本 0.3.2 · 许可证 **Apache-2.0**（仅作只读参考；若要复制代码须登记 `third_party/ATTRIBUTION.md`）
> 一句话：**Android 手机当被控端（虚拟屏幕跑 App），macOS/Windows/Linux/Android/iOS 当控制端，零自建服务器**。

## 一、总体架构

```
                Android 被控端（host/android）                控制端（controller/*）
   ┌──────────────────────────────────────────┐       ┌──────────────────────────────┐
   │ Kotlin App（Compose UI）                   │       │ 各平台窗口（webview 壳）        │
   │  └─ Java 引擎（以 shell 身份运行）           │  Web  │  macOS WKWebView / Win WebView2│
   │      • 虚拟屏幕 VirtualDisplay             │  UI   │  Linux WebKitGTK / Android WebView│
   │      • MediaCodec H.264 硬编               │◄─────►│  iOS WKWebView                │
   │      • 音频 REMOTE_SUBMIX 采集              │       │        ▲ 加载                 │
   │      • InputManager 注入触控/按键            │       │ Go core（golang/mobile 或子进程）│
   │      • 自带 IME（RemoteKeyboard）           │ 信令   │  ├ tsnet 内嵌 Tailscale        │
   │      • RemoteHttpServer（端口 47820）       │◄─────►│  ├ 局域网 mDNS 发现            │
   │  └─ 内嵌 Tailscale（host/android/tsnet, Go）│       │  ├ 提供 127.0.0.1:47829 的页面 │
   └──────────────────────────────────────────┘       └──────────────────────────────┘
                 │                                              │
                 └──────────── WebRTC（数据通道） ◄─────────────┘
                      ctl（可靠有序）/ video（无序丢帧）/ audio（无序）
```

核心思路：**引擎放在手机端以 shell 身份跑**，控制端只用 Go core + 一套网页就撑起五个平台。

## 二、被控端（Android，`host/android/`）

| 能力 | 实现 | 关键文件 |
|---|---|---|
| 提权为 shell | 无线调试 / 网络 ADB / Shizuku / Root 四选一，`app_process` 以 shell uid 起引擎 | `EngineLaunch.kt`、`adb/`、`access/ShizukuShell*` |
| **虚拟屏幕** | `DisplayManager.createVirtualDisplay` + `VirtualDisplayConfig`，实体屏可保持锁定 | `VirtualDisplayController.java`（1840 行） |
| 画面采集 | 虚拟屏 → GL `SurfaceTee`（EGL）→ `MediaCodec` 硬编 H.264，`SpsPatcher` 修补 SPS | `SurfaceTee.java`、`H264Encoder.java` |
| 音频 | `AudioRecord` 源 `REMOTE_SUBMIX`（需 shell 权限）→ 编码 → 音频通道 | `AudioStreamer.java` |
| 输入注入 | `InputManager.injectInputEvent`（shell 才有 `INJECT_EVENTS`） | `VirtualDisplayController.java:1111` |
| 输入法 | 自带 `RemoteKeyboard`（IME）：会话开始自动切换、结束切回；支持拼音候选写回 | `RemoteKeyboard.java` |
| 只放行白名单 App | `AppAccessWatcher` / `SensitiveUseWatcher`，未勾选的不传画面也不接受点击 | `engine/` |
| 服务端 | HTTP/WebSocket 服务，端口 **47820** | `RemoteHttpServer.kt`（2621 行） |
| 跨网 | 内嵌 Tailscale（Go 编译成 Android 库）：`host/android/tsnet/` | `tailnet/TailnetManager.kt` |
| WebRTC | `org.webrtc`（`io.getstream:stream-video-webrtc-android:145.19.0`） | `rtc/RtcLink.kt`、`VideoChunker.kt` |

> 关键点：**虚拟屏幕 + shell 身份** → 手机锁屏/实体屏不亮也能远程用手机里的 App（这是与「屏幕镜像」路线的最大区别）。

## 三、传输层

| 场景 | 做法 |
|---|---|
| 同一 Wi-Fi | **mDNS**（224.0.0.251:5353）发现，直连手机 `47820` | `controller/core/lan.go` |
| 跨网 | 两端各跑**内嵌 Tailscale**（`tsnet`），同账号同 tailnet 设备自动可见；只接受同用户设备（拒绝 tagged/共享设备） |
| 免账号模式 | **Tailcat** 一次性邀请（二维码 / 邀请码），短校验码核对后由机主放行；临时入口 3 分钟失效 |
| 媒体 | **WebRTC 数据通道**（不是视频轨）：`ctl` 可靠有序、`video` 无序 `maxPacketLifeTime=220ms`、`audio` 无序 80ms；H.264 分片走 `video` |
| 兜底 | P2P 打不通 → 经 Tailscale/公共中继的加密连接 |
| 信令 | WebSocket（经 LAN 或 tailnet，端口 47820）交换 SDP/ICE |

**控制端页面**（`controller/web/app.js`，4359 行）直接在浏览器里 `new RTCPeerConnection(...)`；
手机端 `RtcLink.kt` 做应答（`org.webrtc`）。

## 四、控制端（`controller/`）

| 平台 | 壳 | 说明 |
|---|---|---|
| macOS | Swift + WKWebView | `controller/macos/DDRemote.swift` |
| Windows | C# WinForms + WebView2 | `controller/windows/MainForm.cs` |
| Linux | C + WebKitGTK | `controller/linux/ddremote.c` |
| Android | Gradle + WebView（`core/mobile` gomobile 绑定 Go） | `controller/android/` |
| iOS | Swift + WKWebView（gomobile） | `controller/ios/` |

**共用**：`controller/core`（Go，5439 行）——内嵌 tsnet、mDNS 发现、设备列表、更新检查、配对、令牌存储；
`controller/web/`（页面）由 core 在 `127.0.0.1:47829` 提供，各平台只做窗口与系统交互桥接。

> **一套网页 + 一个 Go core 撑起五个平台** —— 这是它省人力的关键。

## 五、配对与安全

- 配对：核对**安全校验码** + 输入**一次性配对码** + 访问**密码**；Android 上「添加设备 → 免登录」用 Tailcat 一次性邀请
- 失败保护：密码连错 5 次 → 自动移除该控制端
- 令牌加密存储：`tokens.sealed`（macOS Keychain / Windows DPAPI 等 `keyring_*`）
- 会话通知常驻：关掉通知 = 停止远程；会话开始切 IME、结束换回
- Tailscale 侧限制：同 tailnet 的 tagged / 共享设备一律拒绝并记为「已拦截」
- 不在手机外的任何服务器保存数据（零账号体系）

## 六、与 SgLink 的对照

| 维度 | DD-Remote | SgLink（现状） |
|---|---|---|
| 方向 | Android 手机 **被控**（人操作手机 App）；**不能**控制电脑 | 双向：手机 → 电脑镜像 + 电脑 → 手机反向控制；另有互联（通知/剪贴板/文件等） |
| 被控端权限模型 | **shell 身份**（无线调试/Shizuku/Root） | MediaProjection（录屏授权）+ 无障碍手势注入 |
| 画面来源 | **虚拟屏幕**（可锁屏、只放行指定 App） | 实体屏幕镜像（MediaProjection） |
| 传输 | LAN mDNS + Tailscale(tsnet) + WebRTC 数据通道 | LAN TCP + 自研 STUN/ICE/UDP 打洞 + QUIC + 自建 `sglink-relay` |
| 服务器 | **零自建**（Tailscale 公共基础设施 + 局域网） | 自建信令（9090）+ 中继（19090） |
| 控制端 | Go core + 一套 Web UI + 五端 webview | 桌面 Rust+Slint；Android 原生 Java |
| 配对 | 二维码/6 位配对码 + 校验码 + 密码 + 公钥白名单 | 9 位设备 ID + 6 位连接码 + 密码（较松散） |
| 交互能力 | 画面/音频/触控/按键/文本（IME 级中文输入） | 画面 + 点击/滑动/系统键 + 剪贴板/通知/文件/电量/聊天 |

## 七、可借鉴的点（对 SgLink 收敛的直接启发）

1. **控制端一套 Web UI + 一个 Go/Rust core 撑所有平台** —— 我们现有 2 套桌面壳 + 2 套 Android 壳 + Web 控制台，
   是最该收敛的方向：保留 Rust core，UI 用 Web（或 Slint）统一，平台只做窗口壳。
2. **传输层抽象成「发现 → 直连 → 打洞 → 中继」四段，且用户完全无感** —— 它的用户不填 IP/端口/连接码组合。
3. **配对 = 二维码/配对码 + 校验码 + 密码 + 公钥白名单**，比我们现在的「设备 ID + 连接码」安全且一致。
4. **WebRTC 数据通道传 H.264**（不分片用视频轨，`video` 通道无序 + 生命周期丢帧）比 TCP 更适合弱网；
   我们 P2P 用 QUIC（天然无序流），设计同理，可借鉴其「丢帧不卡」的思路设 stream 优先级。
5. **虚拟屏幕路线**（shell 身份 + VirtualDisplay）能做「锁屏远程用手机 App」，是我们 MediaProjection 镜像做不到的差异化能力
   （但需要用户开无线调试/Shizuku，门槛高，可作为高级模式）。
6. **内置 Tailscale 零服务器方案** —— 若不想让用户部署 relay，这是现成的跨网方案（依赖 Tailscale 服务）。

## 八、不适合直接借鉴

- 方向：它只做「控制 Android 手机」；SgLink 还要做「手机控制电脑」「互联（通知/剪贴板/文件）」等，范围更大。
- shell 身份需要 ADB 无线调试 / Shizuku；普通用户门槛高（SgLink 走 MediaProjection+无障碍，仅需授权弹窗）。
- Tailscale 依赖外部账号体系（同账号 tailnet）与公共基础设施，与「自建、可控」的目标有冲突；
  但它的 tailcat 一次性邀请（免账号）可以借鉴思路。

## 九、结论

DD-Remote 在**「Android 被控」**这条线上做得比我们深：虚拟屏幕、shell 注入、IME 级文本、Tailscale 零服务器、
五端一套 Web UI。对 SgLink 收敛最有价值的 3 点：

1. **一套 core + 一套 Web UI** 取代多套原生壳
2. **配对与设备发现的产品模型**（二维码 + 校验码 + 白名单）
3. **「虚拟屏幕/锁屏远程」** 作为差异化能力（可做成高级模式）

---

## 十、门槛复核（2026-12-22）：必须拿到 shell 身份

> 你实际部署后反馈「操作太麻烦」并问是不是都要开 USB 调试。核对 DD-Remote 的安装流程与字符串后：

**结论：不是"必须打开 USB 调试"这一个开关，但四条路都绕不开 adb 级的 shell 身份。**

| 启动方式 | 需要做什么 | 是否要 USB 线 |
|---|---|---|
| **无线调试**（README 推荐，普通未 Root 手机） | 开发者选项 → 无线调试 →「使用配对码配对设备」→ 输 6 位配对码（Android 13+ 主机） | 否（但要在开发者选项里） |
| 网络调试 | 本机已开启的 ADB 端口（adb tcpip 之类） | 否，但要有基础 |
| Shizuku | 先装并启动 Shizuku（它本身也靠无线调试/adb 启动） | 否 |
| Root | Root 管理器授权 | 否 |

- 部分机型即使有 shell 权限，**还要额外开「USB 调试（安全设置）/ 允许模拟输入」**，否则点击被拒
  （DD-Remote 字符串：`ui_access_input_denied_desc`: “请在「开发者选项」开启允许模拟输入的开关…”）。
- 代码证据：`demo/DD-Remote/host/android/app/src/main/res/values-zh/strings_access.xml` 的
  `access_wireless_desc` / `setup_step_pair_desc` / `setup_step_developer_desc`；`EngineLaunch.kt` 用 `app_process` 起引擎。

**所以：对普通用户门槛高 → 不参考这条路。** SgLink 继续走：
MediaProjection（录屏授权弹窗）+ AccessibilityService（无障碍服务）+ NotificationListener（通知使用权）。
这几步只要在系统设置里点授权，**不需要开发者选项 / USB 调试 / Shizuku / Root**。

DD-Remote 中**不依赖 shell** 的部分仍可参考：Web 控制页 + WebRTC DataChannel（`controller/web`）、
RemoteKeyboard 的 IME 思路（`InputMethodService`，普通权限）、Tailscale 零服务器、配对安全（校验码/白名单）。
