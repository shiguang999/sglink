# SgLink

> 任意两台设备，任意网络，任意方向——既能长期互联协同，也能临时远程接管。

SgLink 是一个跨平台设备互联与远程控制产品：Windows / macOS / Linux / Android / 鸿蒙（HarmonyOS）客户端 + 浏览器 Web 主控端 + 可自建服务端（信令 / 中继 / 管理台）。

- **互联模式**：长期在线的文件、剪贴板、通知、屏幕共享通道，低打扰、双向对等。
- **远程模式**：按需发起、强授权的看屏 + 控键鼠 + 传文件会话，会话结束即断开。
- 两种模式共用同一套发现、配对、加密、打洞与中继设施。

**目标用户：个人多设备用户优先**（手机↔电脑、电脑↔电脑）。许可证：**AGPL-3.0-or-later**（见 [LICENSE](LICENSE)）。

## 当前状态

**技术框架已确认（v1.1，2026-12-05），进入 Spike 验证阶段；尚未开始编码。**

| # | 已确认决策 |
|---|---|
| 1 | 核心 Rust 单一 workspace，五端 + 服务端 + Web 复用 |
| 2 | 传输 iroh 1.6（QUIC/打洞/自建中继/路径迁移） |
| 3 | 编解码只走系统/硬件（避 x264/x265 与专利陷阱） |
| 4 | UI：Flutter（Win/mac/Linux/Android）+ ArkTS（鸿蒙）+ React（Web/管理台） |
| 5 | 服务端 Rust（axum + iroh-relay），Docker Compose 自托管 |
| 6 | **AGPL-3.0 全开源** |
| 7 | **开源优先、最新稳定版、不重复造轮子** |
| 8 | **Android 被控进首版**（接受误报，最小权限 + 申诉） |
| 9 | **先自签名**，企业证书/公证/ACL 后续升级 |
| 10 | 鸿蒙手机仅主控端；iOS 为 P2；无人值守仅 Windows 完整 |

## 文档

| 文档 | 内容 |
|---|---|
| [产品需求文档](设备互联与远程控制-产品需求文档.md) | 产品定位、功能需求（FR-1~9）、非功能指标、分期计划 |
| [技术框架 v1.1](docs/技术框架-v1.md) | 总体架构、逐项选型论证、平台能力矩阵、关键流程、许可策略、里程碑、决策状态 |
| [一页决策摘要](docs/技术框架-决策摘要.md) | 非技术同事/合作方速览 |
| [参考项目](docs/参考项目.md) | demo 内 5 个开源项目 + 上游参考的拆解、版本、许可、复用矩阵 |
| [开源组件清单](docs/开源组件清单.md) | 已核实最新稳定版、许可、用途、版本规则、许可白/黑名单 |
| [开发规范](docs/开发规范.md) | 开源优先、最新版、先定义后编码、编码/CI/评审/开源工程规范 |
| [包结构设计](docs/包结构设计.md) | workspace 分层、每 crate 职责/接口/依赖方向、开发前冻结清单 |
| [技术验证清单](docs/技术验证清单.md) | 11 个高风险 Spike 与 Go/No-Go 门禁 |

## 技术框架一句话

**Rust 单一核心**（协议/加密/传输/媒体/平台能力）+ **iroh**（QUIC、打洞、自建 relay、多路径迁移）+ **OS 原生编解码** + **Flutter / ArkTS / React 多壳** + **Rust 服务端**（axum 控制面 + iroh-relay + 内嵌管理台）。

详见 [技术框架 v1.1](docs/技术框架-v1.md)。

## 仓库规划（确认后落地）

```
crates/     sglink-proto / crypto / identity / transport / session / media /
            codec / capture / render / input / clipboard / files / notify /
            audio / authz / core / ffi / testkit
apps/       desktop(Flutter) / android(Flutter+Kotlin) / harmony(ArkTS)
            web(React) / admin(React)
services/   control(axum) / relay(iroh-relay) / gateway(WebRTC)
deploy/     docker compose / caddy / systemd
docs/       PRD / 技术框架 / 参考项目 / 开源组件清单 / 开发规范 / 包结构 / spikes / adr
third_party/ 仅许可兼容的必要 vendored 代码（附 ATTRIBUTION）
```

包与依赖规则见 [包结构设计](docs/包结构设计.md)。

## 参考项目（demo/）

| 项目 | 借鉴点 | 许可 | 复用（AGPL 路线） |
|---|---|---|---|
| [RustDesk](https://github.com/rustdesk/rustdesk) 1.5.3 | 硬编矩阵、采集/注入封装、Flutter 壳、hbbs/hbbr、Android 被控 | AGPL-3.0 | ✅ 三件套 + 设计 |
| [CrossDesk](https://github.com/kunkundi/crossdesk) v1.7.8 | 鸿蒙采集/注入、WSS 信令、TURN、Web 客户端、多端打包 | 客户端 GPL-3.0 / server LGPL-3.0 | ✅ 鸿蒙 native（并入 AGPL）+ 设计 |
| [NectarLink](https://github.com/thtbee/nectarlink) v0.1.7 | 协议分层、配对/SAS、能力协商、iroh 用法、FFI | core MPL-2.0 / apps GPL-3.0 | ✅ core 复用 |
| [PiuLink](https://github.com/ATIpiu/PiuLink-Community) 0.2.258 | QUIC+ICE 隧道、浏览器接入、多端签名 | 自有 PolyForm-NC / 引擎 GPL-3.0 | ❌ 仅设计 |
| [mxpyrd](https://github.com/mxpyrd/mxpyrd_windows) v2.1.0 | Windows 服务/锁屏、relay 负载均衡、Web 网关、Android 最小权限样本 | GPL-3.0 | ❌ 仅设计 |

详细拆解见 [参考项目](docs/参考项目.md)。

## 参与

见 [CONTRIBUTING.md](CONTRIBUTING.md) 与 [开发规范](docs/开发规范.md)；安全问题见 [SECURITY.md](SECURITY.md)。
