# SgLink

> 任意两台设备，任意网络，任意方向——既能长期互联协同，也能临时远程接管。

SgLink 是一个跨平台设备互联与远程控制产品：Windows / macOS / Linux / Android / 鸿蒙（HarmonyOS）客户端 + 浏览器 Web 主控端 + 可自建服务端（信令 / 中继 / 管理台）。

- **互联模式**：长期在线的文件、剪贴板、通知、消息/通话、屏幕共享通道，低打扰、双向对等。
- **远程模式**：按需发起、强授权的看屏 + 控键鼠 + 传文件会话，会话结束即断开。
- 两种模式共用同一套发现、配对、加密、打洞与中继设施。

许可证：**AGPL-3.0-or-later**（见 [LICENSE](LICENSE)）；第三方组件许可见 [ATTRIBUTION](third_party/ATTRIBUTION.md)。

## 当前架构：融合架构 v2.0（以 SgLink 为主干）

**不 fork 任何单一开源项目**：以本仓库为主干，按"能力最优"从 demo 开源项目复制代码融合，统一品牌与工程规范。

| 层 | 采用来源 | 落地位置 |
|---|---|---|
| 媒体栈（WebRTC：ICE/SRTP/TURN，H.264/HEVC/AV1 硬编） | **CrossDesk / MiniRTC** | `client/deps/submodules/minirtc/` |
| 桌面（Slint）/ Android（Java）/ 鸿蒙（ArkTS）/ iOS 壳 | **CrossDesk** | `client/apps/` |
| 浏览器主控端（WebRTC + JS） | **CrossDesk Web** | `apps/web/` |
| 信令 / 设备认证 / 在线状态 / TURN 凭证 / 管理后台 | **CrossDesk Server** | `services/server/` |
| 协议 / 配对（QR+短码+SAS）/ 互联能力（通知/短信/通话/剪贴板/文件/相册/摄像头） | **NectarLink core**（Rust, MPL） | `third_party/nectarlink/core/` |
| Android 被控（MediaProjection+无障碍+音频）、Windows 无人值守/虚拟显示 | **RustDesk**（参考实现，按需移植） | `third_party/rustdesk/` |
| SgLink 自有 Rust 业务核心（协议/身份/授权/会话/互联/FFI） | 新建（`sglink-proto` 以 NectarLink 为起点） | `crates/`（M1，骨架已完成） |
| QUIC+ICE 隧道 / 浏览器 WebRTC 接收 / 多端签名打包 | **PiuLink**（GPL-3.0 引擎；NC 部分仅参考） | `third_party/piulink/` |
| Windows 服务/锁屏、relay 负载均衡、Web 网关、Android 最小权限样本 | **mxpyrd**（GPL-3.0） | `third_party/mxpyrd/` |

完整论证与集成边界见 **[融合架构 v2.0](docs/融合架构-v2.md)**，决策记录见 [ADR-0003](docs/adr/0003-融合架构与按能力复制.md)。

## Rust 业务核心（M1）

```
crates/sglink-proto        协议：分帧/CBOR 信封/消息/配对/视频包（MPL-2.0，NectarLink 派生）
crates/sglink-identity     Ed25519 设备身份、配对记录、信任库
crates/sglink-authz        宿端签名限时票据、Scope、审计
crates/sglink-session      会话状态机、流多路复用、Transport 抽象
crates/sglink-interconnect 互联模式：剪贴板/文件/通知/消息/通话
crates/sglink-ffi          C ABI（设备身份/版本），供 Flutter/Java/ArkTS
```

```bash
CARGO_HOME=/tmp/cargo-home cargo test --workspace   # 12 个测试套件全绿
```

详见 [docs/M1-Rust核心.md](docs/M1-Rust核心.md)。

## 下载 / 发行版

- 最新预览：**[SgLink M1 预览 v0.1.0-m1](https://gitee.com/weixy0719/sglink/releases/tag/v0.1.0-m1)**
  （Linux x86_64 包：客户端/CLI/服务端/控制面/票据工具/FFI 库，含 sha256）
- 打包：`./scripts/package-release.sh v0.1.0-m1`；发布流程见 [docs/发布流程.md](docs/发布流程.md)

## 仓库结构

```
client/            客户端工程（复制自 CrossDesk，保持其内部相对路径可直接构建）
  apps/desktop     Slint 桌面（Windows/macOS/Linux）+ 平台采集/编码/注入
  apps/android     Android 控制端（Java + JNI + MiniRTC）
  apps/ios         iOS 控制端（P2）
  apps/harmony     鸿蒙（ArkTS + native，含 2in1 被控）
  apps/cli         CLI 主控
  libs/            wire / controller / terminal（共享协议与状态机）
  deps/submodules/minirtc/   MiniRTC 媒体栈（源码内置）
services/server/    信令 + TURN + SQLite + 管理台（LGPL）
apps/web/           浏览器主控端
third_party/        上游参考代码 + ATTRIBUTION
crates/             SgLink Rust 核心（M1 起）
docs/               需求 / 架构 / 规范 / 参考 / ADR / 上游归档
demo/               本地参考项目克隆（不入库）
```

## 已确认的产品决策

| 决策 | 结论 |
|---|---|
| 产品/包名 | **SgLink**，包名 `com.sglink.*`（Android `com.sglink.client`、鸿蒙 bundle `com.sglink.client`） |
| 目标用户 | **个人多设备优先**（手机↔电脑、电脑↔电脑） |
| 许可证 | **AGPL-3.0 全开源** |
| Android 被控 | **进首版**，接受杀软误报（最小权限 + 双 flavor + 申诉，见技术框架 8.5） |
| 签名 | **先自签名**，企业证书/公证/鸿蒙 ACL 后续升级 |
| 托管/发布 | **Gitee**（代码托管 + Releases 发布渠道），分支 `dsh-1.0` 直接提交 |
| 软著/APP 备案 | 不做 |
| 平台边界 | 鸿蒙手机仅主控；无人值守仅 Windows 完整；iOS 为 P2 |

## 文档

| 文档 | 内容 |
|---|---|
| [产品需求文档](设备互联与远程控制-产品需求文档.md) | 产品定位、功能需求 FR-1~9、非功能指标、分期计划 |
| [融合架构 v2.0](docs/融合架构-v2.md) | **当前有效架构**：能力来源矩阵、分层与集成、仓库布局、复制规则、里程碑、风险 |
| [技术框架 v1.1](docs/技术框架-v1.md) | 协议/安全/授权/平台能力等设计依据（传输/UI/服务端部分已被 v2 取代） |
| [参考项目](docs/参考项目.md) | demo 内 5 个项目的拆解、版本、许可、借鉴点 |
| [开源组件清单](docs/开源组件清单.md) | 依赖与版本规则、许可白/黑名单 |
| [开发规范](docs/开发规范.md) | 开源优先、最新稳定版、先定义后编码、编码/CI/评审规范 |
| [包结构设计](docs/包结构设计.md) | 分层、crate 职责、依赖方向 |
| [技术验证清单](docs/技术验证清单.md) | Spike 清单与 Go/No-Go 门禁 |
| [ATTRIBUTION](third_party/ATTRIBUTION.md) | 第三方代码来源/版本/许可证/修改登记 |

## 里程碑

| 阶段 | 内容 | 预估 |
|---|---|---|
| **M0 基线** | 导入代码编译通过；品牌化（`com.sglink.*`、SgLink 名称/图标）；三端互通（PC↔PC、手机控 PC、浏览器控 PC）；CI；Gitee v0.1 预览 | 4 周 |
| **M1 核心** | Rust 核心（协议/身份/授权/审计/文件）接入；服务端扩展 | 10 周 |
| **M2 互联** | NectarLink 互联能力（通知/短信/通话/剪贴板历史/相册/摄像头）；鸿蒙发布；多屏/弱网 | 10 周 |
| **M3 可信** | Android 被控、Windows 无人值守/虚拟显示、策略与管理台 | 10 周 |
| **M4 增强** | iOS、录制、外设共享、团队能力 | — |

## 参与

见 [CONTRIBUTING.md](CONTRIBUTING.md)、[开发规范](docs/开发规范.md)；安全问题见 [SECURITY.md](SECURITY.md)。
