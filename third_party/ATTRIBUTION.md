# 第三方代码归属与许可登记（ATTRIBUTION）

> 规则：任何从上游项目复制进本仓库的代码，都必须在此登记。修改上游文件时在"修改记录"中注明（并在代码处标 `// SgLink:`）。
> 本仓库整体许可：**AGPL-3.0-or-later**（根 `LICENSE`）；以下上游组件保留各自许可证与版权声明。

| # | 组件 | 上游 | 版本 / 基线 commit | 许可证 | 本仓库路径 | 用途 | 修改记录 |
|---|---|---|---|---|---|---|---|
| 1 | CrossDesk 客户端 | [kunkundi/crossdesk](https://github.com/kunkundi/crossdesk) | v1.7.8 / `9e598c31` | **GPL-3.0-only**（见 `client/LICENSE`） | `client/` | 桌面(Slint)/Android/鸿蒙/iOS 壳，采集/编码/注入/文件/剪贴板 | Android `applicationId/namespace` → `com.sglink.client`；鸿蒙 `bundleName` → `com.sglink.client`；iOS bundle id 同步；Android 应用名 → SgLink；用户可见文案 157 文件/950 处 → SgLink；新增 `apps/desktop/src/common/compat_cxx20.h` 并替换 8 个文件的 C++20 `starts_with/ends_with` 调用（GCC10 兼容）；`apps/desktop/xmake/targets.lua` Linux 目标追加 `add_syslinks("pcre2-8","pcre2-posix","ffi")`（glib 静态链接顺序） |
| 2 | MiniRTC | [kunkundi/minirtc](https://github.com/kunkundi/minirtc) | `967a55b`（源码内置） | **LGPL-3.0**（见 `client/deps/submodules/minirtc/LICENSE`） | `client/deps/submodules/minirtc/` | WebRTC 媒体栈（ICE/SRTP/RTP/TURN） | 未修改 |
| 3 | CrossDesk Server | [kunkundi/crossdesk-server](https://github.com/kunkundi/crossdesk-server) | `5662923` | **LGPL-3.0**（见 `services/server/LICENSE`） | `services/server/` | WSS 信令、设备认证、在线状态、临时 TURN 凭证、SQLite、Web 管理后台 | 未修改（后续扩展时登记） |
| 4 | CrossDesk Web Client | [kunkundi/crossdesk-web-client](https://github.com/kunkundi/crossdesk-web-client) | `645a81c` | **LGPL-3.0**（见 `apps/web/LICENSE`） | `apps/web/` | 浏览器主控端（WebRTC） | `manifest.json`/`index.html` 品牌文案 → SgLink |
| 5 | NectarLink core | [thtbee/nectarlink](https://github.com/thtbee/nectarlink) | v0.1.7-nightly.2 / `f633a763` | **MPL-2.0**（见 `third_party/nectarlink/LICENSES/MPL-2.0.txt`） | `third_party/nectarlink/core/` | 协议/配对/SAS/能力协商/互联能力（通知/短信/通话/剪贴板/文件/相册/摄像头）/UniFFI | 未修改（复制为 `crates/sglink-*` 起点时按 MPL 文件级义务保留） |
| 6 | NectarLink Android | [thtbee/nectarlink](https://github.com/thtbee/nectarlink) | 同上 | **GPL-3.0-or-later**（+ App Store 例外） | `third_party/nectarlink/android/` | Android 互联端（Kotlin/Compose + UniFFI）参考实现 | 未修改 |
| 7 | RustDesk | [rustdesk/rustdesk](https://github.com/rustdesk/rustdesk) | 1.5.3 / `b9328be68` | **AGPL-3.0**（见 `third_party/rustdesk/LICENCE`） | `third_party/rustdesk/` | 参考实现：Android 被控（MediaProjection/无障碍/音频）、Windows 虚拟显示/便携模式/无人值守服务 | 未修改（仅作移植参考） |
| 8 | PiuLink Rust 串流引擎 | [ATIpiu/PiuLink-Community](https://github.com/ATIpiu/PiuLink-Community) | windows-0.2.258 / `050dc2fe` | **GPL-3.0**（见 `third_party/piulink/rust-engine/LICENSE.txt`） | `third_party/piulink/rust-engine/` | QUIC+ICE 隧道、浏览器 WebRTC 接收端（web-session）、串流引擎参考 | 未修改 |
| 9 | PiuLink 自有组件（邀请服务、鸿蒙补丁） | 同上 | 同上 | **PolyForm Noncommercial 1.0.0**（禁商用） | `third_party/piulink/{rendezvous-nc-reference,harmony-client-reference}/` | 仅参考；**禁止进入发布产物、禁止商用** | 未修改 |
| 10 | mxpyrd 墨雪飘影远程（4 仓） | [mxpyrd](https://github.com/mxpyrd/mxpyrd_windows) | v2.1.0 / `5e8faca`(windows)、`9dba5f3`(server)、`2842e0a`(android)、`f9a9e84`(macos) | **GPL-3.0**（各仓 `LICENSE`） | `third_party/mxpyrd/{mxpyrd_windows,mxpyrd_server,mxpyrd_android,mxpyrd_macos}/` | Windows 服务/锁屏控制、relay 负载均衡、Web 网关（WS+WebCodecs）、Android 最小权限被控参考 | 未修改 |

> **PiuLink 特别说明**：其自有组件为 PolyForm Noncommercial 1.0（禁止商业使用），仅作为参考放入 `third_party/piulink/*-reference/`，不得编译进发布产物；`engines/rust/` 为 GPL-3.0，可并入本 AGPL 项目。

## 上游归档

- `docs/upstream/crossdesk/`：CrossDesk README（中/英/日/俄）、LICENSE、PRIVACY
- `docs/upstream/crossdesk-server/`、`docs/upstream/crossdesk-web-client/`：README、LICENSE
- `docs/upstream/nectarlink/`：协议文档、MPL-2.0 文本
- `docs/upstream/rustdesk/`：如需归档，后续补充（当前参考代码仅保留必要文件）

## 许可兼容说明

- 整仓以 **AGPL-3.0-or-later** 发布。依据 GPLv3 §13 / AGPLv3 §13，GPLv3-only 代码（CrossDesk 客户端）可与 AGPLv3 作品组合，组合作品按 AGPLv3 分发，其 GPL 部分仍保留 GPL 声明。
- LGPL 组件（MiniRTC、CrossDesk Server、Web Client）以独立库/独立进程/独立静态资源形式使用；我们提供源码与重链接能力（`client/deps/submodules/minirtc/`、`services/server/`、`apps/web/` 均为源码）。
- MPL 组件（NectarLink core）按文件级 copyleft：修改过的文件需以 MPL-2.0 提供；新增文件可为 AGPL。
- 发布产物需附带本文件与各组件许可证文本；Gitee Release 页面同时列出第三方组件清单。

## 变更记录

| 日期 | 变更 |
|---|---|
| 2026-12-05 | 首次登记 7 个上游组件（CrossDesk 客户端 / MiniRTC / CrossDesk Server / CrossDesk Web Client / NectarLink core / NectarLink Android / RustDesk 参考） |
