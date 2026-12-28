# 调研：P2P 直连与端口对照（crossdesk / mxpyrd / 我们）

> 2026-12-28。依据：`desk-gitea-demo` 里三个项目的源码/文档 + 本机实测（见 §5）。
> 相关：[端口映射清单](../deploy/端口映射清单.md) · [调研-coturn-crossdesk对齐](调研-coturn-crossdesk对齐.md) · [调研-Web端L3迁移mxpyrd](调研-Web端L3迁移mxpyrd.md)

## 1. crossdesk：ICE（libnice）+ coturn 的 STUN/TURN

| 项 | 内容 |
|---|---|
| 打洞 | 客户端 **libnice ICE**（源码里 `ice_agent.cpp` / `ice_transport.cpp`，诊断文案 "libnice has no relay upgrade extension"）；信令交换 SDP/candidate |
| 信令 | `crossdesk-server` 用 **websocketpp**（WS/WSS）：`CROSSDESK_SERVER_PORT` 默认 **9099/TCP**（WSS + 管理后台同端口） |
| STUN/TURN | **coturn**：`COTURN_PORT` 默认 **3478/TCP + UDP**（STUN + TURN 控制）；`MIN_PORT`–`MAX_PORT` 默认 **50000–60000/UDP**（TURN 中继媒体端口池） |
| 凭据 | 信令服务用 `COTURN_AUTH_SECRET` 签发 HMAC 临时凭据；`CROSSDESK_ICE_SERVERS` 可覆盖 STUN/TURN 列表（默认按 `COTURN_PUBLIC_HOST`/`EXTERNAL_IP` + `COTURN_PORT` 下发） |
| Web 客户端 | `web_client.js`：`new WebSocket(signalingUrl)` 只拿**信令** + `new RTCPeerConnection(config)` 走 WebRTC（媒体/数据） —— **WS 不承载数据面** |
| 另有 IP 直连 | 不走信令、不打洞：被控端监听 **TCP 和 UDP**，默认端口 **52888**（设置里可改）——局域网/VPN 用 |

即：公网直连 = **STUN(3478/UDP) 拿反射候选 → ICE 打洞**；打不通 → **TURN 控制(3478) 分配 → 媒体口 50000–60000/UDP** 中继。

## 2. mxpyrd：pion/ice + KCP（**没有 TURN**）

| 项 | 内容 |
|---|---|
| 打洞 | `internal/transport/p2p.go`：**pion/ice** Agent（`NetworkTypes: UDP4, UDP6`）做 ICE；连通后在其 `ice.Conn` 上包 packetConn 跑 **kcp-go（KCP，MTU 1200）**。信令帧 `offer` / `answer` / `cand` / `p2p-ok` / `no-p2p` 走已有连接 |
| STUN | **服务器自带的 STUN 就监听在「listen 端口的 UDP」上**：`[server] stun` 默认空 = 与 listen 同号（默认 `listen=:9528` → **9528/UDP**），`off` 关闭；`[server] stun` 也可给额外 STUN 地址 |
| 无 TURN | 打洞失败 → 回退它自己的 **TCP 字节中继**（同 listen 端口，默认 9528/TCP）；连接方式 `auto` / `p2p` / `relay` / `lan`，`p2p_timeout` 默认 12s（自动模式先试 P2P） |
| Web 网关 | `[web] enable=true` → `https://<host>:9529`（自签证书）；`internal/web/web.go`：「static page over HTTPS and **one WebSocket endpoint**」，`mux.Handle("/ws", websocket.Server{...})`（`golang.org/x/net/websocket`）。**浏览器 ↔ 网关走 `wss://<host>:9529/ws`**，网关再经 `[web] p2p`（ICE/KCP）或中转去被控端；密码握手 + AES-256-GCM 在浏览器做端到端。`[web] stun` 是网关**出站**问的公共 STUN（默认 `stun.miwifi.com:3478`、`stun.chat.bilibili.com:3478`），不是它监听的端口 |

端口总结（默认）：**9528/TCP + 9528/UDP**（服务端：TCP 注册/信令/中继，UDP=STUN），**9529/TCP**（Web 网关 HTTPS/WS）。**没有 TURN**。

## 3. 我们（SgLink v8，2026-12-28）

| 端口 | 协议 | 是谁 | 用途 |
|---|---|---|---|
| **9585** | TCP | sglink-server | 信令 `/ws`；**mxpyrd 原生帧**（首字节 `0x00` 分流）；**`/mxpyrd` WS 载具**（浏览器把 mxpyrd 字节流套 WS）；旧 `/relay?token=`（**legacy**，`--legacy-relay off` → 410，待删）；`/api/*`、`/health` |
| **9585** | UDP | coturn | **STUN + TURN 控制**（`--listening-port=9585`，`--no-tcp`） |
| **9586** | UDP | coturn | **TURN 中继（relay）端口**（`--multiplex-peer --multiplex-peer-port=9586`，`--relay-threads=1`）；只在 `Allocate` 响应的 `XOR-RELAYED-ADDRESS` 里出现 |
| 9589 | TCP | sglink-server | Web 页面（可 nginx HTTPS 反代） |
| 9588 | TCP | sglink-server | 管理台（仅 127.0.0.1） |
| 9587 | TCP+UDP | 被控端客户端 | **L1 局域网直连**（`sglink-flow` `lan.rs`，默认 9587） |

- **L2 P2P**：`sglink-rtc`（webrtc-rs）+ `sglink-flow` 的 ICE；**L4 TURN** 同套 ICE 走 coturn；**L3** = 9585/TCP 的 mxpyrd 原生帧（不再依赖旧 `/relay`）。
- **9585/UDP 与 9586/UDP 的区别**：9585/UDP 是**控制口**（STUN Binding 问公网映射 + TURN `Allocate/CreatePermission/ChannelBind/Refresh`，HMAC 鉴权）；9586/UDP 是**数据面 relay 口**（对端/客户端把数据发到这里，coturn 转发）。`SGLINK_TURN_URLS` 里的 `stun:…:9585` / `turn:…:9585?transport=udp` 指 9585；9586 只出现在 Allocate 结果里。**9586/TCP 无服务**。
- **multiplex-peer 限制**（`relay-threads=1`）：每个 relay 线程一个 relay 端口 → 同一实例上两个 relay-only peer 可能 400 `Peer address already used by another multiplex-peer allocation`；未打补丁的双栈会多占 IPv6 的 9587。要标准池就用 `v7` profile（50000–50199/UDP）。
- **域名**（2026-12-28 起）：`api.sglink.jdouzi.net`（9585/TCP；9585+9586/UDP）= 接口；`sglink.jdouzi.net` = Web 页面（HTTPS 反代 9589）。
- **ws / wss**：Rust 端由 endpoint 字符串 scheme 定（`wss://`/`https://` ⇒ TLS，裸 `host:port`/`ws://` ⇒ 明文）；Web 端 `secure` = 页面是否 `https:`（或 `?server=` 的 scheme）。HTTPS 页面不能连明文 `ws://`。
- **WS 种类**：`/ws` = 我们的信令（一直是 WS）；`/mxpyrd` = mxpyrd 的 WS 载具（浏览器用）；`/relay` = 旧 WS 中继（legacy，计划删除；`--legacy-relay off` 可先关）。

## 4. 三家对比

| | crossdesk | mxpyrd | 我们（v8） |
|---|---|---|---|
| P2P | libnice ICE | pion/ice + KCP | webrtc-rs ICE（L2） |
| STUN 端口 | coturn 3478/UDP（+TCP） | **listen 同号 UDP**（默认 9528/UDP） | coturn **9585/UDP** |
| TURN | 3478 控制 + 50000–60000/UDP 媒体池 | **无**（失败走 TCP 中继） | 9585/UDP 控制 + **9586/UDP** relay（multiplex） |
| TCP 中继 | 无（只有 TURN） | 同号 TCP（9528/TCP） | 9585/TCP（mxpyrd 原生帧） |
| 信令 | WSS 9099/TCP | 同号 TCP 帧 | WS `/ws` @9585/TCP |
| Web 端 | WebSocket 信令 + WebRTC | HTTPS :9529 页面 + **WS `/ws` 到网关** | 9589 页面；WS `/mxpyrd`（mxpyrd 字节流）+ `/ws` 信令 |
| LAN 直连 | IP 直连 52888 TCP+UDP | `lan` 模式 | 9587 TCP（+UDP） |

## 5. 本机实测（2026-12-28）

| 检查 | 结果 |
|---|---|
| `api.sglink.jdouzi.net` DNS | CNAME `shiguang512.x3322.net` → **124.126.140.176**（DoH 查得；本机代理给假 IP 198.18.2.199） |
| `api…:9585/TCP` `/health` | ✅ `{"ok":true,"online_devices":0,…}`（经域名与直连 124.126.140.176 都通） |
| `/ws` register（经 api 域名） | ✅ `{"type":"ack","op":"register","connections":1}` |
| `/mxpyrd` WS `status`（经 api 域名） | ✅ `{"t":"status","ver":2,"n":1}` |
| `9586/TCP` | ❌ 无协议服务（直接发 mxpyrd 帧无应答；docker 只发布 9585/TCP 与 9585–9586/UDP） |
| `9585/UDP` STUN（从公网 IP） | ❌ 超时（UDP 未转发）；**局域网 192.168.1.100 可用** |
| LAN TURN Allocate | ✅ `relayed=192.168.1.100:9586 lifetime=600s`（`scripts/check-turn-alloc.py`，exit 0） |
| `/api/turn-credentials` | ✅ 返回 `stun:api.sglink.jdouzi.net:9585`、`turn:api.sglink.jdouzi.net:9585?transport=udp` |
| 镜像/容器 | `dockerpush.jdouzi.net/sglink/server:v0.5.0`（`sha256:58909565…`）；`sglink-server`/`sglink-web`/`sglink-coturn-multiplex` 均 healthy |

## 6. 待办

1. 公网要用 P2P/TURN：路由器转发 **UDP 9585 + 9586** 到 192.168.1.100，并把 `SGLINK_TURN_EXTERNAL_IP` 从 `192.168.1.100` 改成 `124.126.140.176`。
2. 旧 WS `/relay` 删除：先 `--legacy-relay off` 观察旧客户端，确认后删 `relay_ws` / `issue_relay_token` / `RelayHub` / `sglink-link RelayClient` 与 flow/web 的 legacy 回退（详见 `docs/ai/计划-v8-实施计划.md` §42/§43 与 `apps/web-v7/README.md`）。
3. Web 用 https 页面时，api 的 9585 需 TLS 终结（或页面先走 http），否则被浏览器混合内容拦截。
