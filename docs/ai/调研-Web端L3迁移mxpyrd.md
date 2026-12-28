# 调研：Web 端 L3 迁移到 mxpyrd（`/mxpyrd` WebSocket 载具）

> 2026-12-28 · WP20b（task-76）· 关联：[调研-传输方案与端口对比.md](调研-传输方案与端口对比.md)、[调研-CrossDesk-vs-mxpyrd-画质与框架对比.md](调研-CrossDesk-vs-mxpyrd-画质与框架对比.md)、[`apps/web-v7/README.md`](../../apps/web-v7/README.md) §5.5–§5.6。
>
> **结论先行**：浏览器只能走 WebSocket / WebRTC 承载，不能开裸 TCP。mxpyrd 的官方 Web 网关也是「浏览器 ↔ 网关 WSS，网关再把同一份字节流转给被控端」。所以我们**不新造应用层协议**：把 mxpyrd 的原生帧协议原样放到 `GET /mxpyrd` 这条 WebSocket 载具上（与信令同一个 9585 listener，WP20a 已实现），Web 端 L3 **默认走它**，旧 `ws /relay?token=` 保留为回退。

## 1. 背景

- **旧 L3（WP9c，2026-12-25）**：Web 端 `POST /api/relay-token` → `relay_token` 信令 → `ws(s)://host:9585/relay?token=…`；协议是 sglink 自研的「**一条 WS 消息 = 一帧** `tag || payload`」（`0x01` 文本 / `0x02` 二进制，`Connection::Relay`）。
- **桌面端 L3 已迁 mxpyrd 原生帧**：9585/TCP 同端口复用（首字节 `0x00` 分流），`sglink-flow` 的 `Connection::Mxpyrd`；房间键 = `sha256("mxpyrd-room-v1\0sglink\0" + token)`；token 由 offerer 申请（或本地随机）后经 `relay_token` 信令给 answerer。
- **问题**：浏览器开不了裸 TCP，Web 端还停在旧 `/relay`；服务端 `--legacy-relay off` 时 Web 端 L3 直接不可用。

## 2. 参考项目调研

### 2.1 CrossDesk 的 Web 客户端（`desk-gitea-demo/crossdesk/crossdesk-web-client`）

- 纯静态网页（`web_client.js`、`vendor/adapter-9.0.1.min.js` 等），**远控通道是 WebRTC**（`RTCPeerConnection` + DataChannel / 媒体轨），信令走 **WSS**。
- README：「Web 会话优先直连。需要中继时，仅被控桌面端申请 TURN，浏览器须能通过 UDP 访问中继地址」——中继是 **TURN**，不是自研 TCP 中继。
- **没有 L3 TCP 中继**：既没有「浏览器 ↔ 自研中继服务器 ↔ 被控端」的裸字节通道，也不实现 mxpyrd 帧。
- 启示：浏览器侧能承载的只有 WebRTC 与 WebSocket（含 WSS）。任何原生 TCP 协议要上浏览器，都得换成 WS 载具（或 WebRTC DataChannel）。

### 2.2 mxpyrd 的 Web 网关（`desk-gitea-demo/mxpyrd/mxpyrd_server`，Go）

- 配置 `[web] enable = true`；`[web] listen` 默认 **`:9529`**，HTTPS（`tls_cert` / `tls_key`，缺省自签）；`[web] allow_origins` 控制跨源。
- 网关给浏览器提供页面 + `/ws`（`x/net/websocket`）+ `/config.json` + `/cert.pem`；**浏览器当主控（controller）**，`/ws` 上跑 mxpyrd 帧；网关再经**自有栈（裸 TCP）**把同一份字节流转给被控端 / 中继节点。
- 即：**mxpyrd 自己的栈也不做「浏览器直连裸 TCP」**；浏览器 ↔ 网关是 WS，网关 ↔ 被控端是原生字节流。
- 启示：无需新造应用层协议——把 mxpyrd 的**同一条字节流**换个载具（WS）即可，服务端状态机 / 房间表一行不改（`WsDuplex` 把 WS 消息通道伪装成阻塞 `Read + Write` 喂给 `MxpyrdRelay::handle_stream`）。

## 3. 方案：`GET /mxpyrd` WebSocket 载具

（服务端实现见 `packages/domain/sglink-server/src/mxpyrd_ws.rs`，测试 `tests/mxpyrd_ws.rs`；协议常量见 `packages/core/sglink-relay/src/protocol.rs`。）

- 与信令同一个 **9585 listener** 的 WebSocket 路由 `/mxpyrd`；会话计入 `status.n`（`RelayLoad`），与裸 TCP / 旧 WS 共享房间表。
- **一条 WS 二进制消息 = mxpyrd 字节流的任意一段**（可以是一条完整帧，也可以是半条，甚至可以跨帧）。
- 帧格式与 TCP 完全一致：
  - 握手：`4 字节大端长度 + JSON`（`connect` / `paired` / `relay` / `relay-ack` / `error` / `ping` / `pong` …）。
  - `relay` / `relay-ack` 之后是**裸字节**；sglink 在管道上再包一层 `tag(1) || u32 大端长度 || payload`（`0x01` 文本 / `0x02` 二进制，`Connection::Mxpyrd`），**没有「一条 WS 消息 = 一帧」的边界**，接收端必须按字节流重组。

### 3.1 帧序（Web 端 = 发起方 / viewer）

1. **token**：先 `POST /api/relay-token`（body `{device_id}`，可选）。返回 404/405/410（服务端 `--legacy-relay off` 或旧版本）→ 本地 `crypto.getRandomValues` 生成 32 字节 hex 当 token（**mxpyrd 不校验 token，只把它揉进房间键**）。
2. **房间键**：`crypto.subtle.digest('SHA-256', encode('mxpyrd-room-v1\u0000sglink\u0000' + token))` → 小写 hex（64 字符）。
3. **信令**：`{"type":"signal","to":<peer>,"data":{"type":"relay_token","token":…,"relay_path":…,"expires_in_secs":…,"pair_timeout_secs":…,"device_id":…}}`（与 `sglink-link` 的 `RelayTokenOffer` 字段一致；本地 token 时 `relay_path` 为 `null`）。被控端拿这个 token 以 host 身份注册。
4. **WS**：`ws(s)://host:9585/mxpyrd`
   ```
   → {"t":"connect","key":<房间键>,"mode":"relay","ver":2}
   ← {"t":"paired"}          （host 接单后；host 未注册时先收到 {"t":"error","msg":"offline"}）
   → {"t":"relay"}
   ← {"t":"relay-ack"}
   →/← 裸字节（tag || u32 len || payload）
   ```
   - host 未注册（`error: offline`）时，Web 端在 **5 s** 预算内每 **200 ms** 重试一次 `connect`（每次新开一条 WS，与 Rust `connect_viewer` 一致）。
   - 被控端（host）帧序：`{"t":"register","key":…,"id":…,"ver":2}` → `registered` → 收 `incoming{sid}` → **新开一条 `/mxpyrd`** 发 `{"t":"accept","key":…,"sid":…,"ver":2}` → `paired` → 等 `relay` → 回 `relay-ack`。桌面 Rust `Connection::Mxpyrd` 已实现；Web 端只做 viewer / 发起方。
5. **数据面**：`tag(1) || u32 BE len || payload`。`0x02` → `LinkMessage`（`uleb128 || CBOR`，与 DataChannel 路径相同）；`0x01` → 文本。接收端用重组缓冲：一条 WS 消息可能含多条消息或半条。

### 3.2 Web 端实现（`apps/web-v7/app.js`）

| 项 | 说明 |
|---|---|
| 载具选择 | `?l3=mxpyrd` / `?l3=legacy`（或 `?l3proto=`）可钉住；默认 **auto = mxpyrd 优先**。`?l3=1` 仍表示跳过 L2；`?l3proto=` 可与 `?l3=1` 组合。 |
| 主流程 | `performL3Attempt` → `acquireL3Token` → 发 `relay_token` 信令 → `performMxpyrdHandshake`（`connect`/`paired`/`relay`/`relay-ack`）→ 数据面 |
| 回退 | `/mxpyrd` 连接失败、5 s 内没 `paired`、错误帧/关闭 → 用**同一 token** `performLegacyRelayHandshake`（旧 `/relay?token=`），不重新申请 token、不重发信令 |
| 无 WebCrypto | 非安全上下文（`crypto.subtle` 不可用）→ 自动走旧 `/relay`；`?l3=mxpyrd` 时直接报错 |
| 发送 | `sendTransportBinary` / `sendTransportText`：mxpyrd 加 `u32 BE` 长度（`tag || len || payload`）；旧 `/relay` 仍是 `tag || payload` 一条消息 |
| 解码 | `handleRelayBinary` **不变**：mxpyrd 层把 `tag || len || payload` 还原成 `tag || payload` 再交给它（`0x02` → `handleBinaryFrame`，`0x01` → 文本） |
| 文案 | `L3 中继（mxpyrd/WS）` vs `L3 中继（旧 WS /relay）`；面板 `open · /mxpyrd` / `open · /relay`；`L3 /mxpyrd 已连接` / `L3 /relay 已连接` |

### 3.3 旧 `/relay` 何时可删

同时满足以下条件才可删：

1. **Web 端全部迁完**：`apps/web-v7` 默认载具为 mxpyrd，且至少一个发布周期没有回退记录；`?l3=legacy` 开关与 `l3-relay-cdp.mjs` 的 legacy 段一起移除。
2. **没有旧客户端**：不再有只认 `/relay?token=` 的旧客户端（旧版 Web 页面缓存、旧 Android / 桌面端）；Rust 侧 `RelayProto::Legacy` 仅剩显式开关、且默认 auto 的旧 host 已被新版本取代。确认方式：服务端日志/指标中 `/relay` 会话数持续为 0。
3. **服务端移除项**：`/relay` WS 路由、`/api/relay-token` 端点（或改 410）、`--legacy-relay` 开关、`relay_token_invalid|expired|pair_timeout` 错误码及对应测试；`RelayLoad` 的 legacy 计数。
4. **文档/兼容表**：本文件、`apps/web-v7/README.md`、服务端 README、部署端口表里的 `/relay` 与 `?l3=legacy` 一并删除。

在此之前：`/relay` 保留；若确认没有旧客户端，可提前用 `--legacy-relay off` 关掉（新 Web 端会本地生成 token 走 mxpyrd，见 §4 的 24/24 验证）。

## 4. 验证（2026-12-28，本机）

| 命令 | 结果 |
|---|---|
| `node --check apps/web-v7/app.js` | 通过 |
| `node apps/web-v7/tests/l3-mxpyrd-wire.mjs` | **13/13**：Node TCP host（裸 9585）↔ Node WS viewer（`/mxpyrd`）；房间键、`registered`/`incoming`/`paired`/`relay`/`relay-ack`、`0x02 \|\| u32 len` 双向、`0x01` 文本、`status.n` 计入 |
| `node apps/web-v7/tests/l3-mxpyrd-cdp.mjs` | **28/28**：真实页面（Chrome headless CDP，`?l3=1&l3proto=mxpyrd`）↔ Node TCP host；页面日志/面板、`0x02`/`0x01` 双向、`Input` LinkMessage、**回退场景**（mxpyrd 不可用 → 同一 token 旧 `/relay`）；0 未捕获异常 / 0 `console.error` / 0 `Log.entryAdded` error / 0 失败请求 |
| `LEGACY_RELAY=off SKIP_FALLBACK=1 node apps/web-v7/tests/l3-mxpyrd-cdp.mjs` | **24/24**：`--legacy-relay off`（`POST /api/relay-token` → 410）→ 本地 32 字节 token → mxpyrd 成功（仅 1 条预期的 410 网络日志） |
| `node apps/web-v7/tests/l3-relay-cdp.mjs` | **44/44**（测试已钉 `l3proto=legacy`）：旧 `/relay` 路径 + WebCodecs/输入未回归 |
| `./scripts/check-conventions.sh --strict` | 0 ERROR / 0 WARN |
| `python3 scripts/check-doc-links.py` | 0 断链 |

原始结果：`/tmp/sglink-web-mxpyrd-wire.json`、`/tmp/sglink-web-mxpyrd-result.json`、`/tmp/sglink-web-mxpyrd-local-result.json`、`/tmp/sglink-web-l3-result.json`（不入库）。

## 5. 遗留 / 未验证

- **Rust `web_host_stream` 经 `/mxpyrd` 的端到端未跑**：本轮 Web 端用 Node TCP host（协议等价，含真实 `LinkMessage` Input 帧）验证；`web_host_stream --l3-only` 的 mxpyrd host 由 Rust 侧单测/示例覆盖。需要时把 `l3-relay-cdp.mjs` 的 URL 去掉 `l3proto=legacy` 再跑一遍即可。
- **`wss://`（TLS 反代）下的 `/mxpyrd` 未实测**；跨网络 / 高延迟 / 丢包未测；其它浏览器未验（仅 Chrome 150 headless）。
- **Web 端被控端（host）未实现**：`register`/`incoming`/`accept` 只在文档与桌面 Rust 侧；页面仍只做 viewer / 发起方。
- **回退时间窗**：页面 `MXPYRD_PAIR_WAIT_MS = 5 s` 是常量；Rust `auto` host 的 L3 总预算默认 5 s（其中 mxpyrd 3/5），若对端是**只认旧 `/relay` 的老 host**且其 L3 预算也是 5 s，页面的 5 s mxpyrd 等待可能已超过对方的配对窗口 → 回退失败（对端先超时）。本轮回退测试的 Node host 没有这个超时。后续可把等待窗口与 `pair_timeout_secs` / 对端预算对齐，或对老 host 直接按 token 的 `relay_path` 是否存在来选载具。
- `POST /api/relay-token` 返回的 `pair_timeout_secs` 在 mxpyrd 载具下不参与握手（服务端 mxpyrd 的配对超时是 `config.pair_timeout`，默认 15 s）；仅旧 `/relay` 使用。
