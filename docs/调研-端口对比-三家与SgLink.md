# 调研 · 端口对比：CrossDesk / RustDesk / mxpyrd / SgLink（供你确定）

> 2026-12-23 · 回答「需要放开的端口也对比下，我来确定」
> 数据来自三家源码/文档：`desk-gitea-demo/{crossdesk,rustdesk,mxpyrd}`；SgLink 现状来自 `端口映射清单.md`（2026-12-11 核对）。
> 配套：[调研-三项目技术框架与优先级.md](调研-三项目技术框架与优先级.md) · [技术框架选型-v5-全平台与音视频.md](技术框架选型-v5-全平台与音视频.md)

---

## 0. 先看结论（三个可选套餐）

| 套餐 | 要放开的端口 | 个数 | 适合 |
|---|---|---|---|
| **P1 WebRTC（推荐）** | **443/TCP**（信令+Web+管理台）+ **3480/UDP**（现有 STUN，兼 TURN 控制）或 3478/UDP+TCP + **50000–60000/UDP**（TURN 中继，可缩） | **3 项**（1 TCP + 1 UDP 控制 + 1 UDP 段） | 要 Web 客户端 + 音视频/麦克风 + 最好穿透（ICE+TURN） |
| **P2 保守（继续 sglink-p2p）** | **443/TCP** + **19090/TCP** + **3480/UDP** | **3 项**（2 TCP + 1 UDP） | 只做四端原生、不要 TURN、端口最少改动 |
| **P3 混合** | P1 + **19090/TCP**（兜底中继） | 4 项 | P1 之外还想留一条「不依赖 TURN」的兜底 |

> 我的建议：**P1**（复用现有 3480/UDP 当 TURN 控制端口，不另开 3478；UDP 中继段可以先缩到 40 个端口）。
> 想先少开 UDP 段试水 → 先 P2 跑通，做 Web/通话时再切 P1。

---

## 1. CrossDesk 要开的端口

### 1.1 服务端（crossdesk-server + coturn）

| 端口 | 协议 | 用途 | 必需 |
|---|---|---|---|
| **9099**（Compose 默认）/ **9090**（原生部署；可反代到 443） | TCP | **WSS 信令** + HTTPS 状态接口 + **管理后台 `/admin`** | ✅ |
| **3478** | TCP + UDP | STUN / TURN | ✅（要 TURN 时） |
| **50000–60000** | UDP | TURN 中继段 | ✅（要 TURN 时） |

### 1.2 客户端（IP 直连 / 被控端）

| 端口 | 协议 | 用途 |
|---|---|---|
| **52888**（默认，可改） | TCP | IP 直连（TLS 协商 + 控制） |
| 系统动态 / 可配置范围（Docker 示例 **47570–47601**） | UDP | IP 直连的媒体（`MINIRTC_DIRECT_UDP_PORT_RANGE`） |

> 出处：`crossdesk-server/README.md`「默认端口 9099 / 3478 TCP·UDP / 50000–60000 UDP」；`docs/USER_GUIDE.md`「IP 直连默认 TCP 52888」「Docker 里 `-p 47570-47601:47570-47601/udp`」。
> 仅用 ID 连接时，客户端不需要对外暴露 52888/47570（那是被控端 IP 直连才用）。

---

## 2. RustDesk 要开的端口

### 2.1 hbbs（ID/信令服务器）

| 端口 | 协议 | 用途 |
|---|---|---|
| **21115** | TCP | NAT 类型测试 |
| **21116** | **TCP + UDP** | ID 注册 / 信令 / 心跳；**UDP 用于打洞** |
| **21118** | TCP | WebSocket（WS，Web 客户端） |
| 21114 | TCP | API（**仅 Pro**） |

### 2.2 hbbr（中继服务器）

| 端口 | 协议 | 用途 |
|---|---|---|
| **21117** | TCP | 中继数据（桌面/移动客户端） |
| **21119** | TCP | WebSocket 中继（WSS，浏览器/受限网络） |

> 出处：`rustdesk-server/docker-compose.yml`（hbbs 21115、21116 tcp+udp、21118；hbbr 21117、21119）；`docs/参考-服务端端口与中继设计.md`。
> 标准自建 **5 个端口**：21115/TCP、21116/TCP+UDP、21118/TCP、21117/TCP、21119/TCP。
> RustDesk 1.5.5 的 **WebRTC 传输**（可选，`enable_webrtc`；自建默认关）用 STUN/TURN：若启用需要 TURN 端口（STUN 可公用；TURN 默认不在 OSS 端口表里）。

---

## 3. mxpyrd 要开的端口

### 3.1 服务端（mxpyrd-server，默认 `role = all`）

| 端口 | 协议 | 用途 |
|---|---|---|
| **9528** | **TCP + UDP** | TCP：ID 注册 / 信令 / 中转；**UDP：同端口的 STUN**（帮 P2P 打洞） |
| **9529** | TCP | **Web 网关**（可选，`[web] enable=true`，HTTPS；开 P2P 时还要允许 UDP 出入） |

> 出处：`mxpyrd_server/README.md`「防火墙放行 TCP 和 UDP 9528」「网页控制：9529」；`mxpyrd-server.conf.example`（`listen = :9528`，`stun =` 留空=同端口）。
> 多中转节点（role=relay）也是 9528。

### 3.2 客户端（局域网 IP 直连）

| 端口 | 协议 | 用途 |
|---|---|---|
| **9527** | TCP | 局域网：控制/键鼠/光标/剪贴板 |
| **9527** | UDP | 局域网：H.264/H.265 画面（RS-FEC；可选，UDP 不通退回 TCP） |

> 局域网直连的 9527 是被控端本地监听，不需要在云服务器/路由器上映射（除非跨网直连）。

---

## 4. 三家端口一览（对照）

| | 端口 | 协议 | 用途 |
|---|---|---|---|
| **CrossDesk** | 9099（或 443/9090） | TCP | WSS 信令 + 状态 + 管理台 |
| | 3478 | TCP+UDP | STUN/TURN |
| | 50000–60000 | UDP | TURN 中继 |
| | 52888 | TCP | IP 直连（被控端，可选） |
| | 47570–47601 或动态 | UDP | IP 直连媒体（被控端，可选） |
| **RustDesk** | 21115 | TCP | hbbs NAT 测试 |
| | 21116 | TCP+UDP | hbbs ID/信令/打洞 |
| | 21117 | TCP | hbbr 中继 |
| | 21118 | TCP | WS（Web） |
| | 21119 | TCP | WSS（Web/中继 WS） |
| | 21114 | TCP | Pro API（可选） |
| **mxpyrd** | 9528 | TCP+UDP | 服务端：ID/信令/中继 + STUN |
| | 9529 | TCP | Web 网关（可选） |
| | 9527 | TCP+UDP | 局域网直连（客户端，非服务器） |

**观察**：
- 只有 **CrossDesk（WebRTC）** 需要 **TURN 中继的 UDP 端口段**（50000–60000，可缩）；RustDesk / mxpyrd 的自研传输用「打洞 + TCP 中继」，**不需要 TURN UDP 段**。
- RustDesk 端口最多（5 个）；mxpyrd 最少（1 个 9528 TCP+UDP，加 Web 网关 9529）；CrossDesk 3 项但含 UDP 段。
- 三家都**不需要**对外暴露 80/8080 之类（除非你自己用 nginx）。

---

## 5. SgLink 现状（2026-12-11 核对）

| 服务 | 端口 | 协议 | 状态 |
|---|---|---|---|
| 信令（nginx → 9090） | **443** | TCP/TLS | ✅ 对外 443 → 内 9090（`sglink-server` 容器） |
| TURN/STUN（宿主机 turnserver） | **3480** | UDP | ✅ 已开（当前只当 STUN 用） |
| TURN 中继段 | 未启用 | UDP | ❌ 未开 |
| SgLink 中继 `sglink_relay` | **19090** | TCP | ✅ 已跑（docker） |
| Web 控制台 | 8080 | HTTP | 内部（不对外） |
| VNC 调试 | 5901 | TCP | ❌ 不对外 |

> 也就是说：**当前已经对外的是 443/TCP + 3480/UDP + 19090/TCP**。

---

## 6. SgLink 推荐端口（按套餐）

### P1 · WebRTC（推荐）

| 端口 | 协议 | 用途 | 现在 |
|---|---|---|---|
| **443** | TCP/TLS | 信令 WS + Web 客户端 `/app` + 管理台 `/admin`（nginx → axum） | ✅ 已有 |
| **3480** | UDP（+TCP 可选） | **STUN + TURN 控制端口**（复用现有 turnserver；不用另开 3478） | ✅ 已有（需开 TURN 功能） |
| **50000–60000**（可缩，如 49160–49200） | UDP | **TURN 中继段**（对称 NAT/严格网络兜底） | ❌ 新增 |
| 19090 | TCP | 可选：sglink-relay 兜底（不用 TURN 时） | ✅ 已有 |
| 3478 | UDP/TCP | 可选：若不想复用 3480，就用 coturn 默认 3478 | — |

- **最小新增 = 只开一段 UDP 中继端口**（443 / 3480 都已有）。
- 严格网络可加 **TURN over TLS 443**（与信令共用 443，用 nginx stream 按 SNI 分流）——可选，后置。
- 客户端侧：WebRTC 用 UDP 临时端口（outbound，不用映射）。

### P2 · 保守（继续 sglink-p2p QUIC + WebCodecs 网关）

| 端口 | 协议 | 用途 |
|---|---|---|
| 443 | TCP/TLS | 信令 + Web 网关（WSS） |
| 19090 | TCP | 中继 |
| 3480 | UDP | STUN |

**不需要 TURN 段**；Web 客户端走 WS+WebCodecs（mxpyrd 式），浏览器支持面窄一些。

### P3 · 混合

P1 + 19090/TCP 兜底（共 4 项）。

---

## 7. 要你确定的事（P 编号）

| 编号 | 选择 | 端口 |
|---|---|---|
| **P1** | WebRTC（推荐） | 443/TCP + 3480 UDP(TURN) + 50000–60000/UDP（可缩） |
| **P2** | 保守（sglink-p2p + WebCodecs 网关） | 443/TCP + 19090/TCP + 3480/UDP |
| **P3** | P1 + 19090 兜底 | P1 + 19090/TCP |

补充可选项：
- **TURN 中继段范围**：默认 50000–60000（一大段）；可缩到例如 **49160–49200**（40 个端口，够小规模用）。
- **TURN 控制端口**：复用现有 **3480/UDP**，还是另开 **3478**（coturn 默认）？
- 是否保留 **19090/TCP** 兜底？
- 是否要 **TURN over TLS 443**（严格网络）？

> 回 `P1/P2/P3` + 上面可选项（如 `P1，TURN 段 49160-49200，复用 3480，保留 19090`）。**先确认，不开发。**
