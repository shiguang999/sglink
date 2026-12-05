# mxpy_rd 介绍

> 一句话：一个专为 **Windows** 做的远程协助工具，单个 exe 同时是被控端和控制端；局域网用 IP 直连，跨网用自建的 [mxpy_rd_server](https://cnb.cool/mxpy/lan_rd_server) 打洞或中转；另有安卓手机控制端（[mxpy_rd_mobile](https://cnb.cool/mxpy/lan_rd_mobile)）。
>
> 本文写于 v1.28.0（2026-11-29）。对比部分只依据各项目公开的说明，标「未核实」的是我们没找到官方说明的项；别人的产品在快速更新，可能已经过时，有出入以对方官方文档为准。

## 一、它是什么

| 组成 | 作用 | 当前版本 |
| --- | --- | --- |
| 桌面端 mxpy_rd（本仓库） | Windows 被控端 + 控制端，一个 exe；另有只做被控端的 `mxpy_rd_host_modern_*.exe` | v1.27.0 |
| 服务端 mxpy_rd_server | ID 分配、配对、P2P 打洞协助、中转，可拆成 ID 服务器和多台中转节点；可设准入密钥 | v1.1.0 |
| 手机端 mxpy_rd_mobile | 安卓控制端（只能控制电脑，不能被控）；iOS 代码已写，需在 Mac 上自行编译 | v0.2.0 |

设计取向：**只做 Windows，但把 Windows 上的细节做透**——老系统（Windows 7 SP1 / Server 2008 R2 起、32 位）、锁屏 / UAC / 登录界面、无显示器、管理员窗口、虚拟网卡干扰打洞、个别老显卡驱动画不出画面，这些坑都有专门处理。

## 二、主要功能

**连接**
- 局域网：IP + 密码直连，不需要任何服务器。
- 跨网：自建 mxpy_rd_server，ID 连接，ICE/UDP 打洞 P2P（KCP 可靠传输）优先，打不通自动服务器中转；中转可分配到其他中转节点。
- 服务器准入密钥（v1.26）：防止别人用你的服务器和带宽；密钥本身不在网络上传输，只发带时间的 HMAC 校验值。
- 设备密钥（Ed25519）绑定 ID，别的电脑抢不走、冒充不了。
- 会话数据 AES-256-GCM 加密；密码不明文传输；服务器只转发密文。

**画面与声音**
- 采集：DXGI 桌面复制（Win8+，原生脏矩形），Windows 7 退回 GDI。
- 编码：H.264 / H.265 / AV1；硬件编码 NVENC、AMF、Quick Sync，软件 libx264；JPEG 分块作为兜底（老机器、无编码器）。**v1.28 起可选显存直编**（画面不出显卡，默认关）；硬件编码出错先重试、再换编码，最后才用软件。
- 解码：FFmpeg 软件解码，AV1 用 dav1d；**可选显卡解码 + 显卡直接绘制（D3D11VA + D3D11，v1.27 / v1.28，默认关）**。
- 真彩 4:4:4（NVIDIA、Intel Quick Sync H.265、x264）。
- 网络自适应码率（移植自 RustDesk 的 QoS 思路）、UDP 画面通道 + 纠错码 + 丢包重传（NACK）+ 参考帧失效（借鉴 Sunshine / Moonlight）。
- 远程声音：WASAPI 回环采集，Opus 编码，带内纠错。
- 控制端录屏：收到的码流原样封装成 MP4，不重新编码。

**控制与运维**
- 多标签同时控制多台；多显示器切换；仅观看模式。
- 文件传输：双栏浏览、文件夹、断点续传、同名冲突处理。
- 文本剪贴板双向同步（256 KB 以内）。
- 系统服务 / 临时系统服务（退出即删）：锁屏、UAC、登录界面可见可控，可发 Ctrl+Alt+Del。
- 隐私屏（对方显示器黑屏、可屏蔽本机键鼠）、远程锁屏、连接确认弹窗、断开后自动锁屏。
- 无显示器时自动插入虚拟显示器，分辨率跟随控制端。
- 最近连接（密码用 DPAPI 加密保存）、日志按天轮转与清理。

## 三、和其他工具对比

参与对比：**RustDesk**（开源远控的标杆）、**CrossDesk**（新近活跃的开源远控）、**ToDesk**（国内常用的商业远控，作为体验参照）。

### 1. 总体

| 项目 | mxpy_rd | RustDesk | CrossDesk | ToDesk |
| --- | --- | --- | --- | --- |
| 开源 | ❌ 私有仓库，尚未开源 | ✅ AGPL-3.0 | ✅ GPL-3.0 | ❌ 商业闭源 |
| 主要语言 | Go（+ C/cgo 调 FFmpeg） | Rust + Flutter | C++（自研 MiniRTC） | — |
| 被控端平台 | 仅 Windows（含 Win7 / 32 位） | Windows / macOS / Linux / Android | Windows / macOS / Linux（鸿蒙 PC 开发中） | Windows / macOS / Linux / 安卓等 |
| 控制端平台 | Windows、安卓（iOS 需自编译） | 桌面三平台、安卓、iOS、网页（有限） | 桌面三平台、iOS、安卓、**网页**、**终端 CLI** | 全平台、网页 |
| Windows 7 | ✅ | 支持有限（视版本） | ❌ 需 Win10+ | 视版本 |
| 自建服务器 | ✅ mxpy_rd_server | ✅ hbbs / hbbr（Pro 版功能更多） | ✅ 信令 + TURN | ❌（企业版私有化另谈） |
| 局域网免服务器直连 | ✅ | ✅（IP 直连需开启） | ✅ | ❌ 依赖其服务 |
| 代码签名 | ❌ 未签名，易被误报 | ✅ | ✅（SignPath） | ✅ |

### 2. 功能细项

| 功能 | mxpy_rd | RustDesk | CrossDesk | ToDesk |
| --- | --- | --- | --- | --- |
| 视频编码 | H.264 / H.265 / AV1 / JPEG | VP8 / VP9 / AV1 / H.264 / H.265 | H.264 / AV1（部分条件 H.265） | 未公开细节 |
| 硬件编码 | NVENC / AMF / QSV，可选显存直编 | ✅（含显存模式） | ✅ | ✅ |
| 硬件解码 | ✅ 可选（D3D11VA），并可显卡直接绘制 | ✅ 并可显卡纹理直接渲染 | ✅ | ✅ D3D 渲染 |
| 真彩 4:4:4 | ✅ | ✅（部分编码） | 未见说明 | ✅ |
| 远程声音 | ✅ 仅被控→控制 | ✅ | ✅ | ✅ 含麦克风映射 |
| 文件传输 | ✅ 独立窗口 | ✅ | ✅ 会话内双栏 | ✅ |
| 剪贴板 | 仅文本 | 文本、图片、文件（视平台） | 文本 | 未核实 |
| 锁屏 / UAC / 登录界面 | ✅ 系统服务、临时服务 | ✅ | ✅ Windows 服务 | ✅ |
| 隐私屏 | ✅ | ✅ | ✅ | 未核实 |
| 虚拟显示器 | ✅ | ✅ | ✅ | 未核实 |
| 录屏 | ✅ 控制端原样存流 | ✅ | 未见说明 | ✅ 云端加密录屏（企业） |
| 多台同时控制 | 多标签 | 多标签 | **DeskHub 桌面墙、群控、批量分发** | 多标签 |
| 网页控制端 | ❌ | 有限 | ✅ | ✅ |
| 终端（命令行）控制端 | ❌ | ❌ | ✅ | ❌ |
| **AI Agent / MCP** | ❌ | ❌ | ✅ 授权 Agent 看屏、键鼠、文件，可随时接管 | 未见 |
| 可信设备 / 设备绑定 | 被控端 ID 绑定设备密钥；**控制端不做设备白名单** | 双重验证、点击确认等 | ✅ 可只允许已配对的控制端 | 账号体系 |
| TCP 隧道 / 端口转发 | ❌ | ✅ | ❌ | 未核实 |
| 指针形状 | 只认 5 种系统光标 | 传指针图案 | 未见说明 | 支持「远程鼠标」 |
| 输入法 / Unicode 直输 | ❌ | 部分支持 | 未见说明 | 未核实 |
| 游戏外设（手柄、数位板、3D 鼠标） | ❌ | 未核实 | 未见说明 | ✅ |
| 账号 / 地址簿 / 管理后台 | ❌ 只有本机「最近连接」 | ✅（后台为 Pro） | 近期设备、分组 | ✅ |

### 3. 我们的短板（实话）

- **只支持 Windows。** 不能控制或被控 macOS、Linux；手机只能做控制端，iOS 还没有安装包。
- **没有 MCP / AI Agent、网页端、终端端、桌面墙群控**——这些是 CrossDesk 的亮点。
- **没开源、没签名。** 用户只能信任二进制，杀毒软件容易误报；CrossDesk 用 SignPath 的免费开源签名，我们暂时用不了。
- **显卡加速默认关闭、测试面窄。** 显卡解码 / 绘制和显存直编都是 v1.27–v1.28 新加的，只在少数 Intel / NVIDIA 机器上验证过，默认关；关闭时仍是拷回内存再用 GDI 画（个别电脑上 `StretchDIBits` 失败，只能退回自己缩放）。
- **码率目标偏保守。** 按分辨率自动定目标（1080p 均衡约 4 Mbps），设置里的码率只是上限，局域网千兆用不满（已记下改进方案）。
- **指针只认 5 种系统光标**，浏览器里的小手等自定义指针显示成箭头。
- **剪贴板只传文本**；声音只传被控端到控制端，不传麦克风；不支持输入法组字和游戏外设。
- **没有前向保密**：会话密钥由密码派生，密码泄露等于会话可被解密。
- **一台被控端同时只允许一个远程桌面控制端**（文件传输另算）。
- **许可证注意**：打包的 FFmpeg 开启了 GPL 并链接 x264，整体按 GPL 处理；对外分发需要提供源码或改用不含 GPL 组件的构建（不是法律意见）。
- 一个人维护、测试机器有限，很多功能只在 Wine 和少数真机上验证过。

### 4. 我们的长处

- **老 Windows 也能用**：Windows 7 SP1 / Server 2008 R2 起，32 位也有包；Win7 自动退回 GDI。
- **单 exe、免安装**，普通用户权限即可运行；临时系统服务点一次 UAC 就能看锁屏 / UAC，退出即删，不留服务。
- **整套可自建**：局域网完全不需要服务器；跨网的 ID、打洞、中转都在自己的服务器上，支持准入密钥和多中转节点。
- **对国内网络环境做了细节处理**：P2P 自动跳过 VMware、ZeroTier、Clash fake-ip 等虚拟网卡，打洞进度可见，打不通自动中转，文件窗口会复用刚才的中转路线。
- **出问题能看懂**：日志全中文，写明选了什么编码器、为什么降级、绘制失败改用了什么方式。
- 中文界面与文档，配置文件每一项都有中文注释。

## 四、致谢

mxpy_rd 站在很多项目的肩膀上。直接用到的开源组件：

| 项目 | 用途 | 许可证 |
| --- | --- | --- |
| [FFmpeg](https://ffmpeg.org/) | 编解码、MP4 封装、D3D11VA 硬解 | LGPL / GPL（本构建为 GPL） |
| [x264](https://www.videolan.org/developers/x264.html) | H.264 软件编码 | GPL-2.0 |
| [dav1d](https://code.videolan.org/videolan/dav1d) | AV1 软件解码 | BSD-2-Clause |
| [Opus](https://opus-codec.org/) | 声音编码 | BSD-3-Clause |
| [oneVPL / libvpl](https://github.com/intel/libvpl) | Intel Quick Sync | MIT |
| [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers)、[AMF](https://github.com/GPUOpen-LibrariesAndSDKs/AMF) | NVENC、AMD 硬件编码接口 | MIT |
| [lxn/walk](https://github.com/lxn/walk)、[lxn/win](https://github.com/lxn/win) | Windows 原生界面 | BSD-3-Clause |
| [pion/ice](https://github.com/pion/ice)、[pion/stun](https://github.com/pion/stun) | P2P 打洞 | MIT |
| [xtaci/kcp-go](https://github.com/xtaci/kcp-go) | P2P 可靠传输 | MIT |
| [klauspost/reedsolomon](https://github.com/klauspost/reedsolomon) | UDP 画面纠错码 | MIT |
| [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) | 无显示器时的虚拟显示器 | MIT |
| [Flutter](https://flutter.dev/)、[gomobile](https://pkg.go.dev/golang.org/x/mobile) | 手机端界面与 Go 核心绑定 | BSD-3-Clause |

借鉴了思路和做法（没有复制代码）的项目：

- **[RustDesk](https://github.com/rustdesk/rustdesk)**（及其 [hwcodec](https://github.com/rustdesk-org/hwcodec)）：网络自适应码率（QoS）、远程声音管线、隐私屏、便携版服务（我们的临时系统服务）、连接确认弹窗、画质档位、ID 服务器 + 中转（hbbs / hbbr）的分工、服务器密钥、录屏原样封装、显卡解码与显存编码的分层做法、避免 CUDA 上下文的经验。
- **[Sunshine](https://github.com/LizardByte/Sunshine) / [Moonlight](https://moonlight-stream.org/)**：参考帧失效（RFI）、声音处理、显存直编的做法（D3D11 着色器转 NV12、Quick Sync 走 D3D11 派生）。
- **[Parsec](https://parsec.app/)、网易 UU 远程**：无显示器时插入虚拟显示器、锁屏状态提示。
- **Chrome、[Tailscale](https://tailscale.com/)、[NetBird](https://netbird.io/)**：P2P 时跳过虚拟网卡的规则。
- **[CrossDesk](https://github.com/kunkundi/crossdesk)、ToDesk**：作为功能和体验参照（例如硬件加速做成开关、远程鼠标的取舍）。

感谢以上项目的作者和社区。
