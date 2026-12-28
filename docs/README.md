# SgLink 文档索引

> 2026-12-25 整理 · **当前只做「远程控制」**（Windows / macOS / Linux / Android），**互联下一期**。
> 从下面的「★ 当前权威」看起；历史文档在 `docs/archive/`。
> **连接/端口（2026-12-24 定稿，v7.1 修订）**：[连接与端口方案-v7-四级回落.md](连接与端口方案-v7-四级回落.md)（局域网 → P2P → 自研 TCP 中继 9585 → TURN 9586）。
> **2026-12-25 新增**：架构/目录/命名 = [架构总览与目录规范.md](架构总览与目录规范.md) + [ADR-0005](adr/0005-工作区目录与命名规范.md)；legacy 清理盘点 = [调研-目录清理清单.md](调研-目录清理清单.md)。自检：`./scripts/check-conventions.sh`、`python3 scripts/check-doc-links.py`。
> **2026-12-27（WP19h）**：legacy CrossDesk 目录（`client/`、`services/`、`bindings/`、`docker/`、`apps/web/`、`apps/android-shell/`）与旧脚本/旧 workflow **已删除**；仓库只保留当前 Rust 技术栈。清理记录见 [调研-目录清理清单.md](调研-目录清理清单.md) §0.2。
> **2026-12-27（WP19j）**：Rust 工作区目录 `crates` 已改名 `packages/`（分组与包名不变）；顶层目录作用与状态见根 [README.md](../README.md)「目录」，24 个包见 [packages/README.md](../packages/README.md)。历史计划正文里的 `crates` 是当时的路径。
> **2026-12-25 P1 规范清理（cleanup-p1）**：scripts/crates SPDX、13 个缺失 crate README、`.gitignore` 本地资料、`scripts/verify-all.sh` 当前门禁；结果与遗留见清理清单 §0.1。

## ★ 架构与规范（2026-12-25 新增）

| 文档 | 内容 |
|---|---|
| [架构总览与目录规范.md](架构总览与目录规范.md) | **分层与依赖方向（L0–L4）、目录规范、命名规范、新代码决策树、本次盘点与整改优先级** |
| [adr/0005-工作区目录与命名规范.md](adr/0005-工作区目录与命名规范.md) | ADR：工作区目录与命名规范（已接受）；0000 模板与 0001–0004 见 `adr/` |
| [调研-目录清理清单.md](调研-目录清理清单.md) | **盘点 + 执行记录**：legacy 目录 / 脚本 / 文档 / 截图现状 + 归档/移动/删除建议 + 迁移顺序；**§0.2 记录 2026-12-27 WP19h 已删除 legacy** |
| [调研-coturn-crossdesk对齐.md](调研-coturn-crossdesk对齐.md) | **STUN/TURN 与 crossdesk 对齐（2026-12-27，WP19b）**：HMAC 凭据/ICE 列表/URL 校验逐项审计；补齐 `ice_servers`/`turn`/`warnings`；`deploy/coturn/compose.coturn.yaml` 三拓扑实测（3478 池 / v7 multiplex 9585+9586 / v7 池 + 本服务凭据；relay 5/5 包 0 丢） |
| [计划-v8-目录分层.md](计划-v8-目录分层.md) | **各端目录分层设计（2026-12-27，WP19d；历史快照，正文里的 `crates` 即现在的 `packages/`）**：24 crate 命名由来 + 平台矩阵（macOS/Linux/Windows=A，Android/Web=B，鸿蒙=C）；单仓库按端分层（`packages/{core,platform,domain,ui,tools,frozen}` + `apps/*`，保留 `sglink-*` 包名 → 0 `use` 改动）；3 批迁移与 D1–D12 决策 |
| [调研-文档精简清单.md](调研-文档精简清单.md) | **文档/图片精简（2026-12-27，WP19c）**：已删 10 个零引用渲染副本（-3.2 MB，-10.2%）；保留清单与理由；4 类待批准项（app 截图去重 3.0 MB、live 零引用历史截图 5.6 MB、upstream 第三方图 10.6 MB、旧端口文档归档）+ 截图缺号与 `--strict` 的技术约束 |
| [计划-v8-验收报告.md](计划-v8-验收报告.md) | **S0–S17 验收报告**：要求→实现→证据逐项对账（核心/服务端/媒体/客户端/部署）；722 tests、三平台 CI 全绿、截图 `docs/design/live/`（2026-12-27 精简后 53 张，缺号已登记）；含未完成/未验证清单与下一步 |
| [计划-v8-安装包.md](计划-v8-安装包.md) | **桌面安装包（2026-12-27，WP18c）**：macOS `.app`/`.dmg`/`.zip`（ad-hoc 签名、`Info.plist`、`Contents/MacOS/logs`）+ Windows NSIS `.exe`（per-user 安装、`%LOCALAPPDATA%\SgLink\logs`）+ `release.yml`；含安装布局/日志位置/卸载/未验证项 |
| [调研-CI门禁现状.md](调研-CI门禁现状.md) | **CI 现状（2026-12-26）**：`workspace-ci.yml` 全 workspace 门禁（fmt/clippy/test/conventions --strict）+ Linux 依赖评估 + 旧 M1/CrossDesk workflow 停用保留 + 未验证项 |
| [调研-跨平台验证.md](调研-跨平台验证.md) | **跨平台验证结论与平台矩阵（2026-12-26，WP7ad）**：macOS/Linux = A（全量测试）；Windows = B（仅交叉 `cargo check`，24 个 crate 中 12 个通过，其余缺 Windows SDK）；Android/Web = B（模拟器/单浏览器）；鸿蒙 = C（仅构建）；含未验证清单与复现命令 |

## ★ 当前权威（远程控制）

| 文档 | 内容 |
|---|---|
| [调研-管理台与Web改版.md](调研-管理台与Web改版.md) | **管理台与 Web 客户端对标 crossdesk（2026-12-28，design-research；只读调研 + 改版设计 v1）**：技术栈 = 纯静态原生 HTML/CSS/JS 无构建（管理台 1 个 JS + 源码 2 CSS（线上仅 1）+ 内联 SVG；Web 端 7,074 行原生 JS + vendored webrtc-adapter 9.0.1；无 React/Vue/图表库/图标字体，管理台 `innerHTML` 0 次，无折线/柱状图仅 CSS meter/比例条）；crossdesk 管理台 7 页（overview/resources/data/risk/announcements/settings/about）逐页清单 + 登录（`ADMIN_USERNAME/PASSWORD`、HttpOnly Cookie 会话、`X-CrossDesk-CSRF`、登录限速）；Web 连接流程（WSS login/join_transmission、浏览器 answerer、host offer、DataChannel、host 侧 TURN）；我方 pages.rs/admin.rs 与 apps/web-v7 现状差距；**7 页 IA + 新增 API/表 + 登录方案 + Web 重排 P0/P1/P2 + 技术选型建议（继续无构建原生 JS）**；截图 91–98；待用户确认 9 项 |
| [调研-P2P直连与端口对照.md](调研-P2P直连与端口对照.md) | **P2P 直连与端口对照（2026-12-28）**：crossdesk = libnice ICE + coturn 3478 TCP/UDP + 50000–60000/UDP + IP 直连 52888；mxpyrd = pion/ice + KCP，STUN 与 listen 同号 UDP（默认 9528/UDP）+ Web 网关 9529 的 `/ws`（浏览器↔网关 WS，无 TURN）；我们 = webrtc-rs ICE + coturn 9585/UDP 控制 + 9586/UDP relay + 9585/TCP mxpyrd；域名分工 / ws-wss 判定 / 实测记录 |
| [调研-Web端L3迁移mxpyrd.md](调研-Web端L3迁移mxpyrd.md) | **Web 端 L3 迁移 mxpyrd（2026-12-28，WP20b）**：CrossDesk Web 客户端（WebRTC + WSS，无 L3 TCP 中继）与 mxpyrd Web 网关（`[web] enable`、`:9529` HTTPS、网关原样转发）调研 → 浏览器只能 WS/WebRTC 承载 → 用 `GET /mxpyrd` WS 载具承载 mxpyrd 原生字节流；帧序（`connect`/`paired`/`relay`/`relay-ack`）、房间键 `sha256("mxpyrd-room-v1\0sglink\0"+token)`、本地 token 回退（410/404/405）、`?l3=mxpyrd|legacy` 开关、旧 `/relay` 何时可删 |
| [调研-真实STUN-TURN-联调.md](调研-真实STUN-TURN-联调.md) | **真实 coturn ↔ webrtc-rs 联调**：L2 STUN / L4 TURN 成功；F1 TURN URL 9585；F2 multiplex-peer 双 relay 冲突 → relay-threads=2 / 单边 TURN；v7.1 修订 |
| [调研-coturn-multiplex-peer-实测.md](调研-coturn-multiplex-peer-实测.md) | **coturn multiplex-peer 同号实测**：补丁（4.19.2）、Linux 容器验证（v4+v6 同 19586/UDP）、turnutils 5/5 中转、部署注意（Linux only） |
| [调研-Android-Rust方案.md](调研-Android-Rust方案.md) | **Android 改为 Rust 开发**：Slint 1.19 + android-activity NativeActivity；candidate 对比、本机工具链、Gradle 打包 APK、模拟器截图；旧 Java shell 已于 WP19h 删除 |
| [调研-Android音频.md](调研-Android音频.md) | **Android 音频可行性**：cpal 0.18.2 有 AAudio 后端（API 26+）；`cargo check -p sglink-audio --target x86_64-linux-android` 通过（NDK r30）；未集成进 APK/权限/线程/真机未验证；下一步复用 cpal AAudio |
| [调研-视频硬编.md](调研-视频硬编.md) | **VideoToolbox 硬编探测**：本机 H.264 HW 编码器可用（`Apple H.264 (HW)`；720p 30/30 帧；pattern 5.6–6.1ms、noise 8.4→ 对比软编 48.8ms）；**`videotoolbox 0.23` crate 需 Swift 5.9（本机 5.7）且 IOSurface→CVPixelBuffer 有缺陷 → 未接入**；维持 OpenH264；`vt_probe` 示例（feature 门控） |
| [调研-nginx-TLS-反代实测.md](调研-nginx-TLS-反代实测.md) | **真实 nginx TLS 终结反代**（Docker nginx:alpine + 自签 CA）：`wss://` 信令 + `wss://` `/relay` L3 中继 + `https://` API；Chrome headless 经 nginx `wss` + `https` 跑通 L3 relay + WebCodecs（15/15）；模板 `deploy/nginx-sglink-tls.conf`、`scripts/interop-nginx-tls/`；截图 70 |
| [调研-Android被控端.md](调研-Android被控端.md) | **Android 被控端可行性（WP10d）**：Rust NativeActivity/JNI 发起 MediaProjection 授权（实测系统授权框）；`android-activity` 0.6 无 `onActivityResult` 回调 → 拿不到令牌，采集未做；HostProbe DEX（apps/android/host）探针、无障碍查询；截图 71–75；下一步补丁 NativeActivity glue |
| [调研-编码性能.md](调研-编码性能.md) | **OpenH264 编码性能**：720p test_pattern 8.8ms（114fps）/ 360p 1.9ms；高熵噪声 48.8ms（20fps）；skip/复杂度/线程/usage 参数穷举（默认 Screen+Medium+1线程）；瓶颈是 xcap 采集（74–101ms）不是编码；硬编选型 videotoolbox 0.23（未接） |
| [调研-采集吞吐.md](调研-采集吞吐.md) | **采集吞吐提升（WP7w）**：XcapFrameSource 后台线程连续抓帧只留最新帧 + HostSession 非阻塞；720p 7→11 fps / 540p 8→13 fps / 360p 9→14 fps；会话每秒可服务音频/输入 6–9 → 374–433 次 |
| [调研-采集性能.md](调研-采集性能.md) | **采集→YUV420 性能优化**：to_yuv420 2560×1440 **12.8ms**（原 debug 786ms）、xcap 抓帧 73.7ms 成瓶颈；1280×720 target 10.3fps；逐字节一致单测 |
| [调研-WebRTC选型与实施.md](调研-WebRTC选型与实施.md) | **WebRTC 选型 spike + S2 实施**：webrtc 0.21.5（已落地 `sglink-rtc`，含 mock TURN/媒体 smoke）vs str0m（已移除）vs datachannel；构建耗时/能力/建议 |
| [计划-v8-实施计划.md](计划-v8-实施计划.md) | **开发计划（实施）+ S0–S9 进展**：WP1–WP10 工作流、每轮 Sprint 的 owner/写入范围/验收/遗留 + 质量门 |
| [技术方案-v4-远程控制.md](技术方案-v4-远程控制.md) | **基于 `desk-gitea-demo` 7 个参考项目重新生成的技术方案**：范围 / 平台角色 / 参考项目盘点 / 技术选型 / 架构 / 流程 / 平台差异 / 安全 / 许可 / 风险 |
| [计划-v4-远程控制.md](计划-v4-远程控制.md) | **历史开发计划**（已被 v8 取代，保留作 M0–M4 里程碑）：现状基线 → M0 地基 → M1 Win 控 Android → M2 桌面被控 + Android 控制端 → M3 屏幕墙 + 我的设备 → M4 全组合 |
| [技术框架选型-v5-全平台与音视频.md](技术框架选型-v5-全平台与音视频.md) | **2026-12-23 新增需求后的全景选型**：服务端（Rust 自托管+管理台）/ Web 客户端 / Win·mac·Linux·Android / 音视频通话与麦克风 / 清晰·流畅·跟手；含 U01–U06 待确认（建议媒体层改 WebRTC） |
| [技术选型确认-v4.md](技术选型确认-v4.md) | **T01–T14 已确认（2026-12-23，全部按建议）**：UI / 采集 / 编码 / 注入 / 传输 / Android / 屏幕墙 / 我的设备 / 安全 / 画质 / 旧壳 / 账号 |
| [调研-传输方案与端口对比.md](调研-传输方案与端口对比.md) | **T05 追加调研**：需要开放的端口（最少 443 + 19090，可选 3480/UDP）；MiniRTC / WebRTC / sglink-p2p 对比 |
| [调研-Android控制端开源项目.md](调研-Android控制端开源项目.md) | **T06 追加调研**：哪些开源项目支持 Android 控制端（CrossDesk / RustDesk / NectarLink / PiuLink / mxpyrd / DD-Remote）与借鉴建议 |
| [design/proto/remote-v4.html](design/proto/remote-v4.html) | **远程页 v4 原型**（HTML，可点击切换 4 个 Tab）：ID 连接 / IP 连接 / 屏幕墙 / 我的设备 |
| 原型截图 | HTML 原型本体见 [design/proto/remote-v4.html](design/proto/remote-v4.html)；**Slint 落地（2026-12-24）**：`46-slint-remote-v4-id.png`；原型截图 42–45 与 Slint 47–49 已于 2026-12-27 精简（零引用历史截图，见 [调研-文档精简清单](调研-文档精简清单.md) §3.1） |

> 2026-12-25：**T01–T14 已确认**；开发已进入 S9（进行中），当前进度/遗留以《计划-v8》与根 README 为准；架构/目录/命名以上方「架构与规范」为准。

## 需求与决策记录（已确认）

| 文档 | 内容 |
|---|---|
| [产品设计-v3.md](产品设计-v3.md) | 2026-12-21 需求重定：26 个决策（D01–D26）+ F01–F05 的确认结果、范围变化、旧路线（含已作废的 D03 虚拟屏） |
| [产品设计-v3-评审页.html](产品设计-v3-评审页.html) | 同一内容的图文评审页（可勾选，已预选最终选择） |

## 当前参考

| 文档 | 内容 |
|---|---|
| [参考项目.md](参考项目.md) | 参考项目清单（参考来源、版本、借鉴点） |
| [参考-DD-Remote-功能分析.md](参考-DD-Remote-功能分析.md) | DD-Remote 架构 / 功能分析 + 门槛复核（虚拟屏需 shell，不参考） |
| [参考-服务端端口与中继设计.md](参考-服务端端口与中继设计.md) | **（旧端口：443 / 19090 / 3480，历史参考）** 端口与中继设计；当前以 v7 为准 |
| [端口映射清单.md](端口映射清单.md) | **（旧端口，历史）** 当前机器端口与对外映射建议；新端口见 v7 |
| [部署-nginx-中继配置.md](部署-nginx-中继配置.md) | **（旧 443/9090/19090 部署，历史）** nginx 配置模板与验证命令；新部署见 v7 + `deploy/coturn/` |
| [自建服务器部署.md](自建服务器部署.md) | **（旧 443/9090/3480 部署，历史）** 信令服务部署 / TLS / 反代 |
| [远程与信令配置.md](远程与信令配置.md) | **（旧 `services/server` 信令，历史；该目录已于 WP19h 删除）** 客户端服务器地址、端口、证书 |
| [开发规范.md](开发规范.md) | 构建 / 测试 / CI / 提交规范（v1.0 通用规则有效；架构/目录以《架构总览与目录规范》为准） |
| [参考-许可审计-desk-gitea-demo.md](参考-许可审计-desk-gitea-demo.md) | `desk-gitea-demo` 许可审计（逐项目许可矩阵 / 义务 / 红线） |
| [参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md](参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md) | 实测问题排查：CrossDesk 内网画面糊（中继/已知 bug/默认码率）、mxpyrd 内网 IP 连不上（防火墙 9527/IP 填错） |
| [调研-CrossDesk-vs-mxpyrd-画质与框架对比.md](调研-CrossDesk-vs-mxpyrd-画质与框架对比.md) | 画质差异原因（默认码率策略）+ 两者技术框架/优缺点对比 + 对 SgLink 的借鉴 |
| [连接与端口方案-v7-四级回落.md](连接与端口方案-v7-四级回落.md) | **最新：四级回落 + 端口定稿（2026-12-24）**：局域网直连 → P2P 直连 → **自研 TCP 中继（9585/TCP）** → TURN 中继（9586/UDP 默认；按需 50000–60000）；Web 端跳过 L3；含状态机与实现要点 |
| [apps/web-v7/README.md](../apps/web-v7/README.md) | **Web 客户端（9589）**：登录/设备列表/WebRTC（flow 协议）、Chrome 测试；截图 `design/live/50–52` |
| [deploy/coturn/README.md](../deploy/coturn/README.md) | coturn v7 配置模板（9585 STUN/TURN 控制 + 9586 multiplex-peer 中继 + `--no-tcp`；IPv4+IPv6 同号补丁） |
| [端口规划-v6-9585-简化方案.md](端口规划-v6-9585-简化方案.md) | **（已被 v7 取代，细节仍有效；归档候选）** 端口定稿（2026-12-24 C 方案）：服务端 **9585 TCP+UDP**（信令/STUN/TURN控制）· **9586/UDP**（TURN 中继，IPv4+IPv6 同号，coturn multiplex-peer 补丁）· **9588 管理台** · **9589 Web 客户端**；客户端 9587 TCP+UDP（局域网直连）。含 §9 multiplex-peer、§10 IPv4/IPv6 同号、§11 补丁实现 |
| [调研-端口对比-三家与SgLink.md](调研-端口对比-三家与SgLink.md) | **端口对比（供你确定）**：CrossDesk / RustDesk / mxpyrd / SgLink 要放开的端口；SgLink 三个套餐 P1 WebRTC（推荐）/ P2 保守 / P3 混合 |
| [调研-三项目技术框架与优先级.md](调研-三项目技术框架与优先级.md) | **CrossDesk / RustDesk / mxpyrd / SgLink 推荐方案 四方技术框架总表** + 「哪个好 / 优先用哪个」+ SgLink 逐项来源与现状差距：优先 RustDesk（Rust 核心+WebRTC+音视频），CrossDesk 做功能/Web，mxpyrd 做画质/QoS/运维 |

## 归档（历史，仅备查）

见 [archive/README.md](archive/README.md)：34 份旧文档（早期技术框架 / 融合架构 / 旧 UI 设计 / 互联 / 旧构建指南 / 旧梳理 …）。

## 目录

| 目录 | 内容 |
|---|---|
| `design/proto/` | **v4 原型**（`remote-v4.html`） |
| `design/mockups/` | v1/v2 UI 设计稿（9 张 SVG + 8 个 HTML 预览，历史）；**PNG 渲染副本已于 2026-12-27 清理**（见 [调研-文档精简清单](调研-文档精简清单.md) §2，可由 SVG 重建） |
| `design/live/` | **运行截图唯一入库归档**，运行截图 61 张（编号 05、12、14–26、28–29、31–33、35–39、41、46、50–52、59–61、64–66、70–79、84–90、91–98；**已登记缺号 33 个**（编号只增不改、缺号不回头补）：06–11、13、27、30、34、40、42–45、47–49、53–58、62–63、67–69、80–83 —— 见下方「截图缺号登记」；01–04 在 `mockups/`；`41` 为 v3 远程页；`46` 为 Slint 远程页（`47–49` 已精简）；`50–52` 为 Web 客户端；`59–60`、`64–66` 为 Android Rust；`61` 为 Web L3（WebSocket + WebCodecs）；`70` 为 nginx TLS 反代、`71–75` 为 Android 被控端探针、`76–79` 为 S14 被控端抓帧、`84–87` 为 Android 被控多帧/MediaCodec 探针、`88–89` 为 Android 编码码流/首帧、`90` 为 UI 设置-网络页；`91–97` 为 crossdesk 管理台 7 页（线上 9090）、`98` 为 crossdesk Web 客户端连接页（线上 8080）；**下一张 99**） |
| `archive/` | 归档文档 |
| `adr/` | 架构决策（0000 模板；0001–0005，含 0004 Android Rust 路线） |
| `protocol/`、`upstream/` | 线协议 + golden 向量 / 上游 README、LICENSE 参考 |
| `images/` | e2e 运行截图（`e2e-host-xvfb.png`；评审页截图已于 2026-12-27 清理，本体见 `产品设计-v3-评审页.html`） |

**截图缺号登记（2026-12-27，WP19c）**：编号只增不改、缺号不回头补。已登记缺号 33 个 —— 06–11、13、27、30、34、40、42–45、47–49、53–58、62–63、67–69、80–83。其中 **40** 是 v3 时代的历史缺号，其余 32 个是 2026-12-27 精简掉的零引用历史截图（见 [调研-文档精简清单](调研-文档精简清单.md) §3.1）。`scripts/check-conventions.sh` §5.7 读下一行的机器可读标记判断缺号是否已登记；**改缺号只改这一行**（不要改脚本）：

<!-- shot-gaps: 06 07 08 09 10 11 13 27 30 34 40 42 43 44 45 47 48 49 53 54 55 56 57 58 62 63 67 68 69 80 81 82 83 -->

## 文档维护规则

1. **连接/端口以《连接与端口方案-v7》为准**；技术方案/计划以 v4 为底、v5 为全景选型；需求变动先改权威文档。
2. 旧文档一旦被取代 → 移入 `docs/archive/` 并在 `archive/README.md` 登记。
3. 不要新增「第 N 版方案」——直接改权威文档（历史交给 git）。
4. 运行截图统一归档 `docs/design/live/`（`NN-描述.png`；**唯一入库归档、编号只增不改，下一张 99**；已登记缺号见上方「截图缺号登记」，删图后必须同步该登记）；原型放 `docs/design/proto/`；设计稿放 `docs/design/mockups/`。app 目录的 `screenshots/` 只保留 app 自有截图；与 `live/` 逐字节重复的副本不入库（`apps/web-v7/screenshots/` 已随 legacy 冻结移除；`apps/android/screenshots/` 的 14 张重复副本已于 2026-12-27 删除，仅存无副本的 `13-host-frame-multiframe.png`）；截图引用一律写 `docs/design/live/` 的真实文件名，别写会在精简后失效的缩写/区间。
5. 架构分层、目录、命名、新代码放置以 [架构总览与目录规范.md](架构总览与目录规范.md) + [ADR-0005](adr/0005-工作区目录与命名规范.md) 为准；提交前跑 `./scripts/check-conventions.sh`（只读；`--strict` 将 WARN 视为失败，清理后接入 CI）。
6. 旧端口/旧服务端文档（`端口映射清单`、`部署-nginx-中继配置`、`自建服务器部署`、`远程与信令配置`、`端口规划-v6`）仅作历史参考，**当前一律以《连接与端口方案 v7》为准**；归档动作见清理清单 P1/P2。
