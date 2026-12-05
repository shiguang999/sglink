# 变更日志

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [SemVer](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### Added
- 技术框架 v1.1（决策确认稿）：总体架构、逐项选型、平台能力矩阵、许可证策略、里程碑、决策状态
- 参考项目清单（demo 5 项目 + 上游参考，含版本/许可/复用矩阵）
- 开源组件清单（2026-12-05 官方核实的最新稳定版、许可白/黑名单、版本规则）
- 开发规范、包结构设计（开发前冻结）
- 技术验证清单（11 个 Spike + Go/No-Go 门禁）
- 项目工程文件：LICENSE（AGPL-3.0）、CONTRIBUTING、SECURITY、CODE_OF_CONDUCT、ADR 模板与 ADR-0001

### Changed
- 技术决策确认：AGPL-3.0 开源、个人多设备优先、Android 被控进首版、先自签名、开源优先/最新稳定版

## [Unreleased] — 品牌化 sg / SgLink（2026-12-05）

### Added
- `assets/brand/`：sg 品牌图标母版（SVG、16–1024 PNG、ICO、ICNS、自适应图标前景、托盘单色图标）
- `scripts/gen-icons.py`：图标生成器（可重复生成各尺寸/格式）
- `scripts/apply-branding.py`：图标套用 + 各端用户可见文案替换
- `docs/品牌与图标.md`：品牌规范与各端落点

### Changed
- 各端应用图标替换为 sg 图标：macOS icns、Windows ico、Linux png、Android 自适应图标、iOS AppIcon、鸿蒙 app_icon/mobile_brand、Web favicon/manifest 全套
- 157 个文件的用户可见 "CrossDesk" 文案替换为 "SgLink"（不触碰代码标识符与上游许可声明）

## [Unreleased] — 融合架构 v2 落地（2026-12-05）

### Added
- 融合架构 v2.0：SgLink 仓库为唯一主干，按能力从 demo 复制最优实现（不 fork 单一项目）
- 导入 CrossDesk 客户端工程 `client/`（GPL-3.0-only，含 desktop/android/ios/harmony/cli/mcp、libs/wire 等）
- 导入 MiniRTC `client/deps/submodules/minirtc/`（LGPL-3.0，WebRTC 媒体栈）
- 导入 CrossDesk Server `services/server/`（LGPL-3.0，WSS 信令 + TURN + SQLite + 管理台）
- 导入 CrossDesk Web Client `apps/web/`（LGPL-3.0，浏览器主控端）
- 导入 NectarLink core `third_party/nectarlink/core/`（MPL-2.0，Rust 协议/互联/FFI 基础）与 Android 端参考
- 导入 RustDesk 参考实现 `third_party/rustdesk/`（AGPL-3.0：Android 被控、虚拟显示、便携模式）
- `third_party/ATTRIBUTION.md`（来源/版本/许可/修改登记）
- ADR-0003《融合架构：SgLink 主干 + 按能力复制开源代码》
- 包名/品牌：`com.sglink.*`、SgLink（Android/鸿蒙/iOS 包标识、Web 标题、Android 应用名）

- 导入 PiuLink Rust 串流引擎 `third_party/piulink/rust-engine/`（GPL-3.0：QUIC+ICE 隧道、浏览器 WebRTC 接收）
- 导入 PiuLink 自有组件参考 `third_party/piulink/*-reference/`（PolyForm-NC，仅参考、禁入发布产物）
- 导入 mxpyrd 四仓 `third_party/mxpyrd/`（GPL-3.0：Windows 服务/锁屏、relay 负载均衡、Web 网关、Android 最小权限样本）

### Changed
- 传输/媒体：iroh → MiniRTC（WebRTC ICE/SRTP/TURN）
- 桌面/移动 UI：Flutter → CrossDesk 原生壳（Slint/Java/ArkTS）
- 服务端：Rust axum 新写 → CrossDesk Server 基座 + Rust 控制面增强
- Rust 定位：全栈核心 → 业务核心（协议/身份/授权/审计/互联/文件）

## [0.0.0] - 2026-12-05
### Added
- 仓库初始化：产品需求文档 v1.0
