# SgLink 文档导航

> 2026-12-28 重组：`docs/` 按用途分四类 —— **开发文档（`dev/`）**、**部署文档（`deploy/`）**、
> **使用文档（`usage/`）**、**AI 开发文档（`ai/`）**；`design/`、`images/`、`upstream/` 是资源目录。
> 本文件是唯一索引：`scripts/check-conventions.sh` 会检查四类下的每个 md 都在这里出现。
> 快速上手 → [使用指南](usage/使用指南.md)；改代码 → [开发规范](dev/开发规范.md) / [架构总览与目录规范](dev/架构总览与目录规范.md)；
> 部署 → [部署文档](../deploy/README.md) 与 [连接与端口方案 v7](deploy/连接与端口方案-v7-四级回落.md)；
> 历史计划/调研/参考 → [AI 开发文档](#ai-开发文档ai)。

## 目录总览

| 目录 | 放什么 | 入口 |
|---|---|---|
| [`dev/`](dev/) | 开发规范、架构与目录规范、ADR（`dev/adr/`）、线协议（`dev/protocol/`）、近期变更 | [开发规范](dev/开发规范.md) · [架构总览](dev/架构总览与目录规范.md) |
| [`deploy/`](deploy/) | 服务器部署、nginx/TLS、TURN、端口映射、连接与端口方案 | [部署文档](../deploy/README.md) · [连接与端口方案 v7](deploy/连接与端口方案-v7-四级回落.md) |
| [`usage/`](usage/) | 最终用户使用手册：安装、连接、设置、Web 端、端口、FAQ | [使用指南](usage/使用指南.md) |
| [`ai/`](ai/) | AI 开发文档：计划、调研、参考、技术方案/选型、产品设计、`archive/`（历史归档） | [AI 开发文档](#ai-开发文档ai) |
| [`design/`](design/) | 设计稿（`mockups/`）、原型（`proto/`）、运行截图（`live/`） | [截图与资源](#资源与截图) |
| [`images/`](images/) | 其他插图（e2e 旧图） | [截图与资源](#资源与截图) |
| [`upstream/`](upstream/) | 上游 README/LICENSE 只读参考（不参与链接检查） | — |

**近期更新（2026-12-28）**：服务端镜像 **v0.6.0** 把 coturn 并入 `sglink-server` 单容器；默认服务器改为 **`api.sglink.jdouzi.net:9585`**；
Web 端 L3 增加 `/mxpyrd` WS 载具；flow 修复 `accept_incoming` 并发阻塞与 TURN URL 选择；桌面安装包 **v0.1.2**（macOS x86_64/arm64、Windows）发布；
`client/` 的 ignored 残留已删除；docs 按四类重组。详见 [近期变更](dev/近期变更.md)。

## 使用文档（usage/）

| 文档 | 内容 |
|---|---|
| [使用指南.md](usage/使用指南.md) | **最终用户手册（2026-12-28）**：下载安装（macOS dmg/zip x86_64+arm64、Windows Setup exe/portable）、默认服务器 `api.sglink.jdouzi.net:9585`、ID 连接（9 位设备 ID + 6 位连接码）、IP 直连（9587）、Web 客户端（9589 / https://sglink.jdouzi.net）、设置 → 网络（服务器 / 连接方式 / P2P 超时）、端口要求、常见问题、当前限制 |

## 开发文档（dev/）

| 文档 | 内容 |
|---|---|
| [开发规范.md](dev/开发规范.md) | 构建 / 测试 / CI / 提交规范（通用工程规则；架构与目录以《架构总览与目录规范》为准） |
| [架构总览与目录规范.md](dev/架构总览与目录规范.md) | **分层与依赖方向（L0–L4）、目录规范、命名规范、新代码决策树、盘点与整改优先级** |
| [近期变更.md](dev/近期变更.md) | **2026-12-28 变更速查**：docs 四类重组、服务端 v0.6.0 单容器、api 域名、`/mxpyrd` WS 载具、flow 并发/TURN URL 修复、安装包 v0.1.2、`client/` 残留删除 |
| [adr/0000-template.md](dev/adr/0000-template.md) | ADR 模板（复制为 `NNNN-<主题>.md`，编号递增） |
| [adr/0001-技术栈基线与开源策略.md](dev/adr/0001-技术栈基线与开源策略.md) | ADR-0001：技术栈基线与开源策略 |
| [adr/0002-Android被控首版与误报策略.md](dev/adr/0002-Android被控首版与误报策略.md) | ADR-0002：Android 被控首版与误报策略 |
| [adr/0003-融合架构与按能力复制.md](dev/adr/0003-融合架构与按能力复制.md) | ADR-0003：融合架构与按能力复制 |
| [adr/0004-Android-Rust路线.md](dev/adr/0004-Android-Rust路线.md) | ADR-0004：Android 改 Rust 路线（Slint + android-activity） |
| [adr/0005-工作区目录与命名规范.md](dev/adr/0005-工作区目录与命名规范.md) | ADR-0005：工作区目录与命名规范（已接受） |
| [adr/0006-包与模块结构-高内聚低耦合.md](dev/adr/0006-包与模块结构-高内聚低耦合.md) | **ADR-0006（2026-12-30）**：保留 `packages/`（不建 `libs/`、不改 `crates/`）；包内按能力分子目录 `src/<capability>/mod.rs`（ClipboardX `cbx-host/src/host/` 做法）；依赖规则 / 何时拆 / 迁移步骤 |
| [protocol/v0.md](dev/protocol/v0.md) | SgLink 线协议 v0（帧 / envelope / 媒体包头）；golden 向量 `dev/protocol/golden/v0.json` |

## 部署文档（deploy/）

| 文档 | 内容 |
|---|---|
| [连接与端口方案-v7-四级回落.md](deploy/连接与端口方案-v7-四级回落.md) | **当前端口/连接权威（2026-12-24 定稿，v7.1 修订）**：L1 局域网直连 → L2 P2P → L3 自研 TCP 中继 9585/TCP → L4 TURN 9586/UDP；含状态机与实现要点 |
| [端口映射清单.md](deploy/端口映射清单.md) | 当前机器端口与对外映射建议（含 2026-12-28 增量：9585 同端口 mxpyrd、api 域名、9585/UDP+9586/UDP TURN） |
| [自建服务器部署.md](deploy/自建服务器部署.md) | 信令服务部署 / TLS / 反代（**旧 443/9090/3480 部署，历史参考**；新部署见 [deploy/README.md](../deploy/README.md)） |
| [部署-nginx-中继配置.md](deploy/部署-nginx-中继配置.md) | nginx 配置模板与验证命令（**旧 443/9090/19090 部署，历史参考**） |
| [远程与信令配置.md](deploy/远程与信令配置.md) | 客户端服务器地址、端口、证书（**旧 `services/server` 信令，历史参考**） |
| [端口规划-v6-9585-简化方案.md](deploy/端口规划-v6-9585-简化方案.md) | **已被 v7 取代**（细节仍有效）：9585 TCP+UDP、9586/UDP、9588 管理台、9589 Web、9587 局域网；含 multiplex-peer 与 IPv4/IPv6 同号 |

> 实际部署入口是 [deploy/README.md](../deploy/README.md)（v0.6.0 单容器、compose、nginx/TLS、内置 coturn §1.10、排错）；
> 独立 coturn 模板见 [deploy/coturn/README.md](../deploy/coturn/README.md)（v0.6.0 起已并入，仅参考）。

## AI 开发文档（ai/）

> 存放 AI 协作产生的计划、调研、参考、技术方案/选型、产品设计与历史归档。当前权威以根 [README.md](../README.md)、
> [计划-v8-实施计划](ai/计划-v8-实施计划.md) 与 `dev/` 下的规范为准；历史文档中的路径/端口/结论按当时时间点阅读。

### 计划

| 文档 | 内容 |
|---|---|
| [计划-v9-收口.md](ai/计划-v9-收口.md) | **v0.2.0 收口计划（2026-12-29）**：远程页 v2（复制/刷新/查看/编辑、固定+临时密码、近期连接、仅观看、IP 多网卡/改端口）、局域网 L1 直连、账号登录；目标/验收/分工 |
| [计划-v10-功能对齐.md](ai/计划-v10-功能对齐.md) | **功能对齐总计划（2026-12-30）**：对标 crossdesk / mxpyrd / rustdesk 的完整功能矩阵（连接/画面/输入/安全/平台）+ 阶段 P0–P6 + WP 验收 + 里程碑 |
| [计划-v8-实施计划.md](ai/计划-v8-实施计划.md) | **开发计划（实施）**：WP1–WP10 工作流、S0–S24 进展、每轮 owner/写入范围/验收/遗留 + 质量门（当前最新 §45） |
| [计划-v8-验收报告.md](ai/计划-v8-验收报告.md) | **S0–S17 验收报告**：要求→实现→证据逐项对账；含未完成/未验证清单与下一步 |
| [计划-v8-安装包.md](ai/计划-v8-安装包.md) | **桌面安装包（2026-12-27，WP18c）**：macOS `.app`/`.dmg`/`.zip` + Windows NSIS `.exe`/portable、release workflow、日志/卸载/未验证项 |
| [计划-v8-目录分层.md](ai/计划-v8-目录分层.md) | **各端目录分层设计（2026-12-27，WP19d；历史快照，正文里的 `crates` 即现在的 `packages/`）** |
| [计划-v4-远程控制.md](ai/计划-v4-远程控制.md) | **历史开发计划**（已被 v8 取代）：M0–M4 里程碑 |

### 调研

| 文档 | 内容 |
|---|---|
| [调研-管理台与Web改版.md](ai/调研-管理台与Web改版.md) | **管理台与 Web 客户端对标 crossdesk（2026-12-28）**：技术栈、7 页清单、差距、改版设计 v1（IA / API / 登录 / P0–P2）、截图 91–98 |
| [调研-参考项目架构与我们的结构.md](ai/调研-参考项目架构与我们的结构.md) | **架构调研（2026-12-30）**：rustdesk `libs/` 是做什么的、`rustdesk/src` vs `ClipboardX/crates` 对比、我们为何保留 `packages/` + 包内能力子目录 |
| [调研-TURN-401-Docker端口转发.md](ai/调研-TURN-401-Docker端口转发.md) | **TURN 401 排查（2026-12-30）**：凭据/secret/realm/coturn 参数已排除；容器内认证通过、经 Docker 端口发布 401 → 疑为 UDP userland proxy 源地址/端口问题；未修，列下一步候选 |
| [调研-P2P直连与端口对照.md](ai/调研-P2P直连与端口对照.md) | **P2P 直连与端口对照（2026-12-28）**：crossdesk / mxpyrd / SgLink 的 ICE、STUN/TURN、端口与域名分工 |
| [调研-Web端L3迁移mxpyrd.md](ai/调研-Web端L3迁移mxpyrd.md) | **Web 端 L3 迁到 `/mxpyrd` WS 载具（2026-12-28，WP20b）**：帧序、房间键、回退旧 `/relay`、`?l3proto=` |
| [调研-真实STUN-TURN-联调.md](ai/调研-真实STUN-TURN-联调.md) | **真实 coturn ↔ webrtc-rs 联调**：L2 STUN / L4 TURN；TURN URL 9585；multiplex-peer 冲突与 v7.1 修订 |
| [调研-coturn-crossdesk对齐.md](ai/调研-coturn-crossdesk对齐.md) | **STUN/TURN 与 crossdesk 对齐（2026-12-27，WP19b）**：HMAC 凭据/ICE 列表/URL 校验逐项审计；三拓扑实测 |
| [调研-coturn-multiplex-peer-实测.md](ai/调研-coturn-multiplex-peer-实测.md) | **coturn multiplex-peer 同号实测**：补丁（4.19.2）、Linux 容器验证、turnutils 5/5 中转、部署注意 |
| [调研-nginx-TLS-反代实测.md](ai/调研-nginx-TLS-反代实测.md) | **真实 nginx TLS 终结反代**（Docker nginx:alpine + 自签 CA）：wss 信令 + wss `/relay` L3 + https API；截图 70 |
| [调研-Android-Rust方案.md](ai/调研-Android-Rust方案.md) | **Android 改为 Rust 开发**：Slint + android-activity NativeActivity；工具链、Gradle 打包 APK、模拟器截图 |
| [调研-Android被控端.md](ai/调研-Android被控端.md) | **Android 被控端可行性（WP10d–WP10h）**：MediaProjection 授权框、HostProbe、抓帧、MediaCodec H.264 探针；截图 71–79、84–89 |
| [调研-Android音频.md](ai/调研-Android音频.md) | **Android 音频可行性**：cpal 0.18.2 AAudio 后端（API 26+）；cargo check 通过；未集成进 APK/真机未验证 |
| [调研-Android控制端开源项目.md](ai/调研-Android控制端开源项目.md) | **Android 控制端开源项目**（CrossDesk / RustDesk / NectarLink / PiuLink / mxpyrd / DD-Remote）与借鉴建议 |
| [调研-视频硬编.md](ai/调研-视频硬编.md) | **VideoToolbox 硬编探测**：本机 H.264 HW 可用；crate 需 Swift 5.9 → 未接入，维持 OpenH264 |
| [调研-编码性能.md](ai/调研-编码性能.md) | **OpenH264 编码性能**：720p 低熵 8.8ms；高熵噪声 48.8ms；瓶颈是 xcap 采集 |
| [调研-采集吞吐.md](ai/调研-采集吞吐.md) | **采集吞吐提升（WP7w）**：后台线程连续抓帧只留最新帧；720p 7→11 fps；会话每秒可服务音频/输入 374–433 次 |
| [调研-采集性能.md](ai/调研-采集性能.md) | **采集→YUV420 性能优化**：to_yuv420 2560×1440 12.8ms（原 786ms）；xcap 抓帧成瓶颈 |
| [调研-WebRTC选型与实施.md](ai/调研-WebRTC选型与实施.md) | **WebRTC 选型 spike + S2 实施**：webrtc 0.21.5（`sglink-rtc`）vs str0m vs datachannel |
| [调研-CrossDesk-vs-mxpyrd-画质与框架对比.md](ai/调研-CrossDesk-vs-mxpyrd-画质与框架对比.md) | 画质差异原因 + 两者技术框架/优缺点对比 + 对 SgLink 的借鉴 |
| [调研-传输方案与端口对比.md](ai/调研-传输方案与端口对比.md) | **T05 追加调研**：需要开放的端口（最少 443 + 19090，可选 3480/UDP）；MiniRTC / WebRTC / sglink-p2p 对比 |
| [调研-端口对比-三家与SgLink.md](ai/调研-端口对比-三家与SgLink.md) | **端口对比（供确定）**：CrossDesk / RustDesk / mxpyrd / SgLink；三个套餐 P1/P2/P3 |
| [调研-三项目技术框架与优先级.md](ai/调研-三项目技术框架与优先级.md) | **CrossDesk / RustDesk / mxpyrd / SgLink 四方技术框架总表** + 优先级建议 |
| [调研-跨平台验证.md](ai/调研-跨平台验证.md) | **跨平台验证结论与平台矩阵（2026-12-26，WP7ad）**：A/B/C 口径、未验证清单与复现命令 |
| [调研-CI门禁现状.md](ai/调研-CI门禁现状.md) | **CI 现状（2026-12-26）**：workspace-ci 全量门禁 + Linux 依赖 + 旧 workflow 停用 |
| [调研-文档精简清单.md](ai/调研-文档精简清单.md) | **文档/图片精简（2026-12-27，WP19c）**：删除清单、保留理由、待批准项、截图缺号与 `--strict` 约束 |
| [调研-目录清理清单.md](ai/调研-目录清理清单.md) | **盘点 + 执行记录**：legacy 目录/脚本/文档/截图现状；§0.2 记录 2026-12-27 WP19h 已删除 legacy |

### 参考

| 文档 | 内容 |
|---|---|
| [参考项目.md](ai/参考项目.md) | 参考项目清单（参考来源、版本、借鉴点） |
| [参考-DD-Remote-功能分析.md](ai/参考-DD-Remote-功能分析.md) | DD-Remote 架构 / 功能分析 + 门槛复核 |
| [参考-服务端端口与中继设计.md](ai/参考-服务端端口与中继设计.md) | （旧端口 443 / 19090 / 3480，历史参考）端口与中继设计；当前以 v7 为准 |
| [参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md](ai/参考-实测问题-CrossDesk模糊与mxpyrd内网IP.md) | 实测问题排查：CrossDesk 内网画面糊、mxpyrd 内网 IP 连不上 |
| [参考-许可审计-desk-gitea-demo.md](ai/参考-许可审计-desk-gitea-demo.md) | `desk-gitea-demo` 许可审计（逐项目许可矩阵 / 义务 / 红线） |

### 技术方案与选型

| 文档 | 内容 |
|---|---|
| [技术方案-v4-远程控制.md](ai/技术方案-v4-远程控制.md) | 基于 `desk-gitea-demo` 参考项目重新生成的技术方案：范围 / 角色 / 选型 / 架构 / 流程 / 安全 / 许可 / 风险 |
| [技术框架选型-v5-全平台与音视频.md](ai/技术框架选型-v5-全平台与音视频.md) | 2026-12-23 新增需求后的全景选型：服务端 / Web / 四端 / 音视频 / 画质 |
| [技术选型确认-v4.md](ai/技术选型确认-v4.md) | **T01–T14 已确认（2026-12-23）**：UI / 采集 / 编码 / 注入 / 传输 / Android / 安全 / 账号 |

### 产品设计

| 文档 | 内容 |
|---|---|
| [产品设计-v3.md](ai/产品设计-v3.md) | 2026-12-21 需求重定：26 个决策（D01–D26）+ F01–F05 确认结果、范围变化 |
| [产品设计-v3-评审页.html](ai/产品设计-v3-评审页.html) | 同一内容的图文评审页（可勾选，已预选最终选择） |

### 历史归档

见 [ai/archive/README.md](ai/archive/README.md)：34 份旧文档（早期技术框架 / 融合架构 / 旧 UI 设计 / 互联 / 旧构建指南 / 旧梳理…）。

## 资源与截图

| 目录 | 内容 |
|---|---|
| `design/proto/` | **v4 原型**（[remote-v4.html](design/proto/remote-v4.html)） |
| `design/mockups/` | v1/v2 UI 设计稿（9 张 SVG + 8 个 HTML 预览，历史）；PNG 渲染副本已于 2026-12-27 清理（见 [调研-文档精简清单](ai/调研-文档精简清单.md) §2） |
| `design/live/` | **运行截图唯一入库归档**，运行截图 61 张（编号 05、12、14–26、28–29、31–33、35–39、41、46、50–52、59–61、64–66、70–79、84–90、91–98；**已登记缺号 33 个**（编号只增不改、缺号不回头补）：06–11、13、27、30、34、40、42–45、47–49、53–58、62–63、67–69、80–83 —— 见下方「截图缺号登记」；01–04 在 `mockups/`；`41` 为 v3 远程页；`46` 为 Slint 远程页；`50–52` 为 Web 客户端；`59–60`、`64–66` 为 Android Rust；`61` 为 Web L3；`70` 为 nginx TLS 反代、`71–75` 为 Android 被控端探针、`76–79` 为 S14 被控端抓帧、`84–87` 为 Android 被控多帧/MediaCodec 探针、`88–89` 为 Android 编码码流/首帧、`90` 为 UI 设置-网络页；`91–97` 为 crossdesk 管理台 7 页（线上 9090）、`98` 为 crossdesk Web 客户端连接页（线上 8080）；**下一张 99**） |
| `images/` | e2e 运行截图（`e2e-host-xvfb.png`；评审页截图已于 2026-12-27 清理） |
| `upstream/` | 上游 README / LICENSE 参考（只读） |

**截图缺号登记（2026-12-27，WP19c）**：编号只增不改、缺号不回头补。已登记缺号 33 个 —— 06–11、13、27、30、34、40、42–45、47–49、53–58、62–63、67–69、80–83。其中 **40** 是 v3 时代的历史缺号，其余 32 个是 2026-12-27 精简掉的零引用历史截图（见 [调研-文档精简清单](ai/调研-文档精简清单.md) §3.1）。`scripts/check-conventions.sh` §5.7 读下一行的机器可读标记判断缺号是否已登记；**改缺号只改这一行**（不要改脚本）：

<!-- shot-gaps: 06 07 08 09 10 11 13 27 30 34 40 42 43 44 45 47 48 49 53 54 55 56 57 58 62 63 67 68 69 80 81 82 83 -->

## 文档维护规则

1. **放对目录**：开发规范/架构/ADR/协议 → `dev/`；部署/端口/TLS/TURN → `deploy/`；用户手册 → `usage/`；计划/调研/参考/技术方案/选型/产品设计/历史 → `ai/`（历史文档放 `ai/archive/`）。`docs/` 顶层只留本文件。
2. **索引**：新增 md 必须在 `docs/README.md` 加链接（`ai/archive/` 下的旧文档由 `ai/archive/README.md` 索引）；`scripts/check-conventions.sh` 会检查覆盖。新文档要有日期/状态/关联。
3. **权威唯一**：同一主题只保留一篇当前权威；被取代 → 移入 `docs/ai/archive/` 并在 [ai/archive/README.md](ai/archive/README.md) 登记，不要原地标「旧」却留在当前区。
4. **不要新增「第 N 版方案」**：同一代内直接改权威文档（历史交给 git）；只有范围/代际变化才升 `vN`。
5. **连接/端口以《连接与端口方案-v7》为准**；旧端口/旧服务端文档（`deploy/端口映射清单`、`deploy/部署-nginx-中继配置`、`deploy/自建服务器部署`、`deploy/远程与信令配置`、`deploy/端口规划-v6`）仅作历史参考。
6. **截图**：统一归档 `docs/design/live/`（`NN-描述.png`；**唯一入库归档、编号只增不改，下一张 99**；已登记缺号见上方，删图后必须同步登记）；原型放 `docs/design/proto/`；设计稿放 `docs/design/mockups/`。app 目录的 `screenshots/` 只保留 app 自有截图；截图引用一律写 `docs/design/live/` 的真实文件名。
7. **架构/目录/命名**以 [架构总览与目录规范](dev/架构总览与目录规范.md) + [ADR-0005](dev/adr/0005-工作区目录与命名规范.md) 为准；提交前跑 `./scripts/check-conventions.sh --strict`（只读；WARN 也视为失败）与 `python3 scripts/check-doc-links.py`。
8. **最近变更**：2026-12-28 的重组与功能变化见 [近期变更](dev/近期变更.md)；安装/连接用法见 [使用指南](usage/使用指南.md)。
