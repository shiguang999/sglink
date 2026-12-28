# SgLink UI 重设计 · 验收总结（Rust 化路线）

> ⚠️ 已取代：需求与设计以 [产品设计-v3.md](../产品设计-v3.md) 为准（2026-12-21）。本文保留作历史记录。

> 对应目标：产出可评审设计稿 → 逐屏实现（Slint Rust UI 优先）→ 保持 CI 绿色 → 文档与提交同步 Gitee + GitHub。
> 更新时间：2026-12-11 01:25（第 37 轮，收尾核对）

## 一、目标五项完成度

| # | 目标项 | 桌面（Win/Linux） | Android | 证据 |
|---|---|---|---|---|
| ① | 设备首页 / 连接 | ✅ 远程页（ID 连接 / IP 连接，自动传输） | ✅ 远程页 | `32-server-443.png`、`20-android-4tab.png` |
| ② | 手机画面镜像到电脑（远程控制） | ✅ 镜像窗口 + 反向控制 | ✅ MediaProjection 采集 | `24-mirror-network-frames.png`、`14-android-mirror-received.jpg`、`25-reverse-control.png` |
| ③ | 互联（通知/剪贴板/文件/电量） | ✅ 互联页 7 Tab + 事件流 | ✅ 互联面板 | `16-interconnect-overview.png` |
| ④ | 传输方式选择 | ✅ 局域网直连 → P2P 打洞 → 服务器中继（三级自动回落）+ 蓝牙辅助通道 | ✅ 同策略（含 P2P 失败自动回落） | `31-auto-transport.png`、`29-relay-mirror.jpg`、`33-settings-ble.png`、`35-android-fallback.png` |
| ⑤ | 设置与安全 | ✅ 传输/安全/关于 | 🟡 我的页（权限状态） | `21-sidebar-aligned.png` |

## 二、界面实物（均为真实运行截图）

| 截图 | 内容 |
|---|---|
| `docs/design/live/21-sidebar-aligned.png` | 桌面侧栏（远程/互联/设置 + 个人中心），圆点对齐修复后 |
| `docs/design/live/31-auto-transport.png` | 远程页：自动直连/服务器 + 连接码 |
| `docs/design/live/16-interconnect-overview.png` | 互联概览 6 卡片 |
| `docs/design/live/17-interconnect-edit.png` | 概览卡片自定义排序/隐藏 |
| `docs/design/live/15-profile-page.png` | 个人中心 |
| `docs/design/live/19-chat-tab.png` | 聊天 Tab（收到手机消息） |
| `docs/design/live/24-mirror-network-frames.png` | 镜像窗口显示网络帧 |
| `docs/design/live/20-android-4tab.png` | Android 玻璃拟态 4 Tab |
| `docs/design/live/22-android-chat.png` | Android 聊天双向 |
| `docs/design/live/29-relay-mirror.jpg` | **经服务器跨网串流**的手机画面 |

设计稿：`docs/design/mockups/`（01–09，含 v2 远程页/互联页/Android 底部导航/聊天页/图标风格对比）

## 二·五、蓝牙的定位（重要）

蓝牙**不承载视频流**：BLE 实际带宽约几十 KB/s，而镜像需要 1–4 Mbps。
它在 SgLink 中的角色是「辅助通道」：

| 能力 | 状态 |
|---|---|
| 广播载荷编解码（设备ID + 连接码 + 端口 + 唤醒标志） | ✅ 已实现并测试 |
| 三平台可用性探测（设置页显示真实状态） | ✅ 已实现 |
| 真实 BLE 广播 / 扫描 | 🟡 接入点已留（`sglink_ble::radio`），需蓝牙硬件 |
| 唤醒后切回 Wi-Fi/服务器传流 | 🟡 协议已支持（`FLAG_WAKE_REQUEST`） |

## 二·六、传输方式三级回落（2026-12-10）

参考 demo/PiuLink 的实现（`services/rendezvous/punch.go` + `engines/rust/tunnel`）补上了 P2P 打洞：

```
点「连接」
  ├─ ① 局域网 TCP 直连            成功 → 「直连」
  ├─ ② P2P 打洞（STUN→候选交换→UDP 打洞→QUIC）成功 → 「直连（P2P）」
  └─ ③ 服务器中继（sglink-relay）  成功 → 「中继」
```

| 环节 | 证据 |
|---|---|
| STUN 取公网候选 | `stun.l.google.com` → `124.126.140.59:50540`（实测） |
| P2P 会话端到端 | `p2p_session` 测试：信令→打洞→QUIC→握手→两条聊天全收到 ✅ |
| 互联协议直跑 P2P | `p2p_interconnect` 测试 ✅（协议零改动） |
| Android P2P 失败自动回落 | 实测日志：`P2P 打洞失败…自动回落服务器中继 → 服务器连接成功 fd=97` |
| 中继串流 | `29-relay-mirror.jpg`（手机画面经中继到达 PC） |

未验证：真实跨 NAT（手机 4G ↔ 电脑宽带），模拟器与本机共用 NAT 无法构成该场景。

## 三、工程状态

| 项 | 状态 |
|---|---|
| Rust 工作区 | 13 个 crate（proto / transport / identity / authz / session / interconnect / **relay** / ffi / cli / napi / control / ui） |
| 测试 | **50 个测试套件全绿**（含 P2P 14 项 / 中继 5 项 / BLE 4 项 / 反向控制 / 聊天 / 缩略图 / 镜像 / P2P 会话端到端） |
| 静态检查 | `cargo fmt` ✅、`clippy --workspace --all-targets -D warnings` ✅ |
| CI | **linux-ci 绿（`b365205`）**；windows-build **run 48575553885（head `814a0da`）成功** |
| Windows 包 | `sglink-win-x64.zip`（40 MB）：`SgLink.exe` 19.9 MB（新 Rust+Slint 界面）+ `SgLink-Legacy.exe` 46.6 MB（旧壳兼容）+ `sglink_ffi.dll` + 防火墙脚本 |
| 产物下载 | https://github.com/shiguang999/sglink/actions/runs/48575553885 （artifact `sglink-windows-x64`，id 16421894454） |
| 产物 | Android APK（arm64 + x86_64）、Windows zip（SgLink.exe + SgLink-Legacy.exe） |

## 四、已知未完成项（如实标注）

| 项 | 状态 | 说明 |
|---|---|---|
| 蓝牙真实广播/扫描 I/O | 部分实现 | `sglink-ble` 已完成载荷编解码（24 字节 Beacon）+ 三平台可用性探测 + 设置页状态显示；真实 BLE 广播/扫描需 `btleplug` + 蓝牙硬件，CI 容器无法验证 |
| 服务器上实际部署 sglink-relay | 未部署 | 部署文件已备（`deploy/`），需在有公网 IP 的机器上执行 |
| 中继 TLS | 未实现 | 当前明文，靠 nginx 443 分流；TLS 需客户端同步改 |
| macOS / iOS 构建 | 未完成 | 本机 Intel Mac 缺工具链，GitHub macos runner 排队/取消 |
| ID 连接的跨网自动寻址 | 已实现代码 | 依赖服务器上跑 relay，尚未真机联调 |
| 聊天文件/图片 | 未实现 | 当前纯文本（按你确认的范围） |

## 五、如何验收

```bash
# 1) 代码与测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # 39 个套件

# 2) 桌面界面（Linux 容器内可见）
DISPLAY=:99 SLINT_BACKEND=winit-software cargo run -p sglink-ui

# 3) Windows 包
#    GitHub Actions → windows-build → artifact sglink-windows-x64 → SgLink.exe

# 4) Android
./scripts/build-android-apk.sh
adb install -r dist/mobile/sglink-android-arm64.apk
```

## 六、下一步建议（生产可用前）

1. 在你服务器上部署 `sglink-relay`（`deploy/compose.relay.yaml`）+ nginx stream 443 分流
2. 真机跨网联调：手机 4G → 你的服务器 → 电脑（镜像 + 控制 + 聊天）
3. 中继加 TLS/鉴权
4. 蓝牙传输实现
5. macOS / iOS 构建通道打通
