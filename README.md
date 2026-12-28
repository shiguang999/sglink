# SgLink

[![workspace CI](https://github.com/shiguang999/sglink/actions/workflows/workspace-ci.yml/badge.svg?branch=dsh-1.0)](https://github.com/shiguang999/sglink/actions/workflows/workspace-ci.yml)

**跨平台设备互联 + 远程控制**（Rust 为主）。

> **当前阶段（2026-12-28）**：**只做远程控制**（Windows / macOS / Linux / Android + Web 客户端），**互联下一期**。**S0–S24 进展见 [计划-v8-实施计划](docs/ai/计划-v8-实施计划.md)**；证据口径见 [验收报告](docs/ai/计划-v8-验收报告.md) / [跨平台验证](docs/ai/调研-跨平台验证.md)。服务端镜像 **v0.6.0**（coturn 并入 `sglink-server` 单容器）已部署；桌面安装包 **v0.1.2**（macOS x86_64/arm64、Windows x64）已发布；默认服务器 **`api.sglink.jdouzi.net:9585`**；Web L3 默认 `/mxpyrd` WS 载具（失败回退 `/relay`）。
> **2026-12-27（WP19h）**：legacy CrossDesk C++/旧 Web/旧 Android 壳目录（`client/`、`services/`、`bindings/`、`docker/`、`apps/web/`、`apps/android-shell/`）及旧构建脚本、旧 workflow 已删除；`client/` 最后的 ignored 残留（`client/apps/harmony/.idea/workspace.xml`）也已于 2026-12-28 删除；仓库只保留当前 Rust 技术栈。
> **2026-12-27（WP19j）**：Rust 工作区目录 `crates` 已改名 `packages/`（包名、分组不变）；顶层目录作用与状态见下方「目录」，24 个包见 [packages/README.md](packages/README.md)。
> **文档（2026-12-28 重组）**：[docs/README.md](docs/README.md) 按 **开发 dev / 部署 deploy / 使用 usage / AI 开发 ai** 四类导航；上手看 [使用指南](docs/usage/使用指南.md)，变更见 [近期变更](docs/dev/近期变更.md)。
> 权威设计：[连接与端口方案 v7](docs/deploy/连接与端口方案-v7-四级回落.md) · [技术框架选型 v5](docs/ai/技术框架选型-v5-全平台与音视频.md) · [开发计划 v8](docs/ai/计划-v8-实施计划.md) · [远程页 v4 原型](docs/design/proto/remote-v4.html) · [文档索引](docs/README.md)

许可证：**AGPL-3.0-or-later**（见 [LICENSE](LICENSE)）。第三方许可审计见 [参考-许可审计](docs/ai/参考-许可审计-desk-gitea-demo.md)。

---

## 连接模型（v7 四级回落）

自动、前一级失败才下一级；成功后界面显示当前层级。

| 级 | 方式 | 数据过服务器 | 端口 |
|---|---|---|---|
| **L1** | 局域网直连（mDNS / 手工 IP） | ❌ | 被控端 **9587 TCP+UDP**（本机放行） |
| **L2** | P2P 直连（WebRTC ICE + STUN） | ❌ | STUN **9585/UDP**；客户端临时 UDP |
| **L3** | 自研 TCP 中继（mxpyrd 原生帧；浏览器经 `/mxpyrd` WS 载具） | ✅ | **9585/TCP**（与信令同端口，首字节 `0x00` 分流） |
| **L4** | TURN 中继（webrtc-rs；coturn multiplex-peer） | ✅ | **9586/UDP**；按需 50000–60000 |

**服务端端口**：`9585 TCP`（信令 WS `/ws` + mxpyrd 原生帧 + `/mxpyrd` WS 载具 + 旧 `/relay` legacy）· `9585/UDP`（coturn STUN + TURN 控制）· `9586/UDP`（coturn TURN 中继，multiplex-peer）· `9588/TCP`（管理台，仅本机）· `9589/TCP`（Web 客户端）。默认接口域名 **`api.sglink.jdouzi.net:9585`**；`sglink.jdouzi.net` = Web 页面（HTTPS 反代 9589）。
**Web 客户端** L3 = `/mxpyrd`（WS 承载 mxpyrd 字节流）；失败回退旧 `/relay`。L1/L2 → L4 照旧。详见 [调研-P2P直连与端口对照](docs/ai/调研-P2P直连与端口对照.md) / [调研-Web端L3迁移mxpyrd](docs/ai/调研-Web端L3迁移mxpyrd.md)。

---

## 技术栈（截至 S9）

| 层 | 选型 |
|---|---|
| 核心 | **Rust** workspace（24 个共享 crate + `apps/android/rust`，edition 2024；见 [packages/README.md](packages/README.md)） |
| 桌面 UI | **Slint**（`packages/ui/sglink-ui`，远程页 4 Tab：ID 连接 / IP 连接 / 屏幕墙 / 我的设备） |
| Android | **Rust + Slint**（`apps/android/`，android-activity NativeActivity + Skia；Gradle 只打包；旧 Java shell 已于 2026-12-27 WP19h 删除）；ADR-0004 |
| Web | 浏览器原生 WebRTC + DataChannel（规划） |
| WebRTC | **webrtc 0.21.5（webrtc-rs）**：DataChannel、H.264/Opus track、STUN/TURN（`packages/core/sglink-rtc`） |
| 媒体质量 | `packages/core/sglink-media`：码率表（对齐 CrossDesk）、质量偏好、QoS 自适应、OpenH264 封装 |
| 信令/中继 | `packages/core/sglink-link`：WS `/ws` 信令客户端、`/relay` 配对、relay token、连接码握手 |
| 服务端 | Rust：axum + tokio + SQLite + Argon2 + admin API/页面 + TURN 临时凭据（`packages/domain/sglink-server`） |
| 回落引擎 | `packages/core/sglink-connect`：L1→L2→L3→L4 超时/降级/重连/强制/禁用/Web 预设 |
| 身份/鉴权 | Ed25519 设备身份 + 6 位连接码 challenge-response（BLAKE3/常量时间/防重放，`sglink-identity`） |
| 设备档案 | `packages/domain/sglink-devices`：别名/分组/信任/最近连接，原子 JSON |
| 采集/硬编/注入 | 规划：RustDesk `scrap` / `enigo` / `hwcodec`（S4+） |
| 许可 | AGPL-3.0-or-later（第三方 GPL/MPL/Apache 兼容） |

---

## 平台与验证（2026-12-26）

> 口径：**A = 全量测试在本平台真实跑过并通过** · **B = 只验证了某个维度（交叉编译/模拟器/单浏览器）** · **C = 未验证**。
> 证据、命令与未验证清单见 **[跨平台验证结论](docs/ai/调研-跨平台验证.md)**。

| 平台 | 结论 | 证据（可复核） |
|---|---|---|
| **macOS** 12.6.9 x86_64 + `macos-latest` CI | **A · 已验证（本机 + CI）** | 本机 `cargo test --workspace` 全绿（722 tests）、clippy/fmt 干净；Slint femtovg 真窗口多轮截图；xcap 真实抓帧 2560×1440；CI run **51955535866**（macos-latest，11m52s）全绿 |
| **Linux**（GitHub Actions `ubuntu-latest`） | **A · 已验证（CI）** | `workspace-ci` run **51955535866**（commit `7ff900c`，3m55s）：fmt / clippy / test / `check-conventions --strict` 全部 success（前次 51925849365 亦全绿）ss |
| **Windows**（GitHub Actions `windows-latest`） | **A · 已验证（CI）** | `workspace-ci` run **51955535866**（windows-latest，10m28s，13 步全绿）：fmt / `clippy --workspace --all-targets -D warnings` / `cargo test --workspace` / `check-conventions --strict`；**窗口/采集/注入未在 Windows 实机跑**（仅构建+单测）；**GUI/采集/输入注入未在 Windows 实机验证**。历史交叉编译结论见 [跨平台验证](docs/ai/调研-跨平台验证.md) §1 |
| **Android**（x86_64 模拟器 API 34） | **B · 部分验证** | 控制端 L3 e2e 8.6fps·640×360 + 触摸输入；被控端 MediaProjection 抓帧 1080×2220 + MediaCodec H.264 探针；**arm64 真机未测** |
| **Web**（Chrome） | **B · 部分验证** | Chrome↔Rust：L2 19/19、WebCodecs 30/30、L3 44/44、经 nginx TLS 15/15；**Safari / Firefox / Edge 未测** |
| **鸿蒙** HarmonyOS | **C · 未验证（仅构建）** | OpenHarmony SDK 7.0(API 26) 交叉编译 + Node E2E + 未签名 HAP；**无远控功能、未装机、无真机** |

**注意**：当前**不能**声称「全平台支持」——只有 macOS 与 Linux 有全量测试证据；Windows 尚无任何运行时证据。

---

## 进度（历史汇总；最新 S19–S24 见 [计划-v8-实施计划](docs/ai/计划-v8-实施计划.md)）

| 模块 | 状态 |
|---|---|
| `sglink-identity` 连接码握手（challenge-response） | ✅ 36 tests |
| `sglink-devices` 我的设备档案 | ✅ 35 tests |
| `sglink-connect` 四级回落引擎 | ✅ 25 tests |
| `sglink-rtc` WebRTC（webrtc-rs）：DataChannel / mock TURN / media smoke | ✅ 9 tests |
| `sglink-link` 中继客户端 + 信令客户端（register/lookup/signal/pair） | ✅ 28+ tests |
| `sglink-media` 码率表 / QoS / OpenH264 | ✅ 45 tests |
| `sglink-server` v2：SQLite 账号/设备/管理台/TURN 凭据 + 信令/中继 | ✅ 32 tests |
| `sglink-ui` 远程页 4 Tab（Slint，v4 原型落地） | ✅ 截图 `docs/design/live/46-slint-remote-v4-id.png`（47–49 已于 2026-12-27 精简） |
| `sglink-flow` 连接编排（signal + webrtc L2/L4 + relay L3） | ✅ 38 tests（含 mock TURN、L2/L3 e2e） |
| 媒体↔RTC 联动（VideoEncoder→H264→Rtp→Decoder） | ✅ 8 帧回环 |
| coturn `multiplex-peer` 同号 9586 | ✅ 补丁 + 实测（Linux 容器：v4+v6 同 19586，TURN 中转 5/5） |
| **Web 客户端（9589，`apps/web-v7/`）** | ✅ 登录/设备/WebRTC；**Chrome ↔ Rust L2 互通 19/19**；截图 `design/live/50–51` |
| **UI 连接接线**（`sglink-ui` → `sglink-flow`） | ✅ 设备 ID 规范化、flow 连接、在线保活、层级/attempts 显示 |
| **音频**（`sglink-audio`，Opus 0.4 + libopus） | ✅ 18 tests（FEC/PLC/DTX/码率；Opus RTP track 回环 corr 0.999） |
| **屏幕流**（`sglink-stream`，Media/Input 经 flow DataChannel） | ✅ 18 tests（8 帧 L2 回环解码 + 输入往返 + L3 变体） |
| **桌面输入**（`sglink-input`，enigo 注入 + 映射） | ✅ 24 tests（真实注入待 macOS 辅助功能授权） |
| **屏幕采集**（`sglink-media::capture`，xcap） | ✅ 真实抓帧 2560×1440（macOS）；58 unit + smoke |
| **flow 被动接入**（`accept_incoming` / `connect_peer_as_offerer`） | ✅ 52 tests |
| **stream 会话**（`HostSession` / `ControllerSession`，帧+输入注入） | ✅ 35 tests（8 帧 + 18 DesktopInput） |
| **真实 STUN/TURN 联调**（coturn 4.19.2 + 补丁 + webrtc-rs） | ✅ L2 STUN / L4 TURN 成功；F1 TURN URL→9585 已修；F2 → **标准 TURN 端口池**（推荐，已实测）；`relay-threads=2` 仅概率性 |
| **UI 远程控制接线**（控制端收帧→镜像窗口→输入；被控端 accept→采集→编码→注入） | ✅ 26 unit + 7 integration；L3 冒烟 3 帧 1280×720 + Tap/Key |
| **Web 客户端视频/输入**（WebCodecs H.264 + canvas + 输入） | ✅ Chrome↔Rust HostSession 30/30（30 帧 / 6 输入→18 DesktopInput）；截图 `design/live/52` |
| **TLS/HTTPS**（`wss://`/`https://`，rustls + `SGLINK_TLS_EXTRA_CA`） | ✅ wss signal/relay + https token/turn creds 测试（rcgen 自签 CA + TLS 代理） |
| **音频 I/O**（cpal 0.18 采集/播放 + Opus 音频帧） | ✅ 4 输入/5 输出枚举；真实采集 300ms 14 帧；stream Opus 13 帧 corr 0.998 |
| **我的设备真实档案**（`sglink-devices` → UI 列表/筛选/搜索/连接/最近连接） | ✅ 36 unit + 7 integration（截图 55–58 已于 2026-12-27 精简） |
| **L1 局域网直连 9587**（`sglink-flow::lan`：连接码握手 + `LanListener`/`lan_connect` + L1 probe） | ✅ flow 61 tests（4 个 lan e2e） |
| **音频会话**（HostSession/ControllerSession + Opus 音频帧） | ✅ stream 53 tests；stereo 20 帧 corr 0.9998 |
| **采集性能**（`to_yuv420` 快路径 + Q8 定点 resize + bench） | ✅ 2560×1440 **12.8ms**（release）；xcap 73.7ms 成瓶颈；1280×720 target 10.3fps |
| **Android Rust 化**（Slint + android-activity；APK + 模拟器截图） | ✅ APK 17.1MB；`docs/design/live/59-android-rust-home.png`；ADR-0004 |
| **架构与目录规范**（分层/命名/决策树 + 清理清单 + 检查脚本） | ✅ `docs/dev/架构总览与目录规范.md`、ADR-0005、`scripts/check-conventions.sh` |
| **Android 接 flow/stream**（连接页 + H.264 画面 + 触摸输入；L3 e2e） | ✅ APK + 模拟器：`TCP 中继` 8.6fps·640×360；点画面 → host `input_events=1 desktop_events=3`；截图 64–66；**NDK r30 必需** |
| **UI IP 模式接 L1 LAN**（9587 + 连接码握手；被控端 LanListener） | ✅ 40 unit + 7 integration |
| **Web L3（WebSocket `/relay` + WebCodecs）** | ✅ Chrome↔Rust 44/44（30 帧 decoded + 6 输入→18 DesktopInput）；截图 61 |
| **规范 P1 清理** | ✅ WARN 46→6；`verify-all.sh` 门禁更新；截图去重；13 crate README |
| **连接码握手接入 flow（D09=B）** | ✅ L2/L3/L4 建连后 challenge-response；`FlowConfig::with_connection_code`；6 个 code-auth e2e；UI ID/被控端已传码 |
| **AEC/NS/AGC**（`webrtc-audio-processing` 2.1，可选 feature `aec`） | ✅ `--features aec`：43 unit + 8 codec + … 全绿（需 meson+ninja；默认不编） |
| **采集吞吐**（后台连续抓帧 + 只留最新帧；HostSession 非阻塞） | ✅ 1280×720 7→11 fps、540p 8→13、360p 9→14；会话每秒服务音频/输入 374–433 次 |
| **规范 WARN→0** | ✅ `check-conventions --strict` ERROR 0 / WARN 0；调研重命名；tests/common |
| **Android S12**：连接码字段 + 首帧状态文案（截图 67–69 已于 2026-12-27 精简） | ✅ L3 e2e 复跑 800 帧 8.7fps；Ndk r30 |
| **真实 nginx TLS 反代**（Docker nginx:alpine + 自签 CA） | ✅ wss 信令 + wss `/relay` L3 + https API；Chrome 经 nginx L3 + WebCodecs 6 帧（15/15）；截图 70 |
| **Android 被控端可行性 + 探针**（JNI MediaProjection） | ✅ 授权 Intent + 系统授权框实测；⛔ `android-activity` 0.6 无 `onActivityResult` → 令牌/采集未做；截图 71–75 |
| **H.264 编码性能**（OpenH264 基准 + 参数穷举） | ✅ 720p 8.8ms/114fps（低熵）、噪声 48.8ms；瓶颈采集；硬编选型未接 |
| **Android 被控端抓一帧**（HostAgent 透明 Activity → MediaProjection → VirtualDisplay → ImageReader → PNG） | ✅ 实测 1080×2220 PNG 272030 字节 / 非黑 94.4%；取消路径 OK；截图 76–79 |
| **VideoToolbox 硬编探测** | ✅ 本机 HW 编码器可用（noise 8.4ms vs 软编 48.4ms）；crate 需 Swift 5.9 被阻 → 未接入；`vt-probe` feature |
| **Android 音频调研 + IME 竞态修复** | ✅ cpal AAudio 后端 `cargo check --target android` 通过（未进 APK）；IME 加 live 镜像（未复测） |
| **屏幕墙接真实档案**（档案→tiles；空态；tile-open→连接；device-more→toggle trusted） | ✅ 45 unit + 7 integration（截图 80–83 已于 2026-12-27 精简） |
| **CI 门禁更新**（workspace-ci.yml + 旧 workflow 停用 + apt 依赖） | ✅ YAML 校验通过（未在 Actions 实跑）；调研-CI门禁现状 |
| **Android 被控端多帧 + MediaCodec 探针** | ✅ 多帧 4/10 帧 9.87fps；**MediaCodec H.264 11 帧 / 321 kbps / 3.66 fps**（hw=false）；截图 84–87 |
| **Android 编码码流→宿主解码闭环** | ✅ `host_encoded.h264`（11 帧/121579B/15 NAL/SPS+PPS/622×1280）→ `decode_h264_file` → **11 帧全解出、首帧非黑 94.4%**；截图 88–89 |
| **UI 添加设备表单 + device-more 菜单**（重命名/分组/信任/删除） | ✅ 51 unit + 7 integration |
| **跨平台验证口径** | ✅ macOS/Linux=A、Windows=B（交叉 12/24 crate）、Android/Web=B、鸿蒙=C；不声称全平台 |
| **Linux CI 实跑全绿** | ✅ run 51925849365（fmt/clippy/test 716/conventions --strict，9m25s） |
| 公网真实 CA、Android 被控→网络推流/注入、硬编接入、Android 音频集成、Windows 全量 CI、arm64 真机 | ⏳ 后续 |

**验证**：`cargo test --workspace` → **722 passed, 0 failed**（S16 末，macOS）；GitHub Actions Ubuntu 全绿（716 时点）；clippy workspace 干净；fmt；`check-conventions --strict` WARN 0。

---

## 快速开始

```bash
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_HOME=/tmp/cargo-home           # 本机缓存（可用默认 CARGO_HOME）

cargo test --workspace                       # 全量测试
cargo run -p sglink-server                   # 服务端（9585 信令+中继 / 9588 管理台 / 9589 Web）
cargo run -p sglink-server -- --help         # 角色/端口/DB/TURN 配置
cargo run -p sglink-ui                       # 桌面 UI（Slint，需要图形环境）
```

部署：`deploy/README.md`（v0.6.0 单容器：`sglink-server` 内置 coturn 4.19.2；compose、nginx/TLS、排错）；用户安装/连接见 [使用指南](docs/usage/使用指南.md)；旧端口文档已过期（`deploy/README.md` 有标注）。

---

## 目录

2026-12-27（WP19j）起 Rust 工作区目录由 `crates` 改名为 `packages/`，包名与分组不变。
每个包做什么、是否还在用，见 [packages/README.md](packages/README.md)。

| 目录 | 做什么 | 状态 |
|---|---|---|
| `packages/` | Rust workspace：24 个共享包，分 `core`（15）/ `platform`（3）/ `domain`（3）/ `ui`（1）/ `tools`（1）/ `frozen`（1）六组 | 活跃（`frozen/sglink-p2p` 冻结；旧契约包只修不扩） |
| `apps/` | 平台客户端：`android/`（Rust + Slint）、`web-v7/`（9589 Web 客户端）、`desktop/`（桌面安装包资源） | 活跃 |
| `deploy/` | 服务端容器镜像、compose、coturn、nginx/TLS 配置与部署说明 | 活跃（部署用） |
| `docs/` | 四类文档：`dev/`（开发规范/架构/ADR/协议）、`deploy/`（部署/端口/TLS/TURN）、`usage/`（使用指南）、`ai/`（计划/调研/参考/技术方案/选型/产品设计/归档）；资源 `design/`、`images/`、`upstream/`；索引见 [docs/README.md](docs/README.md) | 活跃；`ai/archive/`、`upstream/` 为只读历史 |
| `scripts/` | 构建、打包、联调与门禁脚本（`verify-all.sh`、`check-conventions.sh`、`check-doc-links.py` 等） | 活跃 |
| `assets/` | 品牌图标与托盘资源（`assets/brand/`，安装包与 Android 图标源） | 活跃 |
| `.github/` | GitHub Actions：`workspace-ci.yml`（门禁）、`release.yml`（安装包发布） | 活跃 |
| `.workflow/` | Gitee Go 的 Rust CI 配置 | 活跃（Gitee 镜像用） |
| `dist/`、`target/` | 本机构建产物与 Cargo 缓存（`.gitignore`） | 生成物，不入库 |
| `desk-gitea-demo/`、`gitdemo/` | 本地上游克隆的对照参考（`.gitignore`） | 本地参考，不入库 |

---

## 文档入口

完整导航见 [docs/README.md](docs/README.md)（开发 / 部署 / 使用 / AI 开发四类）：

- [使用指南](docs/usage/使用指南.md) — 安装、ID/IP 连接、Web 端、设置 → 网络、端口、FAQ
- [开发规范](docs/dev/开发规范.md) / [架构总览与目录规范](docs/dev/架构总览与目录规范.md) / [近期变更](docs/dev/近期变更.md)
- [连接与端口方案 v7](docs/deploy/连接与端口方案-v7-四级回落.md) — 四级回落 + 端口定稿；[部署文档](deploy/README.md) — v0.6.0 单容器部署
- [开发计划 v8](docs/ai/计划-v8-实施计划.md) — 工作流 WP1–WP10 + S0–S24 进展
- [技术框架选型 v5](docs/ai/技术框架选型-v5-全平台与音视频.md) · [技术方案 v4](docs/ai/技术方案-v4-远程控制.md) · [产品设计 v3](docs/ai/产品设计-v3.md)
- [AI 开发文档](docs/README.md#ai-开发文档ai) — 计划 / 调研 / 参考 / 技术方案 / 归档
