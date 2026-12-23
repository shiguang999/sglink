# 调研 · CrossDesk vs mxpyrd：画质为什么有差别 + 技术框架对比

> 2026-12-23 · 你实测：同局域网（CrossDesk「P2P 直连」，ID 和 IP 连接都约 3 Mbps）画面糊、有点不跟手；mxpyrd 更清晰。
> 结论：**画质差别来自「默认码率策略」，不是中继，也不是编解码器本质差距**；画质上限是 CrossDesk 更高。
> 相关：[参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md](参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md)

---

## 0. 一句话

- **同局域网、默认设置下 mxpyrd 更清晰**：它默认「**清晰 + 原始分辨率 + 60 帧**」（JPEG 质量 95 / 视频画质系数 1.5），
  自动码率 1080p 约 **6 Mbps**；还有「**局域网高清模式**」可选 10 / 15 / 20 / 30 / 50 / 80 / 100 Mbps。
- **CrossDesk 默认从 2.5 Mbps 起步**（直连起始码率），虽然目标是「画质优先/高/60」，
  但自适应没爬上去（你测到 ~3 Mbps）→ 1080p60 推荐 17 Mbps 的预算只用到 1/5 → 糊。
- **画质上限**：CrossDesk 更高（H.264/H.265/AV1、硬件编解码、4K144 预算可达 99 Mbps、支持 144 FPS）。
- **技术框架**：CrossDesk = **C++17 + Slint + MiniRTC（WebRTC）**，大而全、多端（Win/mac/Linux/Android/iOS/鸿蒙/Web/CLI）；
  mxpyrd = **Go + Wails/WebView2（Windows 桌面）+ Flutter（移动端）+ Go server**，小而快、Windows 为主。

---

## 1. 为什么 mxpyrd 看起来更清楚（数据对比）

| 项 | CrossDesk | mxpyrd |
|---|---|---|
| 默认画质 | 代码默认 `{quality=2 高, 60fps, preference=1 画质优先}`（`remote_session.h:318`） | **清晰**（新连接默认：清晰 + 原始分辨率 + 60 帧） |
| 默认码率 | 直连**起始** 2.5 Mbps / 中继 1.5 Mbps（`config_center.h:278`），再靠拥塞控制往上爬 | **自动 = 分辨率 × 画质系数**：1080p 均衡 ≈4 Mbps、清晰 ×1.5 ≈**6 Mbps**；可手动选 2–50 Mbps |
| 1080p60 参考 | 推荐预算 **17 Mbps**、上限 20 Mbps（`USER_GUIDE.md` 码率表） | 1080p 清晰 ≈6 Mbps 起（H.264 视频模式）；1080p 全屏变化 60 帧可到 50–150 Mbps |
| 局域网高清 | 没有单独开关（靠自适应/偏好） | **局域网高清模式**滑块：关 / 10 / 15 / 20 / 30 / 50 / 80 / 100 Mbps（默认关，只在 IP 直连局域网 + 视频编码时生效） |
| 画面偏好 | 低/中/高 + 帧率优先 / 画质优先 / 平衡（平衡按推荐预算 **48%**、帧率优先 **60%** 试分辨率） | 画质 流畅/均衡/清晰（JPEG 质量 60/80/95） |
| 其他默认 | **低负载编码默认开**、默认 **H.265** | 视频模式自动 H.264；硬件解码默认关；可切 H.265/AV1 |
| 已知问题 | #1121（锁屏/双屏后糊，切画质恢复）、#1137（新版本画质回退） | — |

→ 你看到「~3 Mbps」正好是 CrossDesk 直连起始 2.5 Mbps 附近；而 mxpyrd 自动约 6 Mbps 起（清晰），所以**默认对比 mxpyrd 更清楚**。
把 CrossDesk 切到「画质优先 + 30fps + 原始分辨率」、关低负载编码、或调高 `direct_start_bitrate_bps` 后，两者在局域网的差距会缩小。

---

## 2. 技术框架对比

| 维度 | **CrossDesk** | **mxpyrd 墨雪飘影** |
|---|---|---|
| 桌面 UI | **C++17 + Slint**（`apps/desktop/src/gui/ui/*.slint`） | **Go + Wails v3 + WebView2**（v2.0 起；经典线 walk/Go 20） |
| 移动端 | Android（Java + JNI + MiniRTC，**仅控制端**）；iOS；鸿蒙（ArkTS 原生） | Android / iOS 为 **Flutter** 控制端；Android 0.4.0 起也可**被控**（MediaProjection + 无障碍） |
| Web / CLI | 有 Web 客户端（JS + WebRTC）、CLI | 无 Web 客户端；有 CLI 参数 |
| 代码量（参考） | 桌面 C++/Slint 约 16.5 万行（含 stb/ini 等）；libs 1.16 万；Android Java 1.58 万 | Windows Go 约 4.6 万行；server 0.55 万；Android Dart 0.23 万 |
| 屏幕采集 | 平台各自实现：Windows（DXGI 等，自动选）、macOS（ScreenCaptureKit 等）、Linux（X11/ Wayland）、虚拟显示 | **DXGI（cgo，Win8+）+ GDI 回退**；Windows 专用 |
| 编码 | **H.264 / H.265 / AV1**；硬件（Media Foundation / VideoToolbox / NVENC / QSV / AMF / VAAPI 等）+ 软件回退 | 内置 FFmpeg（**x264 / NVENC / AMF / QuickSync**）+ Media Foundation 回退 + **JPEG 回退**；含 AV1；默认自动 H.264 |
| 解码 / 渲染 | 原生 & 平台硬解；Metal/D3D 渲染 | FFmpeg（D3D11VA 硬解，**默认关**）；GPU 直接绘制（默认关） |
| 传输 | **MiniRTC（WebRTC：ICE / STUN / TURN / SRTP / RTP）**；ID 信令走 WSS | 局域网：**TCP 9527 + UDP 9527（Reed-Solomon FEC，失败退回 TCP）**；公网：**KCP + ICE 打洞（P2P）→ 服务器中转**；server `mxpy_rd_server`（TLS 9528） |
| NAT 穿透 | 完整 ICE + TURN（UDP/TCP/TLS），覆盖最好 | ICE 打洞（KCP 隧道）+ 服务器中转；跳过虚拟网卡 |
| 端口 | 443 WSS 信令；TURN 3478 TCP/UDP + TURN 中继 **50000–60000 UDP**；IP 直连 **52888 TCP + 47570–47601 UDP** | LAN **9527 TCP + UDP**；server **9528 TCP(S)**；P2P UDP 打洞 |
| 画质控制 | 低/中/高 × 帧率 30–144 × 偏好（画质/平衡/帧率）× 分辨率（显示器模式）；按分辨率×帧率的预算表 | 流畅/均衡/清晰 × 分辨率（自动/原始/2K/1080p/720p）× 帧率（15/30/60/120）× 码率（自动 / 2–50 Mbps）；**局域网高清 10–100 Mbps** |
| QoS / 弱网 | 拥塞控制 + 分辨率/帧率自适应；丢包修复（桌面墙） | **ACK 时延基线 + 拥塞检测**；**UDP FEC**、NACK 重发、参考帧失效不整帧关键帧；码率自适应（最低 300k） |
| 特色能力 | **桌面墙 DeskHub**（多屏网格/群控）、可信设备、临时密码、隐私屏、文件传输、剪贴板、声音（含麦克风）、远程开机、多显示器、远程终端、游戏模式 | 系统服务/锁屏/UAC、**隐私屏**、文件传输（断点续传）、剪贴板文本、**WASAPI 回环 + Opus 声音**、AV1、录屏、虚拟显示器自适应分辨率、开机自启 |
| 平台 | Win / macOS / Linux / Android / iOS / 鸿蒙 / Web / CLI | 桌面仅 **Windows**（Win10/11 新版；Win7/8 经典线）；Android/iOS 控制端 |
| 许可 | 客户端 GPL-3.0-only；server/web/MiniRTC LGPL-3.0 | GPL-3.0-only |
| 构建 | xmake + C++17 + CMake/Gradle 多端；依赖 MiniRTC 子模块 | Go（cgo）+ Wails + Flutter；Windows 单 exe |

---

## 3. 各自优缺点（选型视角）

### CrossDesk

**优点**
- 架构完整：WebRTC ICE/SRTP/TURN → NAT 覆盖最好；有浏览器互通；多端齐全（含鸿蒙、Web、CLI）。
- 画质上限高：H.264/H.265/AV1、硬编硬解、30–144 FPS、4K 高帧率码率预算表。
- 功能深：桌面墙 DeskHub、可信设备、临时密码、隐私屏、远程开机、多显示器、游戏模式等。
- 有 Web 控制端与服务器套件（crossdesk-server / web-client）。

**缺点**
- **体积大、复杂**：桌面 C++ 16 万行级别 + MiniRTC 子模块；xmake/C++/JNI 多栈，改起来慢。
- **默认码率保守**（直连起始 2.5 Mbps）→ 新环境容易「糊」；近期版本还有画质回退 bug（#1121 / #1137）。
- 端口多：TURN 3478 + 50000–60000 UDP + 52888 + 47570–47601 → 部署/映射成本高。
- 许可 GPL-3.0-only（整体需要同许可开源，与 AGPL 兼容但要求多）。

### mxpyrd

**优点**
- **默认画质好**：清晰 + 原始分辨率 + 60 帧；自动码率按画质×分辨率（1080p 清晰≈6 Mbps）；有「局域网高清」到 100 Mbps。
- **简单直接**：Go + Wails（Windows 单 exe/系统服务），源码 ~4.6 万行，看得懂、改得快；局域网 TCP/UDP 9527 直连，端口简单。
- 弱网细节实：ACK 自适应、UDP FEC、NACK、参考帧失效；H.264/H.265/AV1 + JPEG 回退；系统服务/锁屏/UAC/隐私屏/文件/声音等功能齐全。
- 移动端也有：Flutter Android/iOS 控制端；Android 还能被控（MediaProjection + 无障碍）。

**缺点**
- **仅 Windows 桌面**；跨平台（macOS/Linux 桌面被控）没有。
- 传输不是 WebRTC：KCP/自研 UDP，无浏览器互通；NAT 覆盖不如 ICE/TURN（靠服务器中转兜底）。
- Go + cgo + Wails/WebView2 依赖；UI/协议与我们的 Rust+Slint 不同栈。
- 许可 GPL-3.0-only。

---

## 4. 对 SgLink 的价值 & 可抄的点

**结论：CrossDesk 当「架构/功能蓝图」，mxpyrd 当「媒体与画质策略参考」。**

1. **码率策略**（选自 mxpyrd）：默认要给足码率——局域网默认「清晰 + 原始分辨率」；按「分辨率 × 画质系数」估预算；
   单独给一个 **LAN 高清** 开关（10–100 Mbps）；用户显式选的画质/分辨率/帧率/码率是上限，自适应只降不升。
2. **弱网**（选自 mxpyrd）：ACK 时延基线 + 拥塞检测；UDP FEC / NACK；参考帧失效不整帧关键帧。
3. **架构/功能**（选自 CrossDesk）：ICE+TURN 的覆盖、DeskHub 屏幕墙语义、可信设备/临时密码、隐私屏、分辨率切换。
4. **不要抄**：C++ 15 万行栈、TURN 50000–60000 端口段、默认低起始码率、跨端多套 UI。

> 我们自己（v4）用 Rust + Slint + Compose + sglink-p2p(QUIC)：
> 第一条（默认码率/画质控制）和第二条（QoS）最该先落进 `sglink-media` 的设计里；这会是「画面糊/不跟手」这类体验差异的关键。
