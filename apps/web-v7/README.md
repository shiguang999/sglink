<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# SgLink Web 客户端（`apps/web-v7/`，9589）

> WP9a：9589 不再是占位页，而是**纯静态、无构建步骤**的 SgLink Web 客户端。
> 页面提供本机设备 ID（WS 注册）、登录/注册、我的设备列表、WebRTC 连接与会话收发；
> 与 `sglink-flow` 使用同一套协议：`device_id` 字典序定 offerer、非 trickle SDP、
> `rtc_offer` / `rtc_answer` 经 `/ws` 的 `signal.data` 转发、DataChannel 标签 `sglink`。
> 许可：AGPL-3.0-or-later。

![已连接：Chrome（9589 页面）↔ Rust web_peer 的 L2 P2P DataChannel 文本/二进制往返](screenshots/interop-connected.png)

## 1. 文件

| 文件 | 说明 |
|---|---|
| [`index.html`](index.html) | 单页结构：侧栏 + 4 张卡片（01 本机身份 / 02 账号与设备 / 03 连接目标 / 04 会话）；无内联脚本/样式 |
| [`styles.css`](styles.css) | 全部样式（SgLink v4 的浅色卡片 + 深海军蓝侧栏 + 蓝色强调）；由服务端以 `/app.css`（别名 `/styles.css`）提供 |
| [`app.js`](app.js) | 全部逻辑（原生 JS，无依赖、无打包）：WS 信令、WebRTC、DataChannel、账号/设备 API、DOM 渲染 |
| [`favicon.svg`](favicon.svg) | 小图标（蓝色 `sg`） |
| [`screenshots/`](screenshots) | 验证截图：`account-devices.png`（登录 + 设备列表）、`interop-connected.png`（与 Rust 端互通的会话） |
| [`../../crates/sglink-server/src/pages.rs`](../../crates/sglink-server/src/pages.rs) | 9589 静态托管：`include_str!` 内嵌上述文件（**运行时不需要 `apps/web-v7/` 存在**） |
| [`../../crates/sglink-flow/examples/web_peer.rs`](../../crates/sglink-flow/examples/web_peer.rs) | 可选示例：Rust `FlowClient` 对端（仅 L2），用于与浏览器做 DataChannel 往返 |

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
两端都可以做 offerer：页面 ID 字典序较小 → 页面发 offer；`web_peer` ID 较小 → 它发 offer。

## 3. 页面功能

| 区块 | 行为 |
|---|---|
| **01 本机身份** | 自动生成 9 位大写字母/数字（`A-Z` 去掉 `I/O`、`2-9`，32 字符表，无偏 `& 31`），存 localStorage（仅设备 ID，不存 token）；自动 `register`；可改自定义 ID（区分大小写，trim 后 1–128 字节、无空白/控制字符）→「应用并上线」；「换一个 ID」自动生成并注册。同一 `device_id` 的多个 WS 连接会同时收到信令（服务端 fan-out）。 |
| **02 账号与设备** | 登录（`POST /api/auth/login`，字段 `email_or_username` + `password`）或注册（`POST /api/auth/register`，`email` + `username` + `password`）；成功后 Bearer token 只放 JS 内存，刷新即丢；`GET /api/devices` 展示我的设备（ID / 名称 / 平台 / 版本 / 在线徽标 / 最近活跃）；「登记本机为我的设备」`POST /api/devices`（`device_id` 为当前本机 ID，`name`=SgLink Web 客户端，`platform`=web，`app_version`=web-v7）；点设备行的「连接」即填目标并发起连接；「刷新设备」重新拉列表；「退出登录」`POST /api/auth/logout` 并清本地登录态。401 会清登录态并提示重新登录。 |
| **03 连接目标** | 填对方设备 ID（或从设备列表点连接）；提示将担任 offerer 还是 answerer；「连接」先做 `lookup` 预检（对方离线会立即提示）；「断开」在连接中/已连接时可用。状态栏显示连接/失败原因、角色、层级（L2 P2P / L4 TURN）、ICE 状态、DataChannel 状态。 |
| **04 会话** | 深色日志面板：系统事件（加载/注册/连接/断开/忽略的信令等）、发出/收到的文本、发出/收到的二进制（十六进制预览，最多显示前 64 字节并注明总长）、错误。输入框 Enter 发送、Shift+Enter 换行（IME composing 时不误发）；「发送二进制示例」发 `00..07` 8 字节；「清空记录」清空日志。消息与日志一律 `textContent` 渲染，不拼 HTML。 |

连接失败/超时都会给出原因并可再次点「连接」重试（不做自动重连）；信令断开时若正在协商会
中止本次尝试并提示；**已建立的 DataChannel 不依赖信令 WS**，信令断开不影响会话。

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
  见 [`crates/sglink-server/README.md`](../../crates/sglink-server/README.md) §11.1）。
- STUN 固定 `stun:<api host>:9585`（v7 端口方案）；`?server=` 只改 API/信令 host:port，STUN 端口仍是 9585。
- 9585 的 `/api/*` 已加 CORS（`Access-Control-Allow-Origin: *`、`OPTIONS` 预检、允许
  `Authorization, Content-Type`），所以 9589→9585 可跨源 fetch；`/ws` 的 WebSocket 不受 CORS 限制。
  详见 server README §10.6 / §10.7。

## 5. 信令与 WebRTC 协议（对齐 `sglink-flow`）

### 5.1 `/ws` JSON 文本帧（以 `crates/sglink-server/src/signal.rs` 为准）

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

- **角色**：`ownId < peerId`（普通字符串字典序，等价于 UTF-8 字节序；建议 ID 用 ASCII 大写字母/数字）
  → 本机 offerer：`createDataChannel("sglink")` → `createOffer` → `setLocalDescription` → 等
  `iceGatheringState === "complete"`（最多等 3 秒；未完成则用已收集候选的 `localDescription.sdp` 继续）
  → 发 `rtc_offer` → 等并 `setRemoteDescription(answer)`；否则 answerer：等 `rtc_offer` →
  `setRemoteDescription(offer)` → `createAnswer` → `setLocalDescription` → 收集 → 发 `rtc_answer`。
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
并提示「收到来自 X 的 rtc_offer；填入 X 点连接即可应答」。用户点「连接 X」时：

- 若 `ownId > X`（本机应为 answerer）：把暂存的 `rtc_offer` 当作 X 发来的 offer 直接应答（L4 的
  `level:"turn"` offer 也暂存，等 L2 失败后再用）；
- 若 `ownId < X`（本机应为 offerer）：丢弃暂存 offer，按字典序应由本机发 offer。

**不会自动建立连接**；连接期间来自非目标 peer 的信令一律忽略。这个行为让「对方先点连接、
本机后点连接」也能接上（测试 B 轮即走此路径：Rust 先发 offer、Chrome 后点连接）。

### 5.4 L2 → L4 TURN 兜底（计划内；成功路径未用真实 coturn 验证）

1. L2 `RTCPeerConnection({iceServers:[{urls:["stun:<host>:9585"]}]})`，不带 TURN；
2. L2 失败（等待 SDP 超时 / ICE 失败 / DataChannel 未打开）后，`POST /api/turn-credentials`
   （公开接口，body `{"device_id":"<own>"}`，无 Authorization）；
3. 200 → 用 `username`/`password` 与 `urls`（服务端默认 `turn:9586?transport=udp` 不带 host，页面补成
   `turn:<api host>:9586?transport=udp`）建新 `RTCPeerConnection`，
   `iceTransportPolicy: 'relay'`，同一套 SDP 交换但 `rtc_offer`/`rtc_answer` 带 `"level":"turn"`；
4. 503 `turn_disabled`（未配置 `SGLINK_TURN_SECRET`）或 `rate_limited` → 合并到最终错误文案。

浏览器没有 L3 自研 TCP 中继，也不使用 9587；L1 在网页里就是同一次 ICE 的 host 候选，因此实际只有
「一次 ICE（host/srflx = L1/L2）→ 失败后 L4 TURN」。**真实 STUN 9585/UDP 与 coturn 9586/UDP 的成功
路径未在本轮验证**（见 §7.4）。

## 6. 限制 / 安全说明

- **无媒体**：仅 DataChannel 文本/二进制（无视频、音频、剪贴板、文件）；不是远程桌面画面。
- **L3 不支持**：浏览器不会说自研 TCP relay 协议；`/relay` 不参与本页。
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

## 7. 验证记录（2026-12-24，本轮）

### 7.1 服务端测试 / 静态检查（全部通过）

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

### 7.2 curl（真实进程）

`./target/debug/sglink-server --role all --bind-signal 127.0.0.1:19585 --bind-admin 127.0.0.1:19588 --bind-web 127.0.0.1:19589 --db :memory:`

- `GET :19589/app` → 200, `text/html; charset=utf-8`, `cache-control: no-store`, `content-security-policy`（含 `script-src 'self'`、`connect-src 'self' http: https: ws: wss:`）、`x-content-type-options: nosniff`、`referrer-policy: no-referrer`；HTML 含 `SgLink`、`/app.js`、`/app.css`、`device-id`、`message-log` 等。
- `GET :19589/app.js` → 200, `text/javascript; charset=utf-8`, 70336 bytes；`/app.css`、`/styles.css` → 200 `text/css`；`/favicon.svg` → 200 `image/svg+xml`；`/health` → `{"service":"sglink-web","role":"all",...}`；`/nope` → 404。
- `OPTIONS :19585/api/auth/register`（带 Origin/Request-Method/Request-Headers）→ 204 + `access-control-allow-origin: *` + `access-control-allow-methods: GET, POST, OPTIONS` + `access-control-allow-headers: Authorization, Content-Type` + `access-control-max-age: 600`。
- `GET :19585/api/devices`（带 Origin，无 token）→ 401 + `www-authenticate: Bearer realm="sglink"` + `access-control-allow-origin: *`。

### 7.3 Headless Chrome 150（CDP，真实页面）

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
- **Console 无错**：0 `Runtime.exceptionThrown`、0 `console.error/assert`、0 `Log.entryAdded` error、0 `Network.loadingFailed`；仅有 1 条 `console.info`（`[SgLink Web] loaded http://… ws://…`，重载前有 1 条更早的同文案 info 被 CDP 重放，按时间戳归类为 replayed）。截图：`screenshots/account-devices.png`。

**B. Chrome ↔ Rust `sglink-flow`（`web_peer`）L2 互通（19/19 项检查通过）**

启动 `target/debug/examples/web_peer --server 127.0.0.1:19585 --rtc lan --l2-timeout-secs 30 --duration-secs 40`（`--delay-ms 0`），页面点「连接」：

| 轮次 | 角色（由 ID 字典序） | 结果 |
|---|---|---|
| A | **Chrome offerer**（`CUSTOM9AA` < `RUSTWEB01`） | Chrome「已连接 RUSTWEB01 · L2 P2P 直连 · offerer」；Rust `REPORT`：L1 failed 0ms → **L2 p2p succeeded 3571 ms**，`final_level:"p2p"`；Chrome 收到 Rust 的 `hello from rust web_peer` 文本 + `00 01 02 03 fe ff`（6 字节）；Chrome 发 `hello from chrome` → Rust `RX text` / `TX text: echo: hello from chrome` → Chrome 收到 `echo: hello from chrome`；Chrome 点「发送二进制示例」`00..07` → Rust `RX bytes (8)` / 原样回显 `TX bytes (8)` → Chrome 日志出现 `[8 字节] 00 01 02 03 04 05 06 07`；点断开 → 空闲（日志「已断开：用户断开连接」），Rust 输出 `PEER_CLOSED` … `DONE`，**exit 0**。 |
| B | **Rust offerer**（`RUSTWEB02` < `ZZTEST001`） | Rust 先注册并发 `rtc_offer`；Chrome 闲置时收到并暂存（日志「收到来自 RUSTWEB02 的 rtc_offer（已暂存 60 秒）…」），随后把 `ZZTEST001` 应用并上线、填 `RUSTWEB02` 点连接 → 「使用暂存的…offer；本机作为 answerer 应答」→ Chrome「已连接 RUSTWEB02 · L2 P2P 直连 · answerer」；Rust `REPORT`：**L2 p2p succeeded 4835 ms**；文本往返 `round two from chrome` → `echo: round two from chrome`；断开后 Rust `PEER_CLOSED` → `DONE`，**exit 0**。 |

- 两轮期间页面 **0 异常 / 0 console.error / 0 Log error / 0 network failure**（CDP 重放的 1 条旧 info 已按时间戳排除）；截图：`screenshots/interop-connected.png`（A 轮连接中 + 文本/二进制往返）。
- 说明：本轮以 host 候选互通（Rust `--rtc lan`；Chrome 带禁用 mDNS 的启动参数，浏览器 STUN 3 秒超时后带 host 候选继续）。**不是**真实 STUN（9585/UDP）或真实 TURN 的验证。
- L2 失败后的 L4 兜底请求路径曾被观察到：一次调试运行里（当时尚未修好 `rtc_answer` 的 `level` 匹配）Chrome 等 answer 超时后调用 `POST /api/turn-credentials`，因服务端未配置 `SGLINK_TURN_SECRET` 返回 503，页面最终提示「L2 P2P 未连通（…）；L4 TURN 不可用（服务端未启用 TURN（需要 SGLINK_TURN_SECRET））」。修复后 19/19 通过；**成功经 TURN 建连未验证**。

### 7.4 未验证 / 待后续

- 真实 **STUN 9585/UDP** 与 **coturn 9586/UDP（multiplex-peer 补丁）** 联调；L4 TURN 成功建连（需真实失败 L2 + 可用 TURN 凭据 + coturn）。
- 默认 Chrome（**未**禁用 mDNS 混淆）↔ webrtc-rs 的 L2；真实 NAT/对称 NAT/公网。
- 浏览器 ↔ 浏览器（两个页面/两台设备）实连（协议相同，本轮用 Rust 端验证；未专门跑双页面）。
- nginx TLS/WSS 反代下的 `https://…:9589` 与 `https://…:9585`。
- Firefox/Safari/移动端；`file://` 打开；大消息/分片/背压；长时间稳定性。
- 登录限速、WS register 与账号绑定等（服务端既有遗留，见 server README §13）。

## 8. 与 WP9a 验收对应

| 要求 | 落点 |
|---|---|
| `apps/web-v7/{index.html,styles.css,app.js}`，纯静态无构建 | 见 §1；`crates/sglink-server/src/pages.rs` 用 `include_str!` 内嵌 |
| 登录/注册（9585 `/api/auth/register`、`/api/auth/login`，Bearer） | §3 02；`app.js` `submitLogin/submitRegister`；测试 UI 38/38 |
| 设备列表（`GET /api/devices`）、点设备连接 | §3 02；`loadDevices/renderDevices`；`screenshots/account-devices.png` |
| 连接目标 + 会话区（状态、收消息、输入框发送） | §3 03/04；`screenshots/interop-connected.png` |
| `/ws` register；`rtc_offer`/`rtc_answer`；字典序 offerer；STUN 9585；非 trickle；`sglink` 标签；`from` 校验 | §5.1–5.4；`tests/web.rs` + Chrome UI/互通验证 |
| 失败/超时提示；断开按钮 | §5.2；UI 测试覆盖离线、连接自己、断开；L4 503 提示 |
| 9589 `/`、`/app`、`/app.js`、`/app.css`；保留 `/health`；其它 404 | `pages.rs` + `tests/web.rs` + curl |
| 9585 `/api/*` CORS + OPTIONS 预检 | `signal.rs` `api_cors` + `tests/web.rs` + curl |
| `apps/web-v7/README.md` | 本文件 |
| 可选：`crates/sglink-flow/examples/web_peer.rs` + Chrome↔Rust DataChannel 往返 | §2.1、§7.3 B（19/19；两方向 offerer/answerer 各一轮，文本 + 二进制） |
