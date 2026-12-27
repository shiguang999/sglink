<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# SgLink Web 客户端（`apps/web-v7/`，9589）

> WP9a：9589 不再是占位页，而是**纯静态、无构建步骤**的 SgLink Web 客户端。
> 页面提供本机设备 ID（WS 注册）、登录/注册、我的设备列表、WebRTC 连接与会话收发；
> 与 `sglink-flow` 使用同一套协议：`rtc_offer` / `rtc_answer` 经 `/ws` 的 `signal.data` 转发、
> 非 trickle SDP、DataChannel 标签 `sglink`。（WP9a 时按 `device_id` 字典序定 offerer；
> **2026-12-25 起改为「点连接 = 发起方 = offerer」**，见 §5.2。）
> 许可：AGPL-3.0-or-later。
>
> **WP9b（2026-12-25）**：新增 **WebCodecs 视频解码**（`LinkMessage::Media` H.264 Annex-B → `VideoDecoder` →
> `<canvas>`）与 **`InputEvent` 回传**（Tap/Swipe/Key/Text）；Chrome ↔ Rust `HostSession`
> （`web_host_stream` 示例）端到端 **30/30** 通过，旧 `web_peer` 文本/二进制互通回归 **20/20** 通过。
> 详见 §6 与 §8.4。
>
> **WP9c（2026-12-25）**：新增 **L3 自研 TCP 中继（WebSocket + WebCodecs）**路径：浏览器
> `POST /api/relay-token` → `/ws` 发 `{"type":"relay_token",...}` → `ws(s)://<host>:9585/relay?token=…`
> 与对端配对 → 每帧 `tag ‖ payload`（`0x02` 二进制 / `0x01` UTF-8 文本），复用同一套
> `LinkMessage`/WebCodecs/canvas/输入/日志。连接顺序 **L2 P2P → L3 WebSocket 中继 → L4 TURN**；
> `?l3=1` 或「强制走 TCP 中继」复选框跳过 L2。Chrome ↔ Rust `web_host_stream --l3-only`
> 的 L3 端到端验证见 §5.5 与 §8.6。

![已连接：Chrome（9589 页面）↔ Rust web_peer 的 L2 P2P DataChannel 文本/二进制往返](../../docs/design/live/51-web-v7-interop-connected.png)

![WebCodecs 解码：Chrome 页面显示 Rust HostSession 的 H.264 测试图案（320×240，已解码 30 帧 · 14.0 fps · avc1.640c14）](../../docs/design/live/52-web-v7-video-host-stream.png)

## 1. 文件

| 文件 | 说明 |
|---|---|
| [`index.html`](index.html) | 单页结构：侧栏 + 4 张卡片（01 本机身份 / 02 账号与设备 / 03 连接目标 / 04 会话）；无内联脚本/样式 |
| [`styles.css`](styles.css) | 全部样式（SgLink v4 的浅色卡片 + 深海军蓝侧栏 + 蓝色强调）；由服务端以 `/app.css`（别名 `/styles.css`）提供 |
| [`app.js`](app.js) | 全部逻辑（原生 JS，无依赖、无打包）：WS 信令、WebRTC、DataChannel、**L3 `/relay` WebSocket 传输**、账号/设备 API、DOM 渲染 |
| [`favicon.svg`](favicon.svg) | 小图标（蓝色 `sg`） |
| 截图归档 | **统一在 [`docs/design/live/`](../../docs/design/live/)（现存 `50–52`、`61`）**；`apps/web-v7/screenshots/` 仅为 CDP 测试脚本的临时输出，**不入库**（见 `.gitignore`）。说明：`50-…-account-devices`（登录+设备列表）、`51-…-interop-connected`（WP9a 与 Rust `web_peer` 互通）、`52-…-video-host-stream`（WebCodecs 解码）、`61-…-l3-relay`（L3 `/relay` 解码）。**2026-12-27 精简**：原 `53/54`（WebCodecs 输入/整页）与 `62/63`（L3 输入/整页）已按 [调研-文档精简清单](../../docs/调研-文档精简清单.md) §3.1 删除（零引用历史截图）；截图引用请写真实文件名 |
| [`tests/video-input-cdp.mjs`](tests/video-input-cdp.mjs) | WP9b 端到端脚本（Node 24 + 原生 CDP/WebSocket，无第三方依赖）：起 headless Chrome + `web_host_stream`，验证 canvas 像素、Tap/Swipe/Key/Text、`INPUT`/`SUMMARY` 与截图 |
| [`tests/l3-relay-cdp.mjs`](tests/l3-relay-cdp.mjs) | WP9c 端到端脚本：必要时自起 `sglink-server`，headless Chrome 打开 `/app?server=…&l3=1`（跳过 L2）+ `web_host_stream --l3-only`；断言 `level=TcpRelay`、WebCodecs 画面、`0x02` 前缀输入到达、`SUMMARY` 与截图 |
| [`../../packages/domain/sglink-server/src/pages.rs`](../../packages/domain/sglink-server/src/pages.rs) | 9589 静态托管：`include_str!` 内嵌上述文件（**运行时不需要 `apps/web-v7/` 存在**） |
| [`../../packages/core/sglink-flow/examples/web_peer.rs`](../../packages/core/sglink-flow/examples/web_peer.rs) | 可选示例：Rust `FlowClient` 对端（仅 L2），用于与浏览器做 DataChannel 文本/二进制往返（WP9a） |
| [`../../packages/core/sglink-flow/examples/web_host_stream.rs`](../../packages/core/sglink-flow/examples/web_host_stream.rs) | WP9b/WP9c 示例：Rust `HostSession`（`TestPatternSource` + OpenH264 `StreamSender` + `MockInjector`）被动接入浏览器 L2 `rtc_offer` 或（`--l3`/`--l3-only`）L3 `relay_token`，发 H.264 帧、收 `InputEvent`，打印 `SUMMARY` / `INPUT <json>` |

页面不加载任何外部资源（无 CDN / 字体 / 图片 / 外链 JS）；CSP 只允许同源脚本、样式与图片，
`connect-src` 允许 `http/https/ws/wss`（因为默认要连同 host 的 9585 端口，也允许 `?server=` 覆盖）。

## 2. 快速开始

```bash
# 仓库根目录
export PATH="$HOME/.cargo/bin:$PATH"
cargo run -p sglink-server -- \
  --role all \
  --bind-signal 127.0.0.1:19585 \
  --bind-admin  127.0.0.1:19588 \
  --bind-web    127.0.0.1:19589 \
  --db :memory:
```

打开 **<http://127.0.0.1:19589/app>**：

- 默认按「同 host、9585 端口」推导 9585 API/WS，所以用默认端口（9585/9589）时直接打开 `/app` 即可；
- 用了自定义端口时加查询参数，例如：
  **<http://127.0.0.1:19589/app?server=127.0.0.1:19585>**。

页面加载后会自动生成（或复用 localStorage 里的）9 位大写字母/数字设备 ID，并自动
`register` 到信令 WebSocket；**无需登录**即可填对方设备 ID 连接。登录仅用于「我的设备」列表。

> 也可只起 `--role web` 看页面（API/信令在 9585 未启动时，身份区会提示信令未连接、可点击
> 「应用并上线」重试）。

### 2.1 与 Rust `sglink-flow` 的本地互通（可选）

本地演示没有 9585/UDP 的 STUN 与 9586/UDP 的 coturn，因此示例用 host 候选（`--rtc lan`；
浏览器一侧虽然配置了 `stun:<host>:9585`，但收集超时 3 秒后会带已有 host 候选继续）。

```bash
# 1) 打开页面并确认「已上线」（页面先注册，Rust 端 lookup 才能查到它）
# 2) 启动 Rust 对端（仅 L2；L3/L4 被示例禁用）
cargo run -p sglink-flow --example web_peer -- \
  --server 127.0.0.1:19585 \
  --device-id RUSTWEB01 \
  --peer-id <页面上的设备 ID> \
  --rtc lan
# 3) 在页面「连接目标」填 RUSTWEB01 并点「连接」
```

`web_peer` 只尝试 L2：连上后先发一条文本 `hello from rust web_peer` 与 6 字节二进制
`00 01 02 03 fe ff`，随后把收到的文本回显为 `echo: <text>`、二进制原样回显；`--help` 有全部选项
（`--delay-ms` 可让示例注册后等 N 毫秒再连接；`--duration-secs` 控制保持时长）。
**角色**：页面点「连接」永远是发起方 → offerer（不再看 ID 字典序）。旧 `web_peer` 仍用
`connect_peer`（按 `device_id` 字典序选举）：若页面 ID 小于 `web_peer` 的 ID（如 `CUSTOM9AA` < `RUSTWEB01`），
页面发 offer、`web_peer` 应答，直接可用；若页面 ID 更大（如 `ZZTEST001` > `RUSTWEB02`），请让 `web_peer`
先启动并发 offer（页面闲置时会暂存，随后点「连接」以 answerer 应答），或把页面 ID 改成更小值。

### 2.2 与 Rust `web_host_stream` 的视频 + 输入端到端（WP9b，可选）

```bash
# 1) 起 server（同 §2；本机 19585/19589）
# 2) 构建并启动 HostSession 示例（打印 REGISTERED / READY 后被动等待浏览器 offer）
cargo build -p sglink-flow --example web_host_stream
./target/debug/examples/web_host_stream --server 127.0.0.1:19585 --device-id RUSTHOST1 --rtc lan
# 3) 页面：对方填 RUSTHOST1 →「连接」（点连接即发起方 → offerer，本机 ID 任意）。
#    画面出现在会话区，点击/拖动/按键/文本输入会发回 InputEvent。
# 4) 或一条命令跑完整 CDP 验证（自己起 headless Chrome + example；需 server 已起）：
node apps/web-v7/tests/video-input-cdp.mjs
# 5) L3（WebSocket /relay）强制路径端到端（脚本自起 server；host 用 --l3-only）：
node apps/web-v7/tests/l3-relay-cdp.mjs
```

`web_host_stream` 默认 320×240@15fps、30 帧（约 2 秒）、帧源耗尽后再等 5 秒（`--input-grace-ms`）
收迟到输入；`--help` 有全部选项（`--fps/--frames/--width/--height/--profile/--input-grace-ms/--linger-ms`）。
**页面点「连接」即作为 offerer 发 `rtc_offer`**（L2/L4 同一套 offer/answer），与 `web_host_stream`
的 `accept_incoming`（被控端强制 answerer，等入站 offer）配对，**不再依赖 `device_id` 字典序**
（本机 ID 任意，测试仍用 `CTRLWEB01` / `RUSTHOST1`）。示例只在 `MockInjector` 记录/打印映射后的
`DesktopInput`，不注入真实桌面；`INPUT` 行在 `run()` 返回（帧源耗尽 + `input_grace`）后统一打印。

**L3 参数（WP9c）**：`web_host_stream` 默认仍只接 L2（与旧脚本/文档一致）；`--l3` 额外接受
浏览器的 L3 `relay_token`（用于 L2 失败后的自动回落演示），`--l3-only` 只接受 L3（配合页面
`?l3=1` / 勾选「强制走 TCP 中继」）。`--l3-only` 时 `ACCEPTED` 行会打印
`level=TcpRelay transport=TCP 中继`。页面端 `?l3=1` 与复选框联动（勾选状态会同步到
`state.forceRelay`，也可运行中勾选后点击「连接」）。

## 3. 页面功能

| 区块 | 行为 |
|---|---|
| **01 本机身份** | 自动生成 9 位大写字母/数字（`A-Z` 去掉 `I/O`、`2-9`，32 字符表，无偏 `& 31`），存 localStorage（仅设备 ID，不存 token）；自动 `register`；可改自定义 ID（区分大小写，trim 后 1–128 字节、无空白/控制字符）→「应用并上线」；「换一个 ID」自动生成并注册。同一 `device_id` 的多个 WS 连接会同时收到信令（服务端 fan-out）。 |
| **02 账号与设备** | 登录（`POST /api/auth/login`，字段 `email_or_username` + `password`）或注册（`POST /api/auth/register`，`email` + `username` + `password`）；成功后 Bearer token 只放 JS 内存，刷新即丢；`GET /api/devices` 展示我的设备（ID / 名称 / 平台 / 版本 / 在线徽标 / 最近活跃）；「登记本机为我的设备」`POST /api/devices`（`device_id` 为当前本机 ID，`name`=SgLink Web 客户端，`platform`=web，`app_version`=web-v7）；点设备行的「连接」即填目标并发起连接；「刷新设备」重新拉列表；「退出登录」`POST /api/auth/logout` 并清本地登录态。401 会清登录态并提示重新登录。 |
| **03 连接目标** | 填对方设备 ID（或从设备列表点连接）；**点「连接」= 本机发起 = offerer**（L2/L4 同一套 `rtc_offer`/`rtc_answer`，不再按 `device_id` 字典序）；若闲置时收到过该 peer 的 `rtc_offer`（已暂存 60 秒），点连接会改为 answerer 应答。角色提示随状态显示。`lookup` 预检（对方离线立即提示）；「断开」在连接中/已连接时可用。**「强制走 TCP 中继」复选框**（与 URL `?l3=1` 联动）：跳过 L2，直接走 L3 `WebSocket /relay`。状态栏显示连接/失败原因、角色、层级（L2 P2P / **L3 TCP 中继（WebSocket）** / L4 TURN）、ICE 状态（L3 显示「—（WebSocket，无需 ICE）」）、传输通道（`open · /relay` 或 DataChannel 状态）。 |
| **04 会话** | **远程画面**：`<canvas id="remote-video">`（WebCodecs 解码 `LinkMessage::Media`；等待时显示占位「等待远端画面…」，收到首帧显示；`#video-stats` 显示已解码帧数 / fps / 宽高 / codec；不可用时降级为帧信息）。**传输抽象**：DataChannel（L2/L4，无前缀）或 L3 `/relay` WebSocket（发送前加 `0x02`/`0x01` 前缀、收到后剥离）；WebCodecs、canvas、输入、日志全部共用。**远程输入**：画布点击=Tap、拖动=Swipe、聚焦后特殊键=Key/可打印字符=Text；「发送 InputEvent::Text」输入框；均显示为「发出 · 输入」日志。**日志面板**：系统事件（加载/注册/连接/断开/忽略的信令等）、发出/收到的文本、发出/收到的二进制（十六进制预览，最多前 64 字节并注明总长）、错误。原文本消息输入框 Enter 发送、Shift+Enter 换行（IME composing 时不误发）；「发送二进制示例」发 `00..07` 8 字节；「清空记录」清空日志。消息与日志一律 `textContent` 渲染，不拼 HTML。 |

连接失败/超时都会给出原因并可再次点「连接」重试（不做自动重连）；信令断开时若正在协商会
中止本次尝试并提示；**已建立的 DataChannel / L3 `/relay` 都不依赖信令 WS**，信令断开不影响会话。

## 4. 端点推导 / `?server=` 覆盖

```js
// 默认
apiBase = `${https?'https':'http'}://${location.hostname}:9585`
wsUrl   = `${https?'wss':'ws'}://${location.hostname}:9585/ws`
stunUrl = `stun:${location.hostname}:9585`
// 覆盖（`server` 可带或不带协议；支持 host:port、http(s)://host:port）
/app?server=127.0.0.1:19585
/app?server=https://signaling.example.com:9585
```

- 页面走 `https:` 时默认升级为 `https://…:9585` 与 `wss://…:9585/ws`（生产需 nginx 在 9585 终止 TLS，
  见 [`packages/domain/sglink-server/README.md`](../../packages/domain/sglink-server/README.md) §11.1）。
- STUN 固定 `stun:<api host>:9585`（v7 端口方案）；`?server=` 只改 API/信令 host:port，STUN 端口仍是 9585。
- 9585 的 `/api/*` 已加 CORS（`Access-Control-Allow-Origin: *`、`OPTIONS` 预检、允许
  `Authorization, Content-Type`），所以 9589→9585 可跨源 fetch；`/ws` 的 WebSocket 不受 CORS 限制。
  详见 server README §10.6 / §10.7。

## 5. 信令、WebRTC 与 L3 中继协议（对齐 `sglink-flow`）

### 5.1 `/ws` JSON 文本帧（以 `packages/domain/sglink-server/src/signal.rs` 为准）

| 方向 | 帧 |
|---|---|
| 页面 → 服务端 | `{"type":"register","device_id":"<own>"}` |
| 服务端 → 页面 | `{"type":"ack","op":"register","device_id":"<own>","connections":1}` |
| 页面 → 服务端 | `{"type":"lookup","device_id":"<peer>"}` |
| 服务端 → 页面 | `{"type":"lookup_result","device_id":"<peer>","online":true,"connections":1}`；离线为 `{"type":"error","code":"device_not_found",...}` |
| 页面 → 服务端 | `{"type":"signal","to":"<peer>","data":{...}}` |
| 服务端 → 发送方 | `{"type":"ack","op":"signal","to":"<peer>","delivered":1}`（对方离线为 `error` `device_offline`） |
| 服务端 → 接收方 | `{"type":"signal","from":"<sender>","to":"<own>","data":{...}}`（`data` 原样转发） |
| 服务端 → 页面 | `{"type":"error","code":"...","message":"...","op":"..."}` |

页面按「客户端帧 → 服务端单条回复」的**严格 FIFO** 匹配 `ack` / `lookup_result` / `error`；
异步到达的 `signal` 不占用回复槽。请求超时 8 秒；超时后迟到的回复按 FIFO 丢弃，不会错配给下一条请求。

### 5.2 `signal.data` 的 RTC 载荷（与 flow README §4 一致）

| 阶段 | `signal.data` |
|---|---|
| L2 offer | `{"type":"rtc_offer","sdp":"<完整 SDP>"}` |
| L2 answer | `{"type":"rtc_answer","sdp":"<完整 SDP>"}` |
| L4 offer | `{"type":"rtc_offer","sdp":"<完整 SDP>","level":"turn"}` |
| L4 answer | `{"type":"rtc_answer","sdp":"<完整 SDP>","level":"turn"}` |

- **角色（2026-12-25 起）**：**点「连接」的发起方永远是 offerer**（L2/L4 同一套 `rtc_offer`/`rtc_answer`，
  **与 `device_id` 字典序无关**）——这样与 `sglink-ui` 被控端（`accept_incoming`，强制 answerer）以及
  `web_host_stream` 示例配对。offerer：`createDataChannel("sglink")` → `createOffer` → `setLocalDescription` →
  等 `iceGatheringState === "complete"`（最多 3 秒；未完成则用已收集候选的 `localDescription.sdp` 继续）→
  发 `rtc_offer` → 等并 `setRemoteDescription(answer)`。**answerer 分支保留**，只用于「闲置时暂存了对方
  的 `rtc_offer`，随后点连接」的情况（对方才是发起方）：等 `rtc_offer` → `setRemoteDescription(offer)` →
  `createAnswer` → `setLocalDescription` → 收集 → 发 `rtc_answer`。
- **非 trickle**：`pc.onicecandidate` 不逐条发送；候选随完整 SDP 交换。
- **DataChannel**：标签必须是 `sglink`；offerer `createDataChannel('sglink', {ordered:true})`；
  answerer 在 `ondatachannel` 里只接受 `label === 'sglink'` 的通道；`binaryType = 'arraybuffer'`；
  文本 `dc.send(string)`，二进制 `dc.send(ArrayBuffer)`；收到 `ArrayBuffer` 显示十六进制。
- **只接受目标 peer 的当前层级信令**：`from` 必须等于当前 `activeAttempt.peerId`，`to` 必须等于本机 ID，
  `level` 必须匹配当前尝试（L2：无 `level`；L4：`level === 'turn'`）；其它 `from` 的信令只记日志、
  不进入当前会话（测试覆盖）。
- **超时**（页面内常量，可改 `app.js` 顶部）：lookup 预检即时失败；等待对端 SDP 15 秒；收集 ICE 最多 3 秒；
  等 DataChannel 打开 15 秒；信令 WS 请求 8 秒；TURN 凭据请求 8 秒。
- **离线/超时**：`lookup` 返回 `device_not_found` 时提示「对方设备 X 不在线」；超时/ICE 失败会显示原因，
  情况允许时进入 L4；全部失败显示合并原因并恢复按钮。

### 5.3 闲置时暂存 offer（不自动接通）

若当前**没有连接尝试**，页面收到任意 `from` 的 `rtc_offer`（L2 或 L4）会暂存 60 秒（最多 8 条），
并提示「收到来自 X 的 rtc_offer（已暂存 60 秒）；把 X 填入对方设备 ID 并点击『连接』即以 answerer 应答」。
用户点「连接 X」时：

- **有该 X 的新鲜暂存 offer**（`pendingOffers.get(X)` 未过期）：把它当 X 发来的 offer，**本机作为 answerer**
  直接应答（L4 的 `level:"turn"` offer 也暂存，等 L2 失败后再用）；日志与角色提示会写明；
- **没有暂存 offer / 已过期**：本机作为发起方 → **offerer**，发自己的 `rtc_offer`（不再比较 `ownId` 与 X 的
  字典序，也不再丢弃「对方 ID 较大」的暂存 offer）。

**不会自动建立连接**；连接期间来自非目标 peer 的信令一律忽略。这个行为让「对方先发 offer、
本机后点连接」也能接上（回归 B 轮即走此路径：`web_peer` 先发 offer、Chrome 暂存后点连接 → answerer）。

### 5.4 连接顺序与 L4 TURN 兜底（计划内；成功路径未用真实 coturn 验证）

页面点「连接」后：`ensureSignaling` → `lookup` 预检（离线立即提示）→ **L2 P2P** →
**L3 WebSocket 中继（§5.5）** → **L4 TURN**。`?l3=1` / 勾选「强制走 TCP 中继」跳过 L2
（`state.forceRelay`），L3 失败后仍会尝试 L4。

1. L2 `RTCPeerConnection({iceServers:[{urls:["stun:<host>:9585"]}]})`，不带 TURN（§5.2）；
2. L2 失败（等待 SDP 超时 / ICE 失败 / DataChannel 未打开）→ 先尝试 L3（§5.5）；
3. L3 失败（HTTP/relay token 错误 / 服务端 error 帧 / 配对超时 / WS 关闭）→
   `POST /api/turn-credentials`（公开接口，body `{"device_id":"<own>"}`，无 Authorization）；
4. 200 → 用 `username`/`password` 与 `urls`（服务端默认 `turn:9586?transport=udp` 不带 host，页面补成
   `turn:<api host>:9586?transport=udp`）建新 `RTCPeerConnection`，
   `iceTransportPolicy: 'relay'`，同一套 SDP 交换但 `rtc_offer`/`rtc_answer` 带 `"level":"turn"`；
5. 503 `turn_disabled`（未配置 `SGLINK_TURN_SECRET`）或 `rate_limited` → 与前置失败原因合并到最终错误文案
   （如 `L2 P2P 未连通（…）；L3 TCP 中继（WebSocket）未连通（…）；L4 TURN 不可用（…）`）。

网页没有 L1（9587 LanDirect）；L1 在网页里就是同一次 ICE 的 host 候选。**真实 STUN 9585/UDP 与
coturn 9586/UDP 的成功路径未在本轮验证**（见 §8.5）。

### 5.5 L3：WebSocket `/relay` + 帧前缀（WP9c，2026-12-25）

触发：L2 失败后自动尝试；或 `?l3=1` / 勾选「强制走 TCP 中继」跳过 L2（`state.forceRelay`，
URL 与复选框联动）。**浏览器在 L3 里总是 offerer（发放 token 的一方），没有 SDP
offer/answer**；对端 `accept_incoming`（例如 `web_host_stream --l3` / `--l3-only`）收到
`relay_token` 后直接 `connect_with_token(token)` 加入同一个 `/relay`。

1. `POST http(s)://<api host>:9585/api/relay-token`，body `{"device_id":"<own>"}`，无 Authorization。
   响应 `{"ok":true,"token":"<32 hex>","relay_path":"/relay?token=<token>","expires_in_secs":30,"pair_timeout_secs":15,"device_id":"<own>"}`
   （token 一次性、默认 30 s 有效；首个客户端 claim 后等待第二个客户端最多 15 s）。
2. 经 `/ws` 的 `{"type":"signal","to":"<peer>","data":{...}}` 发送 `RelayTokenOffer`，与
   `packages/core/sglink-link/src/signal.rs` 的 `RelayTokenOffer` 字段完全一致：
   `{"type":"relay_token","token":"…","relay_path":"/relay?token=…","expires_in_secs":30,"pair_timeout_secs":15,"device_id":"<own>"}`
   （`type` 字段名就是 `type`；Rust 内部字段名 `kind` 由 `#[serde(rename = "type")]` 映射）。
3. `new WebSocket("ws(s)://<api host>:9585" + relay_path)`：https 页面推导 `wss`，`?server=` 覆盖也
   走同一 host:port；`binaryType = 'arraybuffer'`。token 取本地 POST 响应的 `token`（不依赖对端回声）。
4. 帧格式（与 `Connection::Relay` 一致，`0x01` = 文本 / `0x02` = 二进制）：
   - **收 `ArrayBuffer`**：首字节 `0x02` → 去掉后交给现有 `parseLinkMessageFrame`（`Media` →
     WebCodecs；`Input` 等照旧）；首字节 `0x01` → 去掉按 UTF-8 文本记「收到」；其它首字节/空帧 →
     容错按未加前缀的裸帧直接解析（`handleRelayBinary` → `handleBinaryFrame`）。
   - **收 WS 文本帧**：普通文本记「收到」；服务端错误 JSON
     `{"type":"error","code":"relay_token_invalid|relay_token_expired|relay_pair_timeout",…}` 在
     `Close` 前以文本帧到达 → 记 `L3 /relay 服务端错误：…` 并让本次尝试失败。
   - **发**：`encodeLinkFrame(...)` 结果前置 `0x02` 再 `ws.send`（Input / 二进制示例）；
     文本消息 → `0x01 ‖ UTF-8` 作为一个 binary WS 帧发送（与 Rust `send_text` 对 `/relay` 的
     发送方式一致；`HostSession` 仍不接受纯文本，见 §7）。DataChannel 路径不加前缀。
   - 发送统一走 `sendTransportBinary` / `sendTransportText`，接收统一走 `handleRelayBinary`
     （WS）或 `handleIncomingData`（DC）→ `handleBinaryFrame`；WebCodecs/canvas/输入/日志完全复用。
5. 连接判定与错误：
   - `/relay` WS `open` 只说明升级完成（首个客户端还在等对端配对）；`performRelayAttempt` 继续等
     「首个对端帧/文本」作为已配对证据（若 `pair_timeout_secs + 2 s` 内无帧则记提示并继续等待）。
     期间 `conn-panel[data-state]` 保持 connecting；`web_host_stream` 在 `HostSession` 启动后立即
     发帧，所以实际毫秒级进入 connected。
   - token 无效/过期/配对超时：服务端发 error 文本帧后 `Close` → 等待被拒绝 → `connectPeer` 记
     `L3 TCP 中继（WebSocket）失败：…` 后继续 L4 TURN（若 TURN 未配置则合并报错）；强制 L3 时
     同样会在 L3 失败后尝试 L4。
   - 已连接后对端关闭 → `endSession(ctx, 'L3 /relay 连接已关闭…')` → `closePeer` 关闭 relay socket、
     `resetVideo()`（canvas 清空并回到占位）；`connNote` 显示原因；可重新点「连接」。
   - 取消/断开/新连接：`abortAttempt` 拒绝 `opened`/`paired` 的 race；`closePeer` 清理 socket 与
     grace timer。信令 WS 断开只中止协商阶段（同现有行为），**已连接的 `/relay` 不依赖信令 WS**。
   - 日志不打印明文 token（URL 的 `token=` 打码）。
6. 代码落点（`app.js`）：`performRelayAttempt`（申请 token → 发 signal → 开 WS → 等配对）、
   `attachRelaySocket`（open/message/close/error、服务端 error JSON、grace timer）、
   `fetchRelayToken`、`sendTransportBinary` / `sendTransportText`、`handleRelayBinary`、
   `transportReady`；`renderConn` / `updateComposer` / `sendInputEvent` / `sendText` /
   `sendBinarySample` 按 `ctx.transport`（`'dc' | 'relay'`）分流；`levelLabel('relay')` =
   `L3 TCP 中继（WebSocket）`。
7. 与 Rust 侧对齐：`packages/domain/sglink-server/src/signal.rs`（`issue_relay_token` / `relay_ws` /
   `relay_session`）、`packages/core/sglink-link/src/signal.rs`（`RelayTokenOffer`）、
   `packages/core/sglink-flow/src/connection.rs`（`Connection::Relay` 的 `0x01`/`0x02`）、
   `packages/core/sglink-flow/src/flow.rs`（`accept_incoming` 的 `IncomingKind::Relay(token)` →
   `relay.connect_with_token`）。
8. 限制：浏览器不实现被动接收 `relay_token`（收到入站 `relay_token` 只记日志并忽略）；仅验证
   Chrome 150 headless + `127.0.0.1:19585` 明文 `ws`；`wss` 经 TLS 反代未在本轮实测。详见 §7。

## 6. 视频与输入（WP9b，2026-12-25）

会话区新增 `<canvas id="remote-video">`：收 `LinkMessage::Media`（H.264 Annex-B）→ **WebCodecs
`VideoDecoder`** 解码 → canvas；画布上的鼠标/键盘事件编码成 `LinkMessage::Input` 发回 HostSession。
全部是原生 JS（无构建、无外部库）；最小 CBOR 编解码器内联在 `app.js`（CSP `script-src 'self'`）。
**不新增 JS/CSS 文件**：`packages/domain/sglink-server/src/pages.rs` 仍只 `include_str!` `app.js` / `styles.css` /
`index.html`，重新编译 server 即内嵌新内容。

### 6.1 线上格式（与 `sglink-interconnect` / `sglink-stream` 完全一致）

DataChannel 每条**二进制**消息 = `uleb128(len) || CBOR(LinkMessage)`；L3 `/relay` 把**同一条
字节串**放在一个 `0x02` 前缀之后作为 WebSocket binary 帧（文本为 `0x01 || UTF-8`，见 §5.5）；
`LinkMessage` 是 `#[serde(tag="t", content="b")]` → CBOR map `{"t": "...", "b": {...}}`：

| 消息 | CBOR（`b` 内） |
|---|---|
| `Media` | `{"t":"Media","b":{"codec":1,"flags":1,"width":320,"height":240,"pts_ms":0,"payload":<bytes>}}`；`codec` 1 = H.264 Annex-B；`flags` bit0 = 关键帧（IDR，含 SPS/PPS）；`payload` = CBOR bytes（Annex-B：SPS/PPS/IDR/切片） |
| `Input` | `{"t":"Input","b":<InputEvent>}`；`InputEvent` 为内部标记 `k`：`{"k":"Tap","x":0..1,"y":0..1}` / `{"k":"Swipe","from_x":..,"from_y":..,"to_x":..,"to_y":..,"duration_ms":<u32>}` / `{"k":"Key","code":<Android keycode>,"down":true}` / `{"k":"Text","text":"..."}` |

- 解码（`parseLinkMessageFrame`）：严格校验 uleb128（≤5 字节、≤256 KiB）、`cursor + len === frame.length`、
  CBOR 尾部无多余字节、`t` 为字符串；失败 → 回退为旧的「收到 · 二进制」十六进制预览
  （8 字节示例帧 / `web_peer` 的旧二进制帧仍按原样显示）。
- 编码（`encodeLinkFrame`）：整数用 uint（`code` / `duration_ms`）、`x/y/from_*/to_*` 用 float64（Rust `f32`
  可接受）、`Text` 用 UTF-8 tstr、`down` 用 true/false。Tap(0.5,0.5) 整帧 41 字节：
  `28 a2 61 74 65 496e707574 61 62 a3 61 6b 63 546170 61 78 fb 3fe0000000000000 ...`。
- `packages/core/sglink-flow/examples/web_host_stream.rs` 的单测
  `js_encoded_input_frames_deserialize_like_controller_session` 把 app.js 编码出的 5 种帧 hex 喂给
  `LinkMessage::from_frame`，断言与 `ControllerSession::send_input` 的 `InputEvent` 相同
  （Tap/Swipe/Key down/Key up/Text「hello 世界」）；即浏览器帧与 Rust 控制端帧格式等价。
- 旧文本聊天 `dc.send(string)` 与「发送二进制示例」保留原行为；收到的文本仍进日志。

### 6.2 解码：`Media` → WebCodecs `VideoDecoder` → `<canvas>`

1. `ArrayBuffer` → `parseLinkMessageFrame`；`t === "Media"` → `handleMediaPacket`。
2. **codec 串**：从关键帧的 SPS NAL（type 7）读 `profile_idc` / constraint flags / `level_idc` →
   `avc1.PPCCLL`（实测 `avc1.640c14` = High / level 20）；没有 SPS 时按
   `avc1.64001f` → `avc1.4d401f` → `avc1.42001f` 顺序探测。用
   `VideoDecoder.isConfigSupported({codec, codedWidth, codedHeight, optimizeForLatency: true})` 逐个探测。
   **不带 `description`** → 浏览器按 Annex-B 解析（实测无需 AVCC 配置）。
3. **配置/重配**：关键帧（`flags & 1`）到来且 decoder 未配置 / codec 或宽高变化 → 关闭旧 decoder，
   `new VideoDecoder({output, error})` → `configure(chosen)`；非关键帧在未配置时排队等关键帧；
   队列上限 90 块，溢出丢弃直到下一个关键帧。已配置且 config 未变时关键帧直接解码。
4. `decoder.decode(new EncodedVideoChunk({type: key ? "key" : "delta", timestamp: pts_ms * 1000, data: payload}))`；
   `output(frame)`：按 `displayWidth/displayHeight` 设置 canvas 的 `width/height` 属性 → `drawImage` →
   `frame.close()`；首帧后 canvas 显示、placeholder 隐藏；`#video-stats` 显示
   `已解码 N 帧 · fps · 宽×高 · codec`（fps 为最近 1 秒窗口内的帧数）。
5. **错误**：`error` 回调 / `decode()` 抛错 → 日志 `解码错误：…`、置 `failed`、关闭 decoder、清队列；
   **下一个关键帧**到来时自动重新 `configure`。
6. **降级**：没有 `VideoDecoder`（非安全上下文 / 浏览器不支持）或所有 codec 都
   `isConfigSupported = false` → placeholder 显示「WebCodecs 不可用（降级：仅显示帧信息）」并列收到的
   H.264 帧数 / 宽高 / 关键帧数 / 最近 pts（不伪造画面）。
7. 每次新连接 / 失败 / 断开在 `closePeer` 里 `resetVideo()`：关闭 decoder、清队列/统计、canvas 清空并隐藏、
   恢复占位；不会把上一会话的画面留给下一会话。`resetVideo` 用 generation 计数防止旧的异步探测回写。

> WebCodecs 只在**安全上下文**可用：`http://127.0.0.1` / `http://localhost` 与 https 可以；
> 用局域网 IP 的明文 `http://192.168.x.x:9589` 打开时 `VideoDecoder` 未定义 → 页面走降级路径并提示。
> 本机验证使用 `http://127.0.0.1:19589/app`（`isSecureContext === true`）。

截图（统一归档）：`docs/design/live/52-web-v7-video-host-stream.png`（解码中）；原 `53-…-video-input`（最终帧 + 输入日志）、`54-…-video-fullpage`（整页）已于 2026-12-27 精简（见 [调研-文档精简清单](../../docs/调研-文档精简清单.md) §3.1）。

### 6.3 输入：canvas 鼠标 / 键盘 → `InputEvent`

画布 `#remote-video` 有 `tabindex="0"`（点击或 Tab 聚焦）；CSS 按比例放大显示（上限 720 CSS px；
内部 canvas 仍是 320×240，事件按 `getBoundingClientRect()` 归一化到 0–1、clamp、保留 4 位小数）：

| 交互 | 发出的 `InputEvent` |
|---|---|
| 在画布上按下并在原位（位移 < 2% 画布）松开 | `Tap {x, y}` |
| 按下后拖动（位移 ≥ 2%）再松开（含在画布外松开，监听在 `window`） | `Swipe {from_x, from_y, to_x, to_y, duration_ms}`（duration = 按下到松开毫秒数） |
| 聚焦画布后按特殊键 | `Key {code: Android keycode, down}`：Enter=66、Backspace=67、Tab=61、Space=62、Esc(BACK)=4、Delete=112、方向 19/20/21/22、Home=3、End=123、PageUp=92、PageDown=93、Shift=59、Ctrl=113、Alt=57、Meta=117（与 `packages/core/sglink-input/src/mapping.rs` 的表一致）；keyup 发 `down:false` |
| 聚焦画布后按可打印字符（无 Ctrl/Meta/Alt） | `Text {text: key}`（keydown 发一次；Ctrl/Meta/Alt 组合不拦截，留给浏览器快捷键） |
| 「发送 InputEvent::Text」输入框（Enter 或按钮） | `Text {text: 输入内容}`（与旧文本聊天 `dc.send(string)` 是两条路） |

- 发送：`encodeLinkFrame({t:"Input", b:event})` → `dc.send(frame.buffer)`；连接未就绪时画布事件直接忽略
  （文本输入框禁用），空文本不发送。
- 每个发出的输入记一条日志「发出 · 输入」：`Tap x=0.499 y=0.499` / `Swipe (…) → (…) · 160ms` /
  `Key code=66 down（Enter）` / `Text "hello 世界"`；收侧若收到 `Input` 记「收到 · 输入」。
- 不支持的输入（右键/中键/滚轮/多指/组合快捷键/剪贴板）未实现（见 §7）。

### 6.4 Chrome ↔ Rust `HostSession` 端到端验证（2026-12-25）

- Rust 示例：`packages/core/sglink-flow/examples/web_host_stream.rs` — `accept_incoming` 被动收 L2 offer；
  `HostSession` + `TestPatternSource`（320×240@15fps，30 帧，`skip_frames=false`）+ OpenH264 High；
  `MockInjector`；`--input-grace-ms 8000`；打印 `SUMMARY` 与每条 `INPUT <DesktopInput json>`。
- CDP 脚本：`apps/web-v7/tests/video-input-cdp.mjs`（Node 24；CDP 9362；profile `/tmp/sglink-web-video-chrome`；
  Chrome 150 `--headless=new --disable-features=WebRtcHideLocalIpsWithMdns --allow-loopback-in-peer-connection`）。
  脚本自己起 Chrome + example；**需先起 server**（§2）。
- **结果 30/30**（`/tmp/sglink-web-video-result.json`，本机）：
  - 浏览器点「连接」→ 发起方 offerer（不依赖 ID 字典序）；L2 P2P 连接，DC `sglink` 打开；
    Rust `ACCEPTED peer_id=CTRLWEB01 level=P2p`（`web_host_stream` 是 `accept_incoming` 被动 answerer）；
  - WebCodecs：`avc1.640c14` 被支持并配置；30 帧全部解出（`已解码 30 帧 · 14.0 fps · 320×240`；
    `frames_sent=30 frames_skipped=0 keyframes_sent=1`）；canvas `getImageData` 非背景像素 **66,233 / 76,800**、
    平均 RGB **127.9**、`toDataURL` **43,394** 字节 → 真实测试图案（非空白/非伪造）；
  - Tap（CDP 点击画布中心）→ 页面 `Tap x=0.499 y=0.499` → Rust
    `INPUT {"type":"mouse_move","x":159,"y":119}` + `mouse_button left down/up`（`round(0.499*319)=159`）；
  - Swipe（CDP 按下 0.3→0.7 横向拖动）→ 页面 `Swipe (0.299, 0.499) → (0.699, 0.499) · 160ms` → Rust 11 条
    `DesktopInput`（move + down + 8 moves + up，x 从 95 到 223、y=119）；
  - Key（CDP keyDown/keyUp Enter）→ `Key code=66 down/up` → `{"type":"key","key":"enter","down":true/false}`；
  - Text：画布按 `a` → `{"type":"text","text":"a"}`；远程文本输入框 `hello 世界` → `{"type":"text","text":"hello 世界"}`；
  - `HostSummary`：`stop_reason=MaxFrames frames_taken=30 frames_sent=30 frames_skipped=0 keyframes_sent=1
    input_events=6 desktop_events=18`（Tap 3 + Swipe 11 + Key 2 + Text 1 + Text 1）→ **数量完全一致、无丢失**；
  - 结束：`DC` 关闭 → 页面回闲置且画布重置为占位（`#video-stage[data-state=idle]`、canvas 隐藏）；example exit 0；页面 **0 未捕获异常 / 0 console.error / 0 Log error / 0 网络失败**。
- **回归**（旧功能）：`/tmp/sglink-web-cdp-interop.mjs`（`web_peer`：Chrome↔Rust L2 文本 echo + 8 字节二进制、
  A/B 两轮 offerer/answerer）重跑 **20/20** 通过，exit 0、0 console error。
- 说明：`MockInjector` 记录的是映射后的 `DesktopInput`（Tap→MouseMove+Left down/up 等是 `sglink-input`
  的映射结果），不注入真实桌面；`HostSummary.input_events` 才是原始 `InputEvent` 条数。
  `INPUT` 行在 `run()` 返回后（帧源耗尽 + `input_grace` 之后）统一打印，不是实时逐条。

## 7. 限制 / 安全说明

- **媒体范围**：只有视频（`Media` H.264 Annex-B → WebCodecs → canvas）；**无音频 / 麦克风 / 剪贴板 / 文件**，
  也没有 SDP 媒体轨协商（视频仍走 DataChannel）；不是完整远程桌面（无真桌面采集，示例用测试图案）。
- **WebCodecs 只在 Chrome 150（headless=new，macOS）验证**；Firefox/Safari/移动端未验。
  `VideoDecoder` 需要安全上下文（https 或 localhost/127.0.0.1）；非安全上下文/native 不支持时走 §6.2 降级（帧信息）。
- **H.264 约束**：仅 `codec=1` Annex-B + 无 `description`；不处理 B 帧重排（PTS 直接透传）；不做 ACK /
  关键帧请求 / 丢帧恢复（丢关键帧后只能等下一个 IDR）；待解码队列上限 90 块；单帧 ≤256 KiB
  （`sglink-interconnect` 上限；大分辨率/高码率的关键帧可能超限，示例 320×240 关键帧 1404 字节）。
- **输入范围**：仅 `Tap`/`Swipe`/`Key`（Android keycode 子集）/`Text`；无右键/中键/滚轮/多指/剪贴板/组合键
  快捷键（Ctrl/Meta/Alt 不拦截）；`MockInjector` 只记录、不注入真实桌面。画布坐标按显示矩形归一化，
  非 4:3 画面按 canvas 自身宽高比显示（`height:auto`）。
- **`HostSession` 不接受纯文本**：`web_host_stream` 用 `HostSession`，其 `StreamReceiver` 把文本消息当协议错误
  （`expected a binary LinkMessage frame, got a text message`）。旧文本聊天请对 `web_peer`；页面自身的文本
  发送/8 字节二进制示例未改，对 `web_peer` 仍 20/20 通过。
- **角色**：页面点「连接」= 发起方 → **永远 offerer**（L2/L4 同一套）；`web_host_stream` 用
  `accept_incoming`（被控端强制 answerer）→ 直接配对，与 `device_id` 大小无关。**answerer 分支**仅用于
  应答闲置时暂存的对方 `rtc_offer`。旧 `web_peer` 仍按字典序 `connect_peer`：页面 ID 更小时无冲突；
  页面 ID 更大时请先让 `web_peer` 发 offer（暂存后页面 answerer），否则双方可能都发 offer 而超时。
  `web_host_stream` 只等入站 offer，没等到会 `ACCEPT_TIMEOUT`。
- **没有真 STUN/TURN 的 L4 视频验证**：本轮仍只用 `--rtc lan` 的 host 候选（Chrome 禁用 mDNS + 回环放行）。
- **登录/设备/信令/安全说明**（无鉴权 register、CORS `*`、TLS、mDNS 等）沿用 WP9a，见 §7 其余条目与 §8.3。
- **L3 浏览器侧范围（WP9c）**：只实现 **发起方**（`POST /api/relay-token` → 发 `relay_token` →
  连 `/relay`）；不实现被动接收 `relay_token`（入站 `relay_token` 只记日志忽略），也不做
  `connect_peer` 的按 `device_id` 字典序 L3 选角。因此 L3 自动回落主要与 `accept_incoming` 被控端
  （`web_host_stream --l3` / `web_host_stream --l3-only` / `sglink-ui` 被控端）配对；与旧
  `web_peer`（`connect_peer`，按字典序）在 L3 上是否配对取决于 ID 大小——页面 ID 小于对端时
  对端等 token 可由页面发放；页面 ID 更大时对端也会发自己的 token，页面忽略后双方可能超时
  （L2 正常时不会进入 L3；L4 仍可作为最后兜底）。
- **L3 连接判定**：`/relay` WS `open` 不等于已配对（服务端先升级再等第二个客户端）。页面在收到
  首个对端帧/文本（或 `pair_timeout_secs + 2 s` 无帧的 grace）后才进入 connected；对端一直不
  发任何帧时 UI 会多等一个配对窗口。`PairTimeout` 由服务端 `SGLINK_RELAY_PAIR_TIMEOUT_SECS`
  控制（默认 15 s；token TTL 默认 30 s，由 `SGLINK_RELAY_TOKEN_TTL_SECS` 控制）。
- **L3 已验证范围**：仅 Chrome 150 headless + `127.0.0.1:19585` 明文 `ws://` + `web_host_stream
  --l3-only`（`--rtc lan`，无 STUN/TURN）；跨网络/高延迟/丢包、`wss`（TLS 反代）、其它浏览器未验。
  token 为一次性且只在本次连接日志中打码，但页面已把它发给对端（`RelayTokenOffer`），能读到
  `/ws` 信令的在线端仍可能抢先 claim；生产请走 TLS（既有信令无鉴权限制同 §7 其它条目）。
- **L3 文本**：浏览器文本消息按 `0x01 || UTF-8` 发送；`HostSession` 同 DataChannel 一样不接受
  纯文本（会当协议错误），文本/日志仅用于 `web_peer` 类对端或页面自身日志。8 字节二进制示例
  在 L3 上按 `0x02` 前缀发送，回显后的 `handleBinaryFrame` 回退 hex 预览（同 DC 行为）。
- **L4 成功未实测**：只在无 TURN 配置的服务端上验证了「L2 失败 → 请求 TURN 凭据 503 → 清楚报错」；
  真实 coturn（9586/UDP、multiplex-peer 补丁）联调待做。
- **STUN 未实测**：本地没有 9585/UDP STUN；浏览器收集 3 秒后带 host 候选继续。
- **mDNS 互操作**：Chrome 默认可能把 host 候选混淆为 `*.local`（mDNS），webrtc-rs 一侧不能解析；
  本次 Chrome↔Rust 互通测试是在 Chrome 启动参数 `--disable-features=WebRtcHideLocalIpsWithMdns`
  下完成的（同时用了 `--allow-loopback-in-peer-connection` 便于本机回环）。浏览器↔浏览器（都支持
  mDNS）或带真实 STUN srflx 候选的场景需在真实网络再验；未验证默认 mDNS 下 Chrome↔Rust 是否成功。
- **Web 仅有 1 个 DataChannel / 1 条活动连接**：同时只能有一个目标；新连接/换 ID 会先断开旧连接。
  不做自动重连（断开后手动点「连接」）；信令 WS 断开不会自动重连（点「应用并上线」）。
- **登录态不持久**：token 只在 JS 内存，刷新/关闭页面需重新登录；设备 ID 才存 localStorage
  （key `sglink.web-v7.device-id`）。不写 Cookie、不写 sessionStorage。
- **信令注册无鉴权**：`/ws` 的 `register` 不校验 Bearer；任何人可注册任意 ID 收/发 signal（服务端
  README §13 的既有限制）。登录只影响设备 API；页面不会把「在线」当安全身份。
- **CORS 为 `*`**：`/api/*` 对任意 Origin 返回 `Access-Control-Allow-Origin: *`（不使用 Cookie 凭据，
  token 通过 Authorization 显式携带）；这是给 9589 跨源调用 9585 用的。页面自身 CSP 较严且文本全部
  `textContent` 渲染；若 9589 被注入 XSS，内存中的 token 仍可能被窃取 → 生产请走 TLS 并保护静态页。
- 设备列表的 `online` 来自内存信令表，可被任意 WS `register` 伪造（既有语义）。
- **TLS**：本仓库进程只监听明文 HTTP/WS；生产的 https/wss（9589 页面 & 9585 API/WS）需 nginx 终止
  （见 server README §11.1，尚未在本轮实测）。`?server=https://…` 会推导 `https/wss`。
- 仅验证 Chrome 150（headless）；其它浏览器（Firefox/Safari/移动端）未验。
- `?server=` 的协议/端口解析是启发式：`host:port` → http/ws；`https://…`/`wss://…` → https/wss；
  未填端口时按协议默认（http 80 / https 443）。
- 打开方式：建议 `http://host:9589/app`（或经 nginx）；`file://` 打开不保证（fetch/WS 的 Origin 为 null，
  CSP/CORS 行为未验）。

## 8. 验证记录（2026-12-24 WP9a；2026-12-25 WP9b 见 §8.4；WP9c 见 §8.6）

### 8.1 服务端测试 / 静态检查（全部通过）

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p sglink-server
cargo clippy -p sglink-server --all-targets -- -D warnings
cargo fmt -p sglink-server -- --check
cargo clippy -p sglink-flow --all-targets -- -D warnings   # 含新增 web_peer 示例
```

- `cargo test -p sglink-server`：**34 passed, 0 failed**
  （lib 单测 7 + `tests/config.rs` 7 + `tests/server.rs` 9 + `tests/v2.rs` 9 + 新增 `tests/web.rs` 2）。
  原有 32 个测试全部保留，只把两处「9589 占位文案」断言更新为真实 Web 客户端标题/资源引用。
  新增：
  - `web_client_serves_real_page_and_embedded_assets`：`/`、`/app` 的 HTML/CSP、`/app.js`、`/app.css`、
    `/styles.css` 别名、`/favicon.svg`、`/health`、未知路径 404；检查 JS 里协议/API 关键字与无占位文案。
  - `api_cors_allows_browser_preflight_and_cross_origin_requests`：`OPTIONS /api/{auth/register,auth/login,devices,turn-credentials}`
    返回 204 + `ACAO: *` + 允许 `Authorization, Content-Type`；跨源 401/201/200 响应带 `ACAO: *`；
    跨源注册 → 带 Bearer 的 `POST /api/devices` → `GET /api/devices` 全链路可通；`/`、`/health`、未知路径不含 CORS 头。
- `clippy` 两条命令 exit 0；`fmt --check` exit 0（`cargo fmt --all -- --check` 也通过）。
- 另：`cargo build -p sglink-flow --example web_peer` 成功；`cargo test -p sglink-flow --examples`：`web_peer` 内置的 2 个参数解析单测通过。

### 8.2 curl（真实进程）

`./target/debug/sglink-server --role all --bind-signal 127.0.0.1:19585 --bind-admin 127.0.0.1:19588 --bind-web 127.0.0.1:19589 --db :memory:`

- `GET :19589/app` → 200, `text/html; charset=utf-8`, `cache-control: no-store`, `content-security-policy`（含 `script-src 'self'`、`connect-src 'self' http: https: ws: wss:`）、`x-content-type-options: nosniff`、`referrer-policy: no-referrer`；HTML 含 `SgLink`、`/app.js`、`/app.css`、`device-id`、`message-log` 等。
- `GET :19589/app.js` → 200, `text/javascript; charset=utf-8`, 70336 bytes；`/app.css`、`/styles.css` → 200 `text/css`；`/favicon.svg` → 200 `image/svg+xml`；`/health` → `{"service":"sglink-web","role":"all",...}`；`/nope` → 404。
- `OPTIONS :19585/api/auth/register`（带 Origin/Request-Method/Request-Headers）→ 204 + `access-control-allow-origin: *` + `access-control-allow-methods: GET, POST, OPTIONS` + `access-control-allow-headers: Authorization, Content-Type` + `access-control-max-age: 600`。
- `GET :19585/api/devices`（带 Origin，无 token）→ 401 + `www-authenticate: Bearer realm="sglink"` + `access-control-allow-origin: *`。

### 8.3 Headless Chrome 150（CDP，真实页面；WP9a）

Chrome：`/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` **150.0.7871.125**，
`--headless=new --remote-debugging-port=9351 --user-data-dir=/tmp/sglink-web-v7-chrome-profile
--disable-features=WebRtcHideLocalIpsWithMdns --allow-loopback-in-peer-connection`；
页面 `http://127.0.0.1:19589/app?server=127.0.0.1:19585`，用 Node 24 的 WebSocket 直连 CDP 驱动（无额外依赖）。
脚本与原始结果在本机 `/tmp/sglink-web-cdp-ui.mjs`、`/tmp/sglink-web-cdp-ui.json`、`/tmp/sglink-web-cdp-interop.mjs`、`/tmp/sglink-web-interop.json`（不入库）。

**A. UI / 功能（38/38 项检查通过）**

- 页面加载：title `SgLink · Web 客户端`；`/app.js`、`/app.css` 同源加载；自动生成 9 位 ID（如 `8QHXSAVF2`）并自动 `register` → 身份状态「已上线：信令已注册为 …」；侧栏/端点显示 `http://127.0.0.1:19585`、`ws://127.0.0.1:19585/ws`。
- 注册（UI 表单）→ `POST /api/auth/register` 201，自动登录；空设备列表显示「还没有设备…」；点「登记本机为我的设备」→ `POST /api/devices` 200 → 列表出现本机 ID、在线徽标、本机徽标（`共 1 台设备 · 在线 1 台`）；本机行的连接按钮禁用。
- 退出登录 → `POST /api/auth/logout` 200，回登录表单且清空设备列表；用用户名 + 密码登录 → `POST /api/auth/login` 200，设备列表恢复（`GET /api/devices` 200）。
- 离线目标（`ZZZZZZ999`）→ 角色提示（offerer）+ 点击连接 → `lookup` → 显示「对方设备 ZZZZZZ999 不在线…」，按钮恢复；
- 连接自己 → 立即拒绝并提示「不能连接本机设备 ID」；
- 「换一个 ID」→ 生成并重新注册（如 `8QHXSAVF2`）；自定义 `CUSTOM9AA` →「应用并上线」→ 已上线为该 ID；
- 「清空记录」→ 日志只剩 1 条系统行；
- **Console 无错**：0 `Runtime.exceptionThrown`、0 `console.error/assert`、0 `Log.entryAdded` error、0 `Network.loadingFailed`；仅有 1 条 `console.info`（`[SgLink Web] loaded http://… ws://…`，重载前有 1 条更早的同文案 info 被 CDP 重放，按时间戳归类为 replayed）。截图：`../../docs/design/live/50-web-v7-account-devices.png`。

**B. Chrome ↔ Rust `sglink-flow`（`web_peer`）L2 互通（19/19 项检查通过）**

> **角色语义注**：下列结果是 WP9a 当时（按 `device_id` 字典序定 offerer）的记录。WP9b 改为「点连接 =
> 发起方 offerer」后，同一 `/tmp/sglink-web-cdp-interop.mjs` 重跑仍 **20/20** 通过：A 轮页面发起 →
> offerer；B 轮 `web_peer`（`RUSTWEB02` < `ZZTEST001` 的旧 `connect_peer`）先发 offer，页面闲置暂存后点
> 连接 → **仍走 answerer 分支**。页面角色标签现为 `offerer（本机发起）` / `answerer（应答对端 offer）`，
> 角色提示不再含字典序比较。

启动 `target/debug/examples/web_peer --server 127.0.0.1:19585 --rtc lan --l2-timeout-secs 30 --duration-secs 40`（`--delay-ms 0`），页面点「连接」：

| 轮次 | 角色（WP9a：由 ID 字典序；WP9b 后见上注） | 结果 |
|---|---|---|
| A | **Chrome offerer**（`CUSTOM9AA` < `RUSTWEB01`） | Chrome「已连接 RUSTWEB01 · L2 P2P 直连 · offerer」；Rust `REPORT`：L1 failed 0ms → **L2 p2p succeeded 3571 ms**，`final_level:"p2p"`；Chrome 收到 Rust 的 `hello from rust web_peer` 文本 + `00 01 02 03 fe ff`（6 字节）；Chrome 发 `hello from chrome` → Rust `RX text` / `TX text: echo: hello from chrome` → Chrome 收到 `echo: hello from chrome`；Chrome 点「发送二进制示例」`00..07` → Rust `RX bytes (8)` / 原样回显 `TX bytes (8)` → Chrome 日志出现 `[8 字节] 00 01 02 03 04 05 06 07`；点断开 → 空闲（日志「已断开：用户断开连接」），Rust 输出 `PEER_CLOSED` … `DONE`，**exit 0**。 |
| B | **Rust offerer**（`RUSTWEB02` < `ZZTEST001`） | Rust 先注册并发 `rtc_offer`；Chrome 闲置时收到并暂存（日志「收到来自 RUSTWEB02 的 rtc_offer（已暂存 60 秒）…」），随后把 `ZZTEST001` 应用并上线、填 `RUSTWEB02` 点连接 → 「使用暂存的…offer；本机作为 answerer 应答」→ Chrome「已连接 RUSTWEB02 · L2 P2P 直连 · answerer」；Rust `REPORT`：**L2 p2p succeeded 4835 ms**；文本往返 `round two from chrome` → `echo: round two from chrome`；断开后 Rust `PEER_CLOSED` → `DONE`，**exit 0**。 |

- 两轮期间页面 **0 异常 / 0 console.error / 0 Log error / 0 network failure**（CDP 重放的 1 条旧 info 已按时间戳排除）；截图：`../../docs/design/live/51-web-v7-interop-connected.png`（A 轮连接中 + 文本/二进制往返）。
- 说明：本轮以 host 候选互通（Rust `--rtc lan`；Chrome 带禁用 mDNS 的启动参数，浏览器 STUN 3 秒超时后带 host 候选继续）。**不是**真实 STUN（9585/UDP）或真实 TURN 的验证。
- L2 失败后的 L4 兜底请求路径曾被观察到：一次调试运行里（当时尚未修好 `rtc_answer` 的 `level` 匹配）Chrome 等 answer 超时后调用 `POST /api/turn-credentials`，因服务端未配置 `SGLINK_TURN_SECRET` 返回 503，页面最终提示「L2 P2P 未连通（…）；L4 TURN 不可用（服务端未启用 TURN（需要 SGLINK_TURN_SECRET））」。修复后 19/19 通过；**成功经 TURN 建连未验证**。

### 8.4 WP9b：WebCodecs 视频 + 输入（Chrome ↔ Rust `HostSession`，2026-12-25）

- `cargo test -p sglink-flow --examples`：WP9b 当时 **6/6**（`web_host_stream` 参数解析 4 + JS 编码帧的 Rust
  `LinkMessage::from_frame` 兼容性 1 + `host_of` 1）；`web_peer` 2/2 仍通过。WP9c 新增 `--l3`/`--l3-only` 后
  `web_host_stream` 为 **7/7**（见 §8.6）。
- `cargo clippy -p sglink-flow --examples -- -D warnings`：干净；`cargo fmt -p sglink-flow -- --check`：通过。
- `cargo test -p sglink-flow`：全部通过（含 16 e2e + 4 L4 + 3 doc；本次仅新增 dev-deps/示例，未改 flow 源码）。
- `node apps/web-v7/tests/video-input-cdp.mjs`：**30/30**（详见 §6.4；截图 `../../docs/design/live/52-web-v7-video-host-stream.png`、
  `video-input.png`、`video-fullpage.png`；原始结果 `/tmp/sglink-web-video-result.json`，不入库）。
- 旧 `/tmp/sglink-web-cdp-interop.mjs` 回归：**20/20**（`web_peer` 文本 + 二进制双轮；A 轮页面发起 →
  offerer；B 轮 Rust 先发 offer → 页面暂存后 answerer）。角色改为「点连接 = offerer」后重跑仍 20/20。
- 未验证：真实 STUN/TURN 下的视频；非 Chrome/非安全上下文；大分辨率关键帧（> 256 KiB）；
  长时间流/大量丢帧；真桌面 `XcapFrameSource` + `EnigoInjector`（本轮示例用 `TestPatternSource` + `MockInjector`）。

### 8.5 未验证 / 待后续

- 真实 **STUN 9585/UDP** 与 **coturn 9586/UDP（multiplex-peer 补丁）** 联调；L4 TURN 成功建连（需真实失败 L2 + 可用 TURN 凭据 + coturn）。
- L3 `/relay` 的**真实跨网络**（公网/高延迟/丢包）、TLS `wss` 反代、大消息/长时间流；L3 失败后 **L4 TURN 成功**回落
  （本轮只验证了 L3 配对超时 → L4 凭据 503 的失败链，见 §8.6）。
- 浏览器被动接收 L3 `relay_token`（被控端）与 `connect_peer` 字典序 L3 选角；本轮只做浏览器发起方。
- 默认 Chrome（**未**禁用 mDNS 混淆）↔ webrtc-rs 的 L2；真实 NAT/对称 NAT/公网。
- 浏览器 ↔ 浏览器（两个页面/两台设备）实连（协议相同，本轮用 Rust 端验证；未专门跑双页面）。
- nginx TLS/WSS 反代下的 `https://…:9589` 与 `https://…:9585`。
- Firefox/Safari/移动端；`file://` 打开；大消息/分片/背压；长时间稳定性。
- 登录限速、WS register 与账号绑定等（服务端既有遗留，见 server README §13）。

### 8.6 WP9c：L3 WebSocket `/relay` + WebCodecs（Chrome ↔ Rust `web_host_stream --l3-only`，2026-12-25）

- 构建：`cargo build -p sglink-server -p sglink-flow --example web_host_stream`（server 必须重编，页面由
  `include_str!` 内嵌；`--example` 不会重编 `-p sglink-server` 的 bin，需单独 `cargo build -p sglink-server`）。
- 单测：`cargo test -p sglink-flow --example web_host_stream` → **7/7**（含新增
  `l3_flags_enable_the_self_tcp_relay_level`，以及 `--l3=1` / `--l3-only=yes` 带值被拒）；
  `cargo clippy -p sglink-flow --all-targets -- -D warnings` 干净；`cargo fmt -p sglink-flow -- --check` 通过。
- L3 端到端：`node apps/web-v7/tests/l3-relay-cdp.mjs` → **44/44**，exit 0；原始结果
  `/tmp/sglink-web-l3-result.json`（不入库）。**脚本自起 `sglink-server`**（19585/19588/19589，`:memory:`；
  若 19585 `/health` 已就绪则复用），host 用 `web_host_stream --l3-only`，Chrome 150 headless（CDP 9363）打开
  `/app?server=127.0.0.1:19585&l3=1`（`#force-l3` 复选框自动勾选）。
  - 浏览器日志（成功路径）：`已强制走 L3` → `已申请 L3 relay token（有效期 30 秒，配对超时 15 秒，
    relay_path /relay?token=<redacted>）` → `已发送 relay_token → RUSTHOST1（RelayTokenOffer，type=relay_token…）`
    → `正在连接 L3 中继 ws://127.0.0.1:19585/relay?token=<redacted>` → `L3 /relay WebSocket 已打开；等待对端加入配对…`
    → `收到首帧视频 Media：H.264 Annex-B 320×240，关键帧，pts=0ms，1404 字节` → `已连接 RUSTHOST1 · L3 TCP 中继（WebSocket）`；
    日志**无** `已发送 rtc_offer` / `L2 P2P 失败`（确认 L2 被跳过）。
  - Rust：`ACCEPTED peer_id=CTRLWEB01 level=TcpRelay transport=TCP 中继` → `SESSION_START … frames=30` →
    `SUMMARY stop_reason=MaxFrames frames_taken=30 frames_sent=30 frames_skipped=0 keyframes_sent=1
    payload_bytes_sent=4950 input_events=6 desktop_events=18` → exit 0。
  - WebCodecs：L3 `0x02` 前缀的 Media 帧全部解出 → `已解码 30 帧 · 14.0 fps · 320×240 · avc1.640c14`；
    canvas `getImageData` 非背景像素 **66,233 / 76,800**（首帧检查时点；末帧 **66,252 / 76,800**）、平均 RGB **127.9**、
    `toDataURL` 43,394 字节（真实测试图案，非空白）。
  - 输入（`0x02` 前缀的 `LinkMessage::Input` 经 `/relay` 发出）：Tap `x=0.499 y=0.499` →
    `mouse_move (159,119)` + left down/up；Swipe `(0.299,0.499)→(0.699,0.499) · 175ms` → 11 条 DesktopInput；
    Enter → Key 66 down/up → `{"type":"key","key":"enter","down":true/false}`；Text `"a"`、`"hello 世界"` 均到达；
    `input_events=6 desktop_events=18`（与 WP9b 的 DC 路径一致）。
  - 面板：`#fact-level=L3 TCP 中继（WebSocket）`、`#fact-role=发起方（relay_token）`、
    `#fact-ice=—（WebSocket，无需 ICE）`、`#fact-dc=open · /relay`、`#pill-dc-text=L3 /relay 已连接`、
    `#pill-conn-text=已连接 · L3 中继`。
  - 结束：对端关闭 `/relay` → 页面 `conn-panel[data-state=idle]`、canvas 隐藏、占位恢复、`video-stats` 回
    「等待远端画面…」。
  - **失败链**（同脚本第二段）：页面 reload 后保持 `?l3=1`，起**默认 L2-only** 的 `web_host_stream`
    （不接 `relay_token`）→ 浏览器 `/relay` 等配对 → 服务端 `relay_pair_timeout`（15 s）→ 页面日志
    `L3 /relay 服务端错误：relay_pair_timeout` → 错误文案
    `L3 TCP 中继（WebSocket）未连通（L3 /relay 服务端错误（relay_pair_timeout: no second client connected with this token before the pairing timeout））；L4 TURN 不可用（服务端未启用 TURN（需要 SGLINK_TURN_SECRET））`
    → `conn-panel[data-state=error]`、`连接` 重新可用、`/ws` 仍在线。这是**预期的 1 条 503 网络日志**
    （`POST /api/turn-credentials`）；其余全流程 **0 未捕获异常 / 0 console.error / 0 意外 Log error / 0 loadingFailed**。
  - 截图：`../../docs/design/live/61-web-v7-l3-relay.png`（解码中 13 帧 + L3 日志）；原 `video-l3-input.png`（30 帧 + 6 条输入，`62`）、`video-l3-fullpage.png`（整页，`63`）已于 2026-12-27 精简。
- 回归（旧 L2 路径，同一新版页面/新版 server）：
  - `apps/web-v7/tests/video-input-cdp.mjs`（复制到 `/tmp` 并把 `SHOT_DIR` 改到 `/tmp`，避免覆盖已入库截图）→
    **30/30**，exit 0；Rust `ACCEPTED … level=P2p`，`input_events=6 desktop_events=18`。
  - `/tmp/sglink-web-cdp-interop.mjs`（`web_peer` 文本 + 二进制 A/B 双轮）→ **20/20**，exit 0。
    **已知脚本竞态**：该脚本在 Round B 启动 `web_peer` 后**立刻**读取 `role-hint`，不等待
    `web_peer` 的 `rtc_offer` 到达；重跑第一次读到通用提示而失败，第二次 20/20 通过（Round A 两次都通过）。
    Round B 的暂存→answerer 逻辑未改，属于既有测试时序问题（如需稳定可在读 hint 前轮询等待暂存提示）。
- 未验证：见 §8.5（真实跨网络 `/relay`、`wss`、L4 成功回落、其它浏览器）。

## 9. 与 WP9a 验收对应

| 要求 | 落点 |
|---|---|
| `apps/web-v7/{index.html,styles.css,app.js}`，纯静态无构建 | 见 §1；`packages/domain/sglink-server/src/pages.rs` 用 `include_str!` 内嵌 |
| 登录/注册（9585 `/api/auth/register`、`/api/auth/login`，Bearer） | §3 02；`app.js` `submitLogin/submitRegister`；测试 UI 38/38 |
| 设备列表（`GET /api/devices`）、点设备连接 | §3 02；`loadDevices/renderDevices`；`../../docs/design/live/50-web-v7-account-devices.png` |
| 连接目标 + 会话区（状态、收消息、输入框发送） | §3 03/04；`../../docs/design/live/51-web-v7-interop-connected.png` |
| `/ws` register；`rtc_offer`/`rtc_answer`；offerer 角色（WP9a 为字典序；2026-12-25 起为「点连接 = 发起方 offerer」，见 §5.2）；STUN 9585；非 trickle；`sglink` 标签；`from` 校验 | §5.1–5.4；`tests/web.rs` + Chrome UI/互通验证 |
| 失败/超时提示；断开按钮 | §5.2；UI 测试覆盖离线、连接自己、断开；L4 503 提示 |
| 9589 `/`、`/app`、`/app.js`、`/app.css`；保留 `/health`；其它 404 | `pages.rs` + `tests/web.rs` + curl |
| 9585 `/api/*` CORS + OPTIONS 预检 | `signal.rs` `api_cors` + `tests/web.rs` + curl |
| `apps/web-v7/README.md` | 本文件 |
| 可选：`packages/core/sglink-flow/examples/web_peer.rs` + Chrome↔Rust DataChannel 往返 | §2.1、§8.3 B（19/19；两方向 offerer/answerer 各一轮，文本 + 二进制） |

## 10. 与 WP9b 验收对应

| 要求 | 落点 |
|---|---|
| DataChannel 二进制 → `uleb128 ‖ CBOR(LinkMessage{t,b})`（Media / Input） | §6.1；`app.js` `parseLinkMessageFrame` / `cborDecode` / `encodeLinkFrame` / `cborEncode` |
| `Media` H.264 Annex-B → WebCodecs `VideoDecoder` → canvas；codec 探测（`avc1.64001f` 等）；关键帧/重配/错误处理 | §6.2；`handleMediaPacket` / `configureVideoDecoder` / `pumpVideo` / `onVideoFrame` / `failVideoDecoder`；SPS→`avc1.640c14` |
| 画布：会话区 `<canvas id="remote-video">`，隐藏时占位「等待远端画面…」，首帧显示，fps 统计 | §3、§6.2；`#video-stage[data-state]`、`#video-stats`、`#video-placeholder` |
| 鼠标 → Tap / Swipe（0–1 归一化）；键盘 → `Key`（Android keycode）/ `Text`；通过 DC 发 `LinkMessage::Input` | §6.3；`onCanvasMouse*` / `onCanvasKey*` / `sendInputEvent` / `sendRemoteTextInput`；`ANDROID_KEYCODES` |
| 与 Rust `ControllerSession::send_input` 帧格式一致 | §6.1；`web_host_stream` 单测 `js_encoded_input_frames_deserialize_like_controller_session`；端到端 `input_events=6 desktop_events=18` |
| 保留旧文本消息发送（`dc.send(string)`）、8 字节二进制示例与旧日志窗口 | §6.1、§7；`web_peer` 回归 **20/20**；旧二进制回退 hex 预览 |
| `packages/core/sglink-flow/examples/web_host_stream.rs`（HostSession + TestPatternSource + MockInjector） | §2.2、§6.4；`SUMMARY` / `INPUT` 输出 |
| Chrome ↔ Rust 端到端 + 截图（`apps/web-v7/screenshots/video-*.png`） | §6.4、§8.4；`tests/video-input-cdp.mjs` **30/30**；`video-host-stream.png`、`video-input.png`、`video-fullpage.png` |
| 接口同步：点「连接」= 发起方 = offerer（与 `accept_incoming` 被控端 `web_host_stream`/`sglink-ui` 配对）；answerer 分支保留用于暂存 offer | §5.2、§5.3、§7；`performRtcAttempt(..., roleOverride)` / `connectPeer` 的 `attemptRole` / `pendingOffers`；e2e 与 `web_peer` 回归（A 轮 offerer、B 轮暂存 offer→answerer） |
| 只改 `apps/web-v7/**`、`packages/core/sglink-flow/examples/web_host_stream.rs`（+ flow dev-deps） | `git status`：`apps/web-v7/{index.html,styles.css,app.js,README.md,tests/,screenshots/}`、`packages/core/sglink-flow/{Cargo.toml,examples/web_host_stream.rs}`、`Cargo.lock`（dev-deps 记录） |

## 11. 与 WP9c 验收对应

| 要求 | 落点 |
|---|---|
| 连接顺序 L2 P2P → L3 WebSocket 中继 → L4 TURN；`?l3=1` / 复选框跳过 L2 | §5.4、§5.5；`connectPeer` 的 `state.forceRelay`、`#force-l3` / `?l3=1`；`l3-relay-cdp.mjs` 日志确认无 `rtc_offer` |
| L3 流程：`POST /api/relay-token`（`{device_id}`）→ `/ws` signal `{"type":"relay_token",…}` → WS `/relay?token=` | §5.5 1–3；`fetchRelayToken` / `performRelayAttempt` / `attachRelaySocket`；测试断言浏览器日志 + Rust `level=TcpRelay` |
| 帧加/去 `0x02`（二进制）/`0x01`（文本）前缀，复用 LinkMessage/WebCodecs/canvas/输入/日志 | §5.5 4；`sendTransportBinary` / `sendTransportText` / `handleRelayBinary`；测试 30 帧解码、canvas 非空、Tap/Swipe/Key/Text 全部到达 |
| 传输层抽象（DataChannel vs `/relay` WS）：`sendFrame` / `onBinary` 共用；DC 不加 tag | §5.5 6；`ctx.transport`、`transportReady`、`sendTransport*`、`handleRelayBinary` vs `handleIncomingData` 共享 `handleBinaryFrame` |
| 状态文案 `L3 TCP 中继（WebSocket）`；错误提示并继续 L4 或报错 | §5.5 5；`levelLabel('relay')`、`renderConn`、`attachRelaySocket` 的 error/close 处理；测试失败链 `relay_pair_timeout` → 合并 L4 503 错误 |
| 角色：页面发起方总是 offerer；L3 无 offer/answer；`accept_incoming` 直接接受 token | §5.5 开头；`web_host_stream --l3-only`；测试 `ACCEPTED peer_id=CTRLWEB01 level=TcpRelay transport=TCP 中继` |
| 验证 Chrome ↔ Rust host 走 L3：WebCodecs 解帧、canvas 非空、点击 canvas → Rust `InputEvent`、截图、console 0 error | §8.6；`tests/l3-relay-cdp.mjs` **44/44**；截图 `screenshots/video-l3-{relay,input,fullpage}.png` |
| 回归旧 L2 互通与 WebCodecs L2 测试 | §8.6 回归：`video-input-cdp.mjs` **30/30**；`/tmp/sglink-web-cdp-interop.mjs` **20/20** |
| 更新 README（L3 流程/协议/验证/限制） | §1、§2.2、§5.4、§5.5、§6.1、§7、§8.6、本节 |
| 只改 `apps/web-v7/**` + 可选 `packages/core/sglink-flow/examples/web_host_stream.rs` | 见下方 git 变更清单；未改 sglink-ui/android/media |

**WP9c 变更清单**（不 commit）：

- `apps/web-v7/app.js`：L3 传输（`performRelayAttempt` / `attachRelaySocket` / `fetchRelayToken` /
  `sendTransportBinary` / `sendTransportText` / `handleRelayBinary` / `transportReady` /
  `socketStateLabel`）、`connectPeer` 顺序 L2→L3→L4、`state.forceRelay` / `?l3=1`、
  `renderConn` / `updateComposer` / `sendInputEvent` / `sendText` / `sendBinarySample` 按 transport 分流。
- `apps/web-v7/index.html`：`#force-l3` 复选框与文案（保留既有 SPDX 头）；`apps/web-v7/styles.css`：`.l3-toggle`；
  `apps/web-v7/tests/l3-relay-cdp.mjs`：新增 WP9c 端到端（含失败链）；
  `apps/web-v7/../../docs/design/live/61-web-v7-l3-relay.png`（同批 `62`、`63` 已于 2026-12-27 精简，见 [调研-文档精简清单](../../docs/调研-文档精简清单.md) §3.1）。
- `packages/core/sglink-flow/examples/web_host_stream.rs`：`--l3` / `--l3-only`（默认仍 L2-only）、`l3_enabled` /
  `l2_enabled`、`ACCEPTED` 已含 `level=TcpRelay`、单测 7/7；L4 仍禁用。
