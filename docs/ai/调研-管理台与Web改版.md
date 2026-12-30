# 调研：管理台与 Web 客户端对标 crossdesk（技术框架 / 页面清单 / 改版设计 v1）

> 2026-12-28 · design-research · **只读调研 + 设计稿，未改实现代码**（本任务只写 `docs/**`）。
> 关联：[调研-Web端L3迁移mxpyrd.md](调研-Web端L3迁移mxpyrd.md)、[调研-CrossDesk-vs-mxpyrd-画质与框架对比.md](调研-CrossDesk-vs-mxpyrd-画质与框架对比.md)、[apps/web-v7/README.md](../../apps/web-v7/README.md)、[packages/domain/sglink-server/src/pages.rs](../../packages/domain/sglink-server/src/pages.rs)。
>
> **结论先行**
>
> 1. **技术：两边都是「纯静态原生 HTML/CSS/JS，无构建」**。没有 React / Vue / jQuery / 图表库 / 图标字体 / CSS 框架 / npm 依赖；图标是内联 SVG，字体是系统字体。管理台是「一个 `index.html`（7 个页面 section 全量静态铺好，服务端做 `{{SERVER_VERSION}}` 替换）+ `admin.js` + `admin.css`（+ 新版重绘层 `admin-theme.css`）」，`admin.js` 用 `createElement` / `textContent` 拼 DOM（**提供的源码里 `innerHTML` 出现 0 次**）。Web 客户端是 12 个 `<script>` 顺序加载的原生 JS（约 7.1k 行，不含 vendor）+ `styles.css`，唯一第三方是 vendored `webrtc-adapter 9.0.1`。
> 2. **两个问题都有答案**：crossdesk **有管理台**（`/admin`，7 页：overview / resources / data / risk / announcements / settings / about，账号密码来自 `.env` 的 `ADMIN_USERNAME` / `ADMIN_PASSWORD`）；**我们也有**一个最小管理台（9588，1 页 4 个指标卡 + 用户/设备两张表，Bearer token），但离 7 页形态差得远。
> 3. **管理台没有折线图/柱状图库**：只有 CSS 画的进度条/meter 和一条「直连/中继/未上报」比例条；`admin.js` / `admin.css` 中无 canvas、无 Chart.js / ECharts / D3。想要 7 天趋势，要么新增数据采集 + 纯 SVG 手绘，要么别做。
> 4. **管理台登录**：不是 Bearer token，而是 `ADMIN_USERNAME` / `ADMIN_PASSWORD` 表单登录 → `Set-Cookie: cd_admin_session=…; HttpOnly; Secure; SameSite=Strict`（服务端内存会话，默认 8h）→ 写操作再带 `X-CrossDesk-CSRF`；同 IP 15 分钟 5 次失败（全站 20 次）→ 429 + `Retry-After`。我们现在是 `SGLINK_ADMIN_TOKEN` Bearer、页面不保存 token、刷新要重输。
> 5. **建议默认**：管理台与 Web 都**继续无构建原生 JS**（借鉴结构与样式，不引入 React/Vue/构建链）；管理台把 `ADMIN_HTML` 拆成 `web/admin/{index.html,admin.css,admin.js}` 用 `include_str!` 内嵌，按 crossdesk 的 7 页信息架构做，登录改账号密码 + Cookie 会话（保留 Bearer token 给脚本）。Web 客户端保留现有 `/ws` + L2/L3/L4 + WebCodecs 协议，只重排「连接页 / 全屏会话 / 浮动控制面板」，**不照抄我们协议没有的密码、TURN 浏览器凭据、音频等**——列为 P2 并标明依赖。
>
> 证据采集时间：2026-12-28 20:39–20:55（Asia/Shanghai）。线上管理台 `https://192.168.1.238:9090/admin/*`（`curl -k` + 管理账号登录；浏览器截图在正文末尾）；线上 Web 客户端 `http://127.0.0.1:8080/`（即 `apps/web/` 的 crossdesk 静态副本）。参考源码在 `desk-gitea-demo/crossdesk/`（**被 `.gitignore` 忽略，不在本仓库版本库内**，本文只用行内代码写路径）。

## 1. 两个参考对象与快照差异

| 对象 | 线上（用户指定） | 源码（本机参考） | 差异提示 |
|---|---|---|---|
| crossdesk 管理台 | `https://192.168.1.238:9090/admin/overview`，标题 `SgLink Admin`，页面实际是中文「SgLink 服务端管理」，版本串 `611c669-dirty`，`admin.js` 102,234 B / 1,963 行，只有 `admin.css`（42,971 B） | `desk-gitea-demo/crossdesk/crossdesk-server/src/admin/web/`：`index.html` 55,003 B / 731 行、`admin.js` 148,190 B / 2,673 行、`admin.css` 48,713 B / 648 行、`admin-theme.css` 39,597 B / 1,000 行、`crossdesk-logo.png` 7,725 B | **线上是较早的一版**：没有 `admin-theme.css`、导航图标、连接质量、ICE/TURN 编辑、`/api/admin/settings`、关于页「版本升级」（i18n 与 7 页它都有）。本文「线上」= 截图与 curl 实测；「源码」= 更新设计参考；**v1 设计以线上看到的信息架构为骨架，功能以源码较新者为准**（我会标注「源码新增」） |
| crossdesk Web 客户端 | `http://127.0.0.1:8080/`，标题 `CrossDesk Web Client - 浏览器远程桌面客户端`，`index.html` 30,193 B。线上容器 = `python3 -m http.server 8080 --directory /web`，只读挂载 `apps/web/`（**该目录是未跟踪的临时副本**，不在 `dsh-1.0` 提交里） | `desk-gitea-demo/crossdesk/crossdesk-web-client/`：`index.html` 445 行、`styles.css` 1,125 行、`file_manager.css` 144 行；`web_client.js` 2,041 行，`control.js` 1,953 行等，合计 **7,074 行 JS**（`wc -l *.js`，不含 `vendor/`）；版本串 `2026.12.15.2` | 我 diff 过 `apps/web/{index.html,web_client.js,styles.css}` 与源码：**逐字节一致**。所以 Web 端线上 = 源码，没有版本差异 |

> 说明：`apps/web/` 是 lead 刚放进去的 crossdesk 静态副本（`git status` 显示 `?? apps/web/`），本文不改它；我们自己的 Web 客户端仍在 `apps/web-v7/`（9589）。

## 2. 技术 / 框架清单（带证据）

### 2.1 管理台：原生 HTML + CSS + JS，服务端返回静态模板

| 维度 | 结论 | 证据 |
|---|---|---|
| 前端框架 | **无**（无 React/Vue/Preact/Svelte/Alpine/jQuery/htmx） | 对 `admin.js` / `index.html` / `admin.css` / `admin-theme.css` grep react / vue / jquery / chart.js / echarts / d3 / bootstrap / tailwind / alpine / htmx / fontawesome / material-icons / lucide / preact / svelte → 0 命中；`src/admin/web/` 下无 `package.json` / 构建配置 |
| 构建工具 | **无**。服务端直接读 `src/admin/web/` 下文件（容器内 `/crossdesk-server/admin`），`index.html` 里的 `{{SERVER_VERSION}}` 由服务端替换 | `admin_controller.cpp` 的 `kAdminAssetPrefix = "/admin/assets/"`（L33）、文件白名单含 `index.html, admin.css, admin-theme.css, admin.js`（L241）；`index.html` 的 `<link … ?v={{SERVER_VERSION}}>`、`<script defer … ?v={{SERVER_VERSION}}>` |
| JS 文件 | 1 个：`<script defer src="/admin/assets/admin.js?v=…">` | `index.html` 末尾 |
| CSS | 2 个：`admin.css`（布局/行为）→ `admin-theme.css`（**仅视觉层重绘**，源码新版；文件头注释："Loaded after admin.css so it only overrides the visual layer; layout and behaviour remain in admin.css / admin.js"）。线上只有 `admin.css` | `admin.css` 648 行；`admin-theme.css` 1,000 行、29 个 CSS 变量；线上 `admin-theme.css` 返回 404 |
| 图标 | **内联 SVG**（`<svg class="nav-icon" viewBox="0 0 24 24" …><path …/></svg>`）；logo 是 PNG（`/admin/assets/crossdesk-logo.png`，7,725 B）。**无图标字体** | `index.html` L41–74 导航 SVG；filters 搜索图标等 |
| 字体 | 系统字体栈：`"Avenir Next", -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans CJK SC", …`（`admin-theme.css` `:root`）；无 web font / 无外部请求 | `admin-theme.css` 开头 |
| 主题 | **只有一套浅色**；`<meta name="color-scheme" content="light">`；没有暗色主题切换，没有主题开关。线上：深海军蓝侧栏（196px）+ 浅灰画布 + 白卡片；源码新版 `admin-theme.css`：全浅色（白 header、白 `page-nav`） | `index.html` head；`admin.css` `:root { color-scheme: light; ... }`；grep `prefers-color-scheme` 在 admin 样式 → 0；线上截图 91–97 |
| 布局 | 桌面：左侧 sticky 导航（源码新版 `body:has(> .page-nav…) { grid-template-columns: 176px minmax(0,1fr) }`）；窄屏：顶部横向滚动导航（`@media (max-width: 900px)` 附近），卡片变单列，触控目标 ≥44px | `admin.css` 的 `page-nav` 段（L450–463 等）；断点：380 / 560 / 600 / 700 / 800 / 900 / 1050 / 1199 / 1200，另有 `prefers-reduced-motion`、`forced-colors` |
| 页面渲染 | **SSR 式静态 shell + 客户端 DOM 拼装**：`index.html` 一次铺出 7 个 `<section data-page="…">` 全部隐藏；`admin.js` 依 `location.pathname` 显示当前页；表格/列表用 `document.createElement` + `textContent` + `<template>.content.cloneNode()` 组装，`innerHTML` **0 次**。7 页是普通 `<a href="/admin/…">`，**直接访问/刷新/前进后退都整页加载**（不是 SPA router），`settings` 内部 tab 用 `history.replaceState` 写 hash | `index.html` 各 `data-page` section；`admin.js` 中 `appendText()`（L659 附近）、`row = document.createElement('tr')`、登录模板 `document.getElementById('login-template').content.cloneNode(true)`；`grep -c innerHTML admin.js` → 0 |
| 数据获取 | `fetch('/api/admin/…', {credentials:'same-origin', cache:'no-store', signal: AbortSignal.timeout(12000)})`，`fetch(` 16 处 | `admin.js` |
| i18n | 内置中/英切换：`admin.js` 顶部 `const chinese = { … }` 词典（英文是 HTML 默认文案），`data-i18n` / `data-i18n-placeholder` / `data-i18n-title` 翻译；`<select id="language">` 切换并写 `localStorage`。**不是 i18next 等库** | `admin.js` L1 起 `const chinese`；`index.html` 的 `data-i18n`；`admin.js` L304、350 的 `languageStorageKey` |
| 自动刷新 | 仅在「设置 → 管理偏好」开启；间隔 5/10/15/30/60s；`localStorage` 保存、跨标签页同步；页面不可见时暂停；默认手动刷新。线上实测：`admin.js` 里 localStorage key `refreshStorageKey`，overview/resources 页各自 `refresh-status` 文案 | `admin.js` L446、L497 附近；`docs/ADMIN.md`「刷新与登录」 |
| 时间显示 | 时长每秒更新（`data-duration` + `setInterval(…,1000)`，仅 overview）；`formatDuration` 支持 d/h/m/s；日活按北京时间（UTC+8）00:00 分日 | `admin.js` `formatDuration`、`updateLiveDurations` |

### 2.2 管理台登录、会话、CSRF（这是和我们差最多的地方）

- **账号密码来自环境变量**：`.env` 同时设置 `ADMIN_USERNAME` 和 `ADMIN_PASSWORD` 才启用；缺一个不启用（`docs/ADMIN.md` §后台管理）。登录接口 `POST /api/admin/login`，JSON `{username,password}`；成功返回 200 并 `Set-Cookie`。
- **Cookie 会话**：`cd_admin_session=<token>`，属性 `HttpOnly; Secure; SameSite=Strict; Path=/`（`admin_auth.cpp` L149–156）；服务端 `AdminAuth` 用 `std::unordered_map<token, {expires, csrf}>` **保存在内存**，默认 TTL 8h，可在设置里改 1–168h，**服务重启即失效**。退出 `POST /api/admin/logout` 清 Cookie。
- **CSRF**：`GET /api/admin/data-session` 返回当前会话的 `csrf_token`；所有 JSON 写操作（capacity / settings / risk / announcements / device-data 等）要求 `Content-Type: application/json` + 请求头 `X-CrossDesk-CSRF`，服务端 `ValidateCsrf` 校验；无效 403 `invalid_csrf`。前端每次写之前先取 token（`admin.js` L1270、1764、1941 等）。
- **登录限速**：同一来源 IP 15 分钟内 5 次失败、或全部来源合计 20 次失败 → 冷却 15 分钟；期间返回 `429 too_many_login_attempts` + `Retry-After` + `retry_after`；来源取 TCP 对端 IP（不信 `X-Forwarded-For`）；成功登录不清失败计数（`docs/ADMIN.md`「刷新与登录」；`admin_controller.cpp` L675–713）。
- **未登录行为**：页面 HTML 公开（不含数据）；`admin.js` 初始化时先 `fetch('/api/admin/stats' 或 '/api/admin/resources'`，401 → `showLogin('')`；成功后从原 URL 继续。`/admin` 默认 = overview；每个 `/admin/<page>` 都返回同一份 HTML。
- **安全头（线上实测）**：`Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`；`Referrer-Policy: no-referrer`；`X-Content-Type-Options: nosniff`（线上 `curl -k -D -` 响应头；源码 asset 处理同）。**没有内联脚本/样式、没有 CDN**。
- **独立管理端口**：支持 `CROSSDESK_ADMIN_PORT` / `CROSSDESK_ADMIN_BIND`（默认 `127.0.0.1` 等），共用 TLS 证书；独立端口只服务管理页面/资源/API，原信令端口对 `/admin*` 返回 404（`docs/ADMIN.md`「独立管理端口」）。我们目前 9588 与 9585 在同一个 `--role all` 进程，无独立端口能力。
- 参考实现里还有 `POST /api/admin/update`（检查/安装服务端更新，需要管理员密码复核）和 `/api/admin/settings` 运行时配置 —— **线上旧版没有**（curl `/api/admin/settings` → 404）。

### 2.3 Web 客户端：原生 JS + WebRTC（`webrtc-adapter` 是唯一第三方）

| 维度 | 结论 | 证据 |
|---|---|---|
| 框架 / 依赖 | **无框架、无构建、无 npm**。`index.html` 里逐个 `<script src="…?v=2026.12.15.2">` 引入 12 个文件（`sponsors.js`、`vendor/adapter-9.0.1.min.js`、`control.js`、`turn_credentials.js`、`file_download.js`、`file_browser.js`、`file_transfer.js`、`file_manager.js`、`clipboard.js`、`display_resolutions.js`、`web_client.js`、`session_controls.js`）；全局 IIFE 共享（如 `window.CrossDeskControl` / `window.CrossDeskTurnCredentials` / `window.CrossDeskFiles`） | `index.html` L434–443；`ls` 无 `package.json`、`*.config.*`；`scripts/set-version.js` 只负责写版本查询串 |
| 唯一第三方 | `vendor/adapter-9.0.1.min.js`（webrtc-adapter 9.0.1，62,678 B），本地优先、失败回退固定版本 jsdelivr CDN（`onerror` 内联）；**只有它可能联网** | `index.html` L87–91；`vendor/README.md` |
| 代码规模 | `index.html` 445 行；`styles.css` 1,125 行 + `file_manager.css` 144 行；JS 7,074 行（不含 vendor）。最大的两个：`web_client.js` 2,041 行（信令/WebRTC/媒体/QoS/设置），`control.js` 1,953 行（键鼠/触控/虚拟鼠标/指针锁） | `wc -l` |
| 渲染 | **静态 HTML 全量铺好**（连接 overlay、`<video>`、`<audio>`、浮动会话面板、虚拟键盘、虚拟鼠标都在 DOM 里），JS 只切 `hidden`/`display` / class / textContent；`innerHTML` 仅 4 处（display select 重置占位 ×2、`file_manager.js` 对话框壳/图标 ×2），其余 `createElement` / `textContent` | `index.html`；`grep -c innerHTML *.js`：`web_client.js:2`、`file_manager.js:2`，其余 0 |
| 主题 | 单浅色主题（浅蓝底 + 白卡片）；`@media (prefers-color-scheme: dark)` 只改虚拟鼠标的 CSS 变量，**不是整站暗色主题** | `styles.css` L762–770 |
| 响应式 | 断点 480 / 760 / 768 / 1024；移动端专门有虚拟鼠标、虚拟键盘、触控手势、safe-area 适配；`viewport … maximum-scale=1.0, user-scalable=no` | `styles.css` `@media` 行；`index.html` head |
| PWA / SEO | `manifest.json` + apple-touch-icon/theme-color；canonical `https://web.crossdesk.cn/`；OG/Twitter/JSON-LD；`robots.txt`、`sitemap.xml`；**这些是官网营销外壳**（下载、自托管指南、赞助商、MCP 文案） | `index.html` L43–84、connection-resources/sponsors 区块 |
| 脚本加载方式 | 无 `type="module"`；按顺序全局脚本；版本查询串由 `scripts/set-version.js` 统一改（`WEB_CLIENT_VERSION = "2026.12.15.2"`） | `web_client.js` 第 1 行；`scripts/set-version.js` |
| 配置覆盖 | `window.CROSSDESK_CONFIG` 可在加载前覆盖 `signalingUrl` / `iceServers` 等；默认 `signalingUrl: "wss://api.crossdesk.cn:9099"`，STUN `stun:api.crossdesk.cn:3478`；心跳 3s / 超时 10s / 重连 8 次 | `web_client.js` L36–54 的 `DEFAULT_CONFIG` 和 `const CONFIG = Object.assign(…)` |

### 2.4 Web 客户端的传输栈与连接流程

- **信令 = WSS**（WebSocket 文本 JSON）。`login` 以临时的 `user_id: "web"` 登录（`ice_config_version:1 / session_resume_version:1 / heartbeat_version:1 / heartbeat_profile:"web" / join_delivery_version:1`）；收到 `login` 回 `user_id` 后置 `isLoggedIn`。心跳 3s `ping`/`pong`，另有 `verification_timer` 15s。断线重连（指数退避到 30s，最多 8 次）。
- **连接 = 填「远程设备 ID + 6 位密码」→ `join_transmission`**：`transmission_id: "<id>@<password>"`（`request_id` 对应 `connectionSession.id`），服务端可能回 `join_delivery`（"checking"/对端已收到）；失败 `user_join_transmission.status="failed"` 并映射中文错误（REMOTE_UNRESPONSIVE / No such transmission id / Incorrect password / …）。
- **WebRTC：浏览器只做 answerer**。被控端收到 join 后发 `offer`（SDP 由信令转发）；浏览器 `handleOffer` → `RTCPeerConnection`（`iceServers` 取 `offer.ice` 配置，失败回退本地 STUN）→ `setRemoteDescription` → `createAnswer` → 发 `answer`；候选用 `new_candidate_mid` trickle（附带 `ufrag`，有 30s TTL / 最多 256 条 pending 候选的防跨代逻辑）。`messages`: `offer` / `answer` / `new_candidate_mid` / `session_ticket` / `join_delivery` / `session_report` / `web_qos` 等（`handleSignalingMessage` 的 switch 与 `sendSignaling` 调用）。
- **中继是「被控端 TURN」**：`turn_credentials.js` 的 `parseIceConfiguration` **只接受 `stun:`，显式跳过 `turns?:` / `turn:`**；`getIceServers()` 同样只过滤 `stun:`。注释写 "Only the host gathers relay candidates"——也就是 TURN/relay candidate 由被控端申请与收集，浏览器不需要 TURN 凭据。**这与我们让浏览器作为 offerer、自己用 `/api/turn-credentials` 走 L4 relay-only 是相反的架构方向**。
- **媒体与数据通道都由被控端创建，浏览器 `ondatachannel` 接收**：
  - 媒体：多个 `video` track（track index 当 display_id 0,1,…，`<video>` 显示）+ `audio` track（`<audio>` 播放）；`ontrack` 里设置 `receiver.jitterBufferTarget = 20`；首帧解码后隐藏「连接中」。
  - DataChannel 标签：`ping-pong`、`data-stream`（控制，`ControlType`：mouse=0 / keyboard=1 / audio_capture=2 / host_infomation=3 / display_id=4；`type:11` video_settings、`type:15` display_resolution）、`crossdesk-input-v1`（鼠标移动）、`crossdesk-qos-v1`（QoS 采样）、`web-clipboard`（剪贴板）、`file` / `file_feedback`（文件，`protocol: crossdesk-file-v1`）。
- **输入协议**：DataChannel 发 JSON；鼠标/键盘/滚轮/文本；相对 vs 绝对鼠标模式存 `localStorage("crossdesk.mouseMode")`；虚拟鼠标、指针锁、固定指针、翻转滚轮、移动端 tap / 长按 / 双指缩放等都在 `control.js`。
- **我们的 Web（web-v7）完全不同**：浏览器 `/ws` 注册后被当作 offerer 发 `rtc_offer`（非 trickle SDP），DataChannel 标签 `sglink`；L3 走自研 `/mxpyrd`（默认）或 `/relay`；视频走 WebCodecs H.264 → `<canvas>`，不是 WebRTC 媒体轨。详见 §4。

### 2.5 管理台 API 一览（源码；线上旧版少 `settings` 一族）

| 方法与路径 | 用途 | 登录/CSRF |
|---|---|---|
| `POST /api/admin/login` | 账号密码登录；成功 Set-Cookie | 无（本身）；限速 |
| `POST /api/admin/logout` | 退出，清 Cookie | Cookie |
| `GET /api/admin/overview?device_limit&device_offset&device_filter&device_kind&device_platform&device_version&device_sort&device_order&device_search&session_limit&session_offset&session_search` | overview 一次拿 stats + 设备分页 + 会话分页 + 过滤项 + 计数 | Cookie |
| `GET /api/admin/stats` | 轻量统计（各类型在线数、今日/昨日日活、活动连接、资源子集、版本） | Cookie |
| `GET /api/admin/resources` | 主机/进程资源采样 | Cookie |
| `GET/POST /api/admin/capacity` | 查看/修改连接上限（`limit_source`、`configured_limit`、`limit_ceiling`…） | Cookie；POST + CSRF |
| `GET /api/admin/settings`、`POST /api/admin/settings`、`POST /api/admin/settings/retention-preview` | 运行时配置组（admission/authentication/ice/risk/retention/announcements/session）与保存；缩短离线保留天数前预览 | Cookie；写 + CSRF（带 `expected` revision 乐观锁） |
| `GET/POST /api/admin/risk` | 风控列表（search/scope/kind/offset）/ 添加限制 / 清除 | Cookie；POST + CSRF |
| `GET/POST /api/admin/announcements`（源码还支持增删改/发布） | 公告列表/新建/编辑/发布/草稿/删除 | Cookie；POST + CSRF |
| `GET /api/admin/data-session` | 拿当前会话 `csrf_token`（名字带 data 但其实是全站 CSRF） | Cookie |
| `POST /api/admin/device-data/{query,export,cleanup}` | 设备数据查询 / JSON 导出 / 清理（清理历史 / 历史+身份） | Cookie + CSRF + 再次输入管理员密码 |
| `POST /api/admin/sessions/{id}/disconnect` | 断开某个远控会话（设备保持在线） | Cookie |
| `POST /api/admin/update`（源码新增） | 检查/安装服务端更新 | Cookie + CSRF + 管理员密码 |
| 静态 `/admin`, `/admin/{overview,resources,data,risk,announcements,settings,about}`, `/admin/assets/*` | 同一份 HTML / 资源 | 页面公开，数据要登录 |

## 3. 页面与功能清单（crossdesk）

### 3.1 管理台总壳

- 顶栏（线上截图）：SgLink logo + `SgLink / 服务端管理` + 版本串；左侧导航 7 项；顶部「语言」下拉 + 退出登录；页面标题。线上是深色侧栏；源码新版改成了浅色主题 + inline SVG 图标 + 分组（Monitoring / Management / System）。
- 导航：运行概览 `/admin/overview`、服务器资源 `/admin/resources`、数据管理 `/admin/data`、风控管理 `/admin/risk`、公告管理 `/admin/announcements`、设置 `/admin/settings`、关于 `/admin/about`；`/admin` = overview。
- 每页头部：「手动刷新 / 最近刷新：HH:MM:SS / 刷新按钮」；overview 另有「统计口径」`<details>`；数据/设置等长页面是白卡片分区。
- 公共交互：`prefers-reduced-motion` 关闭动画、skip-link、焦点可见、`role=status/alert` 提示、`aria-busy` 刷新态、空状态文案、分页（10/50/100/200，默认 50；data 公告默认 20、risk 每页 50）。
- 说明：**没有全局搜索、没有通知铃铛、没有暗色主题、没有移动端专用组件库**；移动端就是把导航横滚 + 表格/卡片自适应。

### 3.2 运行概览（overview）

截图 91；源码 `index.html` 的 `#overview` 段 + `admin.js` 的 `refreshLists` / `loadLists` / `applyStats` / `renderDevices` / `renderSessions`。

| 区块 | 内容 |
|---|---|
| 顶部「客户端概览」 | 5 张指标卡：**电脑客户端 / 移动客户端 / 网页客户端 / CLI 客户端**（每卡 = 当前在线 + 今日日活 + 昨日日活）＋ **活动会话**（当前远控连接数 + 「恢复中」chip）。标题旁「北京时间 · 每日 00:00 划分」，右下「统计口径」折叠说明。日活口径：成功加入远控会话的控制端才计；PC/移动按设备日去重，Web/CLI 按临时 ID 日去重；跨天计入新一天；今日/昨日保留；首次采集当天为部分数据（`daily_coverage` 提示）。线上旧版已有这 5 张卡，但没有「连接质量」区块。 |
| 连接质量（**源码新增**） | 分段切换「今日 / 昨日 / 近 7 天」；4 个比例：**曾经直连率 / 首次直连率 / 中继转直连率 / 线路上报覆盖率**；一条 CSS 三色比例条（直连 / 仅中继 / 未上报）；计数：新加入连接、用过直连、仅中继、未上报。没有折线图。来源：`stats.connection_stats.{today,yesterday,last_7_days}`（`total/initial_direct/initial_relay/relay_to_direct/partial`）；服务端每 5 分钟批量落 SQLite（90 天）。 |
| 设备在线状态（Client Presence） | 顶部 4 个分段：在线 / 被控中 / 离线 / 全部（带计数）；搜索设备 ID；类型（PC / 移动 / Web / CLI）、平台、版本（选项来自当前类型的全部已上报记录）、排序字段（状态 / 最近活动 / 本次在线 / 当前在线 / 设备 ID）+ 升降序；表格列：客户端（ID + 平台/版本徽标）、状态、连接类型（直连/中继/未上报）、本次在线、最近活动、详情（展开显示版本、平台、在线/远控时长、远控对端）。分页 10/50/100/200。手机端把平台/版本/排序收进「筛选」按钮。 |
| 活动会话 | 搜索（会话或设备 ID）；列表按「控制端 → 被控设备」展示；同一被控设备可挂多个控制端；显示直连/中继/线路未上报、「恢复中」数量；「断开该会话所有控制端」按钮（二次确认，设备保持在线）；分页 10/50/100/200。 |
| 刷新 | 默认手动；自动刷新在设置里开（5/10/15/30/60s），仅页面可见时；在线时长每秒刷新；错误用红色 `refresh-error`。 |

**折线/柱状图结论**：没有。`grep 'canvas\|chart\|sparkline'` 在 `admin.js` 无命中；`admin.css` 无 `canvas`。只有纯 CSS 的 `.meter`（资源页进度条）、`.quality-bar`（三色比例条）、`.badge`、`.segments`。要做「7 天趋势」需新增数据 + 纯 SVG 自绘（不是本版必须）。

### 3.3 服务器资源（resources）

截图 92；`#resources-page`。

| 卡片 | 指标 |
|---|---|
| CPU | 整机 CPU `%`（`/proc/stat` 采样）；信令进程 CPU（单核 = 100%）；meter 条 |
| 内存 | 主机可用 / 总量（GiB）；信令进程 RSS（MiB）；meter |
| 网络 | 入站 Mbps、出站 Mbps；默认 IPv4 网卡名（如 `eth0`）；meter 为空态样式 `meter-empty` |
| 信令容量 | 当前连接 / 生效上限；打开的文件描述符 / 上限；meter |
| 说明 | 新打开页面/平台不支持显示 `—`；速率需两次采样；仅认证接口返回这些数据；设置页还可改连接上限并显示来源（后台覆盖 / 环境变量 / 内置默认）与 fd 预算造成的上限。 |

字段（线上 `/api/admin/resources` 实测）：`configured_limit, connection_limit, connections, environment_limit, fd_limit, fd_open, interface, limit_ceiling, limit_overridden, memory_available_bytes, memory_total_bytes, process_rss_bytes, sampled_at`。`/api/admin/stats` 里还带 `resources` 子集、`online_*_client_count`、`daily_active_controllers`、`active_connection_count`、`recovering_connection_count`、`online_duration_seconds`、`server_version`、`session_resume_version`。

### 3.4 数据管理（data）

截图 93；`#data-page`。这是 **隐私请求/设备数据请求** 工具，不是普通的用户 CRUD 列表。

- 「设备数据请求」卡：输入 **设备 ID**（不含控制端 `C-` 前缀）+ **请求编号**（不透明 case reference，仅字母数字 `-_`，最长 64；页面提示不要填姓名/邮箱/密码）→「查询数据」→ 结果：摘要（是否存在、状态、版本/平台、历史关联数、今日/昨日日活、活动/恢复中会话数）+ 在线状态表；导出/清理 **需要再次输入管理员密码**，还要勾选「已人工核验申请人权限与范围」。
- 「导出摘要（JSON）」：下载到管理员浏览器，不返回密码/哈希/其他设备标识；导出不含日志/备份。
- 「清理」：范围二选一「仅历史数据（保留设备身份）」/「历史数据及设备身份」；需要再次输入设备 ID 确认；离线且无活动/恢复会话才允许（否则 409 `device_busy`）；并发变化 409 `stale_preview`；会写审计（不存目标 ID / IP / 密码 / 快照）。
- 页面下方的运行时设置组：日志/审计保留天数、离线设备保留天数、检查间隔（`retention`）；缩短离线期限前会 preview 当前符合清理条件的设备身份数并二次确认。
- 对应接口：`GET /api/admin/data-session`、`POST /api/admin/device-data/{query|export|cleanup}`，以及 `GET/POST /api/admin/settings*` 的 retention 组。

### 3.5 风控管理（risk）

截图 94；`#risk-page`。

- 3 张汇总卡：匹配记录 / 正在限制 / 手动规则。
- 「添加限制」表单：类型（**控制端 ID** / **来源 IP**）→ 对象 → 时长（1 分钟 / 15 分钟 / 1 小时 / 4 小时 / 24 小时 / 7 天 / 30 天）→ 备注（可选）→ 添加限制。来源 IP 限制该 IP 的全部密码认证；控制端 ID 限制该已绑定 B 发起的密码查询/连接；已绑定设备的签名登录、有效旧重连凭据、已有会话、管理员登录不受影响。
- 列表：搜索（控制端 / 目标 / IP）、筛选（全部类型 / 控制端 / 来源 IP / 来源→目标；全部记录 / 手动规则 / 自动记录）、表格目标 / 状态 / 失败次数·阈值 / 剩余等待 / 备注 / 操作；分页 50；5 秒自动刷新。
- 运行时设置组：自动密码风控（来源阈值、来源→目标阈值各 1–1000；初始/最长冷却 1–86400 秒）。**自动计数在进程内，重启清空；手动规则持久化**。
- 接口：`GET/POST /api/admin/risk`（POST `{action:"restrict"|"clear", scope:"controller"|"ip"|"pair", target, duration_seconds?, reason?}`）。

### 3.6 公告管理（announcements）

截图 95；`#announcements` section（源码是 `data-page="announcements"`，没有 id 的 section）。

- 左：公告列表（分页 20、上一页/下一页/刷新、空态「暂无公告」）；右：编辑器（标题 ≤240 字节、纯文本正文 ≤8000 字节；「发布公告」/「保存草稿」/ 选中后「删除公告」）。
- 语义：发布后下发到所有客户端；修改或重新发布后客户端重新显示为未读；`stale_announcement` 乐观锁（选中项 revision）。
- 运行时设置组：公告推送间隔（两次发送之间的 ms）。
- 接口：`GET/POST /api/admin/announcements`；公开侧（客户端）拉取/推送逻辑在 crossdesk 客户端，管理台不负责展示端。

### 3.7 设置（settings）

截图 96（线上旧版：只有刷新偏好、连接上限、只读高级接入参数）；源码新版分 3 个 tab：

| tab | 内容 |
|---|---|
| Access & auth | 连接上限（生效值/来源/启动默认/允许最大值，填写整数 → 应用 / 恢复启动默认；若低于当前连接数会二次确认；fd 预算不足时只读说明）；运行时组「握手接入限额」（全局并发、单 IP 并发、单 IP 每分钟握手、单 IP 阈值生效说明）与「认证队列」（总容量、单来源容量、单来源每分钟、新请求超时；工作线程数由启动参数控制）；「后台登录会话」有效期 1–168h（下次登录生效） |
| ICE / TURN | 按服务器组列出当前生效 STUN/TURN 地址与来源；「编辑地址」→ 可增删组、协议（STUN/TURN）、主机/IP、端口、(UDP/TCP 复选)、警告、部署侧默认地址折叠；同一 TURN 主机端口可同时 UDP+TCP；同组 TURN 地址须同密钥；保存后生效列表显示；**后台覆盖** vs 启动默认 |
| Admin preferences | 自动刷新（浏览器本地）+ 刷新间隔 5/10/15/30/60s；管理会话 TTL（也是运行时组，见上） |

所有运行时表单：显示生效值与来源（后台覆盖 / 环境变量 / 内置默认）、只提交修改的字段、`expected` revision 乐观锁（并发编辑提示重新加载）、恢复启动默认；失败提示 `stale_settings` / `invalid_settings` / `invalid_cooldown` / `invalid_ice`。设置项读取 `GET /api/admin/settings` 返回的 group/fields 结构由前端动态渲染。

### 3.8 关于（about）

截图 97（线上）：产品卡「SgLink Server」+ 描述「为 SgLink 提供设备注册、在线状态和远程会话服务」+ 版本 `611c669-dirty` + 开源许可证 `LGPL-3.0`（**线上写的是 crossdesk 项目的 LGPL-3.0，不是我们仓库的 AGPL-3.0-or-later；我们做「关于」时用自己仓库的许可**）；项目资源卡：源代码 / 使用文档 / 问题反馈 / 桌面客户端 / 网页客户端（外链）。源码新版还有「Server update」区：检查更新 / 输入管理员密码 / 安装更新 / Update setup 指南（我们**没有**更新器；v1 建议只显示版本与链接，不做 `update` 端点）。

### 3.9 Web 客户端页面、会话与功能

截图 98（连接页）。`index.html` 的结构：

1. **连接 overlay（未连接）**：两栏布局
   - 左：大标题「面向未来的远程桌面。」+ 介绍（免费开源 / MCP 用自然语言操作）+ 资源链接按钮（下载 CrossDesk / 打开 Web 客户端 / 查看源代码 / 自托管指南 / 赞助支持）+ 特别赞助（华龙算力、真API）。
   - 右：连接卡：状态 LED（连接中）、`远程设备 ID` 输入、`密码`（6 位）、连接按钮（输入合法前 disabled）、重连服务器/断开按钮（按状态显隐）、`version 2026.12.15.2`。
2. **媒体层（已连接）**：全窗口 `#media` → `#video-container` → `<video id="video" muted playsinline>` + `<audio id="audio" autoplay>`；connecting overlay（spinner + 文案 + 「重新连接」）；`connected-overlay`（光标定位器、`session-menu-shield`、虚拟鼠标、折叠条、浮动控制面板）。
3. **浮动控制面板**（`#connected-panel`，`role=dialog`）：
   - 主网格（`.session-grid` tiles，每个约 44px+ 的触控块，带内联 SVG）：**仅观看**（aria-pressed，切换）、**键盘**（弹虚拟键盘）、**虚拟鼠标**、**固定指针**、**翻转滚轮方向**、**鼠标模式**（相对/绝对）、**显示器**、**画面设置**、**声音**（静音/取消静音）、**网络状态**、**文件传输**、**剪贴板**。
   - 子页：`display`（当前显示器 select + 被控端分辨率 select）、`video`（画面质量 低/中/高；帧率上限 30/60/120/144（后两个按支持情况显隐）；画面偏好 帧率优先/画质优先/平衡；重试；反馈）、`network`（分辨率 / 帧率 / 视频接收速率 / 丢包率 / 往返延迟 / 画面缓冲 / 解码耗时 / 连接方式）、`files`（选择文件并发送、多条记录、空态、存储说明「边传输边保存到浏览器下载目录」）、`clipboard`（自动同步开关 + 权限说明 + 手动发送本地/复制远端文本 textarea，仅纯文本 ≤128KiB，断开清除）、`disconnect`（确认）。
   - 菜单头：返回、标题「远程控制」、连接质量 `#connection-quality`、状态 LED、关闭；折叠时显示 `#panel-collapsed-bar` 小圆按钮。
4. **虚拟键盘**（`#virtual-keyboard`，4 行 + 功能键，`data-keycode` 映射 Android keycode，可拖拽/关闭）；**虚拟鼠标**（`#virtual-mouse` 浮动：移动手柄、左键、滚轮/中键、右键）。
5. 移动端：`viewport` 禁缩放；触控手势（tap / 双击 / 长按 / 双指缩放/滚动）、safe-area、`visualViewport` 重排；桌面 pointer-lock 等。

**连接流程（按源码）**

```
页面加载
  └─ connectSignaling(false)：WebSocket → CONFIG.signalingUrl（默认 wss://api.crossdesk.cn:9099）
       └─ 发送 {type:"login", user_id:"web", ice_config_version:1, session_resume_version:1,
               heartbeat_version:1, heartbeat_profile:"web", join_delivery_version:1}
            ← {type:"login", user_id:"<临时id>", heartbeat_seconds:20…}，置 isLoggedIn
            ← ping/pong 心跳（3s/10s）＋ 重连
用户填「设备 ID + 6 位密码」→ 连接
  └─ {type:"join_transmission", transmission_id:"<id>@<pwd>", request_id}
       ← join_delivery（检查中/对端已收到）→ user_join_transmission（failed → 中文错误）
被控端（host）发起 WebRTC 会话
  ← {type:"offer", sdp, ice?, route_generation?}
       └─ handleOffer → RTCPeerConnection（iceServers 只取 STUN）→ setRemoteDescription
         → createAnswer → {type:"answer", sdp, …}；候选 new_candidate_mid（trickle）
       ← ontrack（多个 video track = 多显示器；audio track）
       ← ondatachannel（crossdesk-input-v1 / ping-pong / data-stream / crossdesk-qos-v1 /
          web-clipboard / file / file_feedback）
  → session_report {alive, route, route_generation}；web_qos / web_qos_hello 上报采样
```

**功能清单（管理台之外）**

- 画面：多显示器（多个 video track，可下拉切 display-id）、首帧后显示、jitterBufferTarget=20、连接中/重连/失败提示、连接质量显示。
- 输入：绝对/相对鼠标、指针锁、虚拟鼠标/固定指针/翻转滚轮、键盘（物理 + 虚拟键盘）、触控（tap / 拖拽 / 双指缩放/滚动等）、文本输入；仅观看模式（`control.viewOnly`，会禁用 files/clipboard 页面）。
- 画面设置：质量 3 档、帧率（30/60/120/144 可选）、偏好 3 档、被控端分辨率、显示器切换（通过 control 通道的 `type:11` / `type:15` 请求被控端）。
- 音频：`<audio>` 轨道 + 静音切换（是否有音频源取决于被控端）。
- 剪贴板：自动同步开关 + 手动双向传递（纯文本 ≤128KiB；需剪贴板权限；断开清除）。
- 文件：选择多文件发送、接收/反馈/取消/重试、边传边保存（`file_transfer.js`：`MAX_ITEMS = 4096`、接收队列 8MiB）；另有远端文件管理器 `file_manager.js`（目录浏览/弹窗）。
- 其他：断线重连/心跳校验、重连服务器、QoS/网络状态、仅观看、断开二次确认、版本显示、PWA/移动端适配。
- **crossdesk Web 没有**：账号登录、我的设备列表、屏幕墙、IP 直连输入、独立设置页、L3 自研中继、浏览器 WebCodecs 解码、浏览器侧 TURN 凭据（TURN 由 host 采集）、全屏 API（只有 X5 的 `x5-video-player-fullscreen` 属性）、管理入口。

## 4. 我方现状与差距

### 4.1 服务端管理台（9588）

现有实现：[pages.rs](../../packages/domain/sglink-server/src/pages.rs)（387 行，`ADMIN_HTML` 在 L29 起，**一整段内联 `const &str`**；`PAGE_CSP` L287；`admin_router` L297；`web_router` L311）＋ [admin.rs](../../packages/domain/sglink-server/src/admin/mod.rs)（153 行）。

| 项 | 现状 |
|---|---|
| 页面 | 1 个（`/` 和 `/admin` 都返回同一页）；无导航、无子页；深色 `color-scheme: dark`，单页：标题「SgLink 管理台」→ token 输入 + 连接/刷新 → 4 个指标卡（用户数、设备数、在线设备数、活跃会话）→ 用户表（6 列）→ 设备表（7 列）→ footer |
| 技术 | 内联 `<style>` + 内联 `<script>`（IIFE，ES5 风格 `var`）；`fetch` + `Authorization: Bearer` + `X-Admin-Token` 两种；CSP `script-src 'unsafe-inline'; style-src 'unsafe-inline'`；**无外部资源** |
| 登录 | `SGLINK_ADMIN_TOKEN`；页面输入 → 内存变量（**不落 localStorage/Cookie**；刷新后要重输）；每个 `/api/admin/*` 走 `check_admin`（常量时间比较）；未配置 → 503 `admin_disabled`；401 带 `WWW-Authenticate: Bearer`；**无账号、无会话、无 CSRF、无限速** |
| API | 只有 3 个 GET：`/api/admin/stats`、`/api/admin/users`、`/api/admin/devices`（都在 9588；`stats` 的数据来自 `Store::counts` + `SignalHub.online_devices()` + TURN/module 状态） |
| 数据 | `users`：id / email / username / created_at / device_count / active_sessions；`devices`：device_id / name / platform / app_version / username / email / online / last_seen_at；`active_sessions` = **账号登录会话**（`sessions` 表未过期数），**不是远控会话** |
| 能力缺口 | 无 overview 聚合分页/筛选/搜索；无资源采样；无连接上限/运行时设置；无风控；无公告；无数据导出/清理；无审计；无 i18n；无自动刷新；无折线/柱状/比例条；无用户/设备详情操作 |
| 已知口径限制 | 9588 管理进程如果以 `--role admin` 单独运行，内存的 `SignalHub`/中继计数是另一个进程的，会显示 0（`state.rs` 注释已写）。当前 compose 跑 `--role all --db /data/sglink.db`（`deploy/compose.remote.yaml` L32），所以默认部署下数据是准的。**新管理台必须保留这个前提或加内部状态聚合**（见 §5.6） |
| 端口/部署 | 9588 管理台 + 9585 信令同进程（`--role all`）；compose 只把 9588 绑 `127.0.0.1`；9589 的 `sglink-web` 是独立 `--role web` 容器（`/tmp/sglink-web.db`）；TLS 由 nginx 终结（见 [调研-nginx-TLS-反代实测.md](调研-nginx-TLS-反代实测.md)） |

**风格**：深色卡片 + 表格；无图标；信息密度低；更像开发调试页。**与我们新设计的关系**：只保留「无外部 CDN、内嵌 `include_str!`、CSP、纯静态」的优点，界面按 crossdesk 重做。

### 4.2 Web 客户端（`apps/web-v7/`，9589）

[apps/web-v7/index.html](../../apps/web-v7/index.html)（215 行）、[app.js](../../apps/web-v7/app.js)（4,167 行）、[styles.css](../../apps/web-v7/styles.css)（737 行）。纯原生 JS，`include_str!` 内嵌在 `pages.rs` 的 `WEB_*` 常量，无外部资源；CSS：浅色卡片 + 深海军蓝侧栏（252px）+ 蓝色强调；断点 960 / 560；无暗色主题、无 i18n。

**当前页面结构（和任务描述要核对一下）**：当前 `apps/web-v7` **不是**「ID 连接 / IP 连接 / 屏幕墙 / 我的设备 / 设置」Tab 界面，而是**单页 4 张卡 + 侧栏**：

1. `01 本机身份`：自动生成 9 位设备 ID（localStorage）；「应用并上线」/「换一个 ID」；`/ws` 注册；信令状态。
2. `02 账号与设备`：可选登录（邮箱/用户名+密码）/注册、我的设备列表、「登记本机为我的设备」、退出登录；Bearer token 只放内存。
3. `03 连接目标`：对方设备 ID、连接/断开、「强制走 TCP 中继」、连接状态/角色/层级/ICE 状态/传输通道。
4. `04 会话`：`<canvas>` 画面 + 占位符 + 视频统计；点/拖/按键/文本输入；消息日志；文本/二进制测试帧；清空日志。
   另：侧栏 endpoints（API/WS）、顶栏信令/连接 pill；日志里有大量调试信息。

**当前已有的能力**：

- `/ws` 信令（自定义 `register`/`lookup`/`signal`/`unregister`，不是 crossdesk 的 `login/join_transmission/offer` 协议）；点「连接」= 发起方 = offerer（与 crossdesk「host offer → browser answer」相反）。
- L2 P2P（WebRTC DataChannel `sglink`，**非 trickle SDP**，候选嵌在 SDP 里）；L4 TURN（`/api/turn-credentials` 临时凭据 + relay-only）；L3 自研中继：默认 `GET /mxpyrd` WS（mxpyrd 原生帧：`connect/paired/relay/relay-ack`，`tag‖u32 len‖payload`），回退旧 `/relay?token=` WS；`?l3=1` / `?l3=legacy` / `?l3=mxpyrd`、`?server=` 可覆盖。
- 视频：WebCodecs `VideoDecoder` 解 H.264 Annex-B → `<canvas>`（SPS 推导 codec；首帧/丢帧处理）；**不是 `<video>` + WebRTC 媒体轨**。
- 输入：canvas 上鼠标按下/移动/抬起 → `Tap`/`Swipe` 或鼠标移动；键盘（Android keycode 映射；可打印字符 → `InputEvent::Text`）；文本输入框。没有滚轮专用路径、相对/绝对模式、虚拟鼠标、虚拟键盘、指针锁。
- 账号：注册/登录/我的设备（crossdesk Web 没有）。
- 文本/二进制测试消息、日志（日志与示例消息属于调试/验证用途）。

**缺口（对比 crossdesk Web）**：多媒体/多显示器、音频、静音、画面质量/fps/偏好、分辨率/显示器切换、剪贴板、文件传输/文件管理、仅观看、虚拟鼠标/键盘、指针锁/相对鼠标、触控手势、网络状态（QoS 指标）、断线重连 UI、断线重连服务器按钮、全屏、移动端适配、PWA、i18n；**屏幕墙 / IP 直连 / 设置 Tab 在 web-v7 当前代码里也不存在**（grep 屏幕墙 / screen-wall / settings / IP 连接 → 0 命中；只有登录/设备列表提到「我的设备」）。如果后续要，需要单独立项；crossdesk Web 也没有这些。
**已有但 crossdesk 没有的**：账号/我的设备、L3 自研中继、WebCodecs、`?server=` 覆盖、自动生成本机 ID（可被作为被控端，接收入站 `rtc_offer`；crossdesk Web 只作为控制端去连别人）。

### 4.3 差距对照（管理台）

| crossdesk 页面 | 我们现状 | v1 要做什么 |
|---|---|---|
| overview | 4 个数字卡 + 两张全量表，无分页/筛选/统计口径 | 换 7 页壳 + 指标卡（在线/中继/账号/登记设备/账号会话）；设备在线表；不伪造日活/直连率（无采集），显示「—」或新增采集（P2） |
| resources | 无 | 新增资源采样与 `/api/admin/resources` |
| data | 用户/设备全量表在 overview 里 | 用户、登记设备、账号会话列表（搜索/分页）＋设备数据请求（查询/导出/清理） |
| risk | 无 | 新增登录失败计数/限速与手动限制（P2；先展示已有 TURN 30/min/IP 限速状态） |
| announcements | 无 | 新表 + 管理 + 向客户端下发（P2；先保留入口/空态） |
| settings | 无（全是环境变量） | 先做只读「生效配置 + 来源」；再逐步把安全项做成运行时覆盖（P1/P2） |
| about | footer 一行 | 版本 / 许可 / 链接 |

## 5. 改版设计 v1 — 管理台

### 5.1 设计原则

1. **信息架构照 crossdesk 7 页，但数据只说真话**：SgLink 没有的采集（日活、直连率、远控会话明细）宁可显示「—」+「未采集」，也不做假数。
2. **先读后写**：P0 先做壳/登录/overview/resources/data（只读）；设置与写操作随后。
3. **不引入构建链**：继续 `include_str!` 内嵌静态文件；从 `pages.rs` 的内联大字符串迁出到 `packages/domain/sglink-server/src/admin/web/`（或 `web/admin/`）目录：`index.html`、`admin.css`、`admin.js`；用 `include_str!` 嵌入不变，服务端路由 `/admin/assets/*` 或继续内联返回。好处：CSP 可去掉 `'unsafe-inline'`（`script-src 'self'; style-src 'self'`），与 crossdesk 一致；坏处：改动 `pages.rs` 需要新增文件/路由/测试。
4. **视觉**：线上截图（深海军蓝侧栏 + 浅色画布 + 白色 10px 圆角卡 + 蓝色 `#2b5ac6` 强调 + 系统字体 + 内联 SVG）作为 v1 基线；源码新版浅色主题仅作备选（不影响结构）。移动端 900px 以下导航横滚、44px 触控目标、表格可横滚/变卡片。
5. **HTTP 语义**：GET 只读、POST 写；写操作 JSON + `X-SGLINK-CSRF`；乐观锁 revision；统一 `{ok, …}` 成功与 `{ok:false,error,message}` 失败（沿用 `api::error_response`）。

### 5.2 信息架构与路由（7 页 + 登录）

| 导航分组 | 页面 | 路径 | v1 优先级 | 主要数据/接口 |
|---|---|---|---|---|
| 监控 | 运行概览 | `/admin/overview` | P0 | 在线设备/连接、中继负载、账号与登记设备、账号会话；`GET /api/admin/overview`（新） |
| 监控 | 服务器资源 | `/admin/resources` | P0 | 系统采样 + 中继/TURN 状态；`GET /api/admin/resources`（新） |
| 管理 | 数据管理 | `/admin/data` | P0（只读列表）/ P1（导出清理） | 用户、登记设备、账号会话 + device-data 请求；`GET /api/admin/users`、`GET /api/admin/devices`、`POST /api/admin/device-data/*`（新） |
| 管理 | 风控管理 | `/admin/risk` | P2 | 登录失败限速、TURN 限速状态、手动限制；`GET/POST /api/admin/risk`（新） |
| 管理 | 公告管理 | `/admin/announcements` | P2 | 公告 CRUD + 客户端下发；`GET/POST /api/admin/announcements`（新） |
| 系统 | 设置 | `/admin/settings` | P1（只读 + 管理偏好）/ P2（运行时写） | `GET/POST /api/admin/settings`（新）；浏览器偏好 localStorage |
| 系统 | 关于 | `/admin/about` | P0 | 版本/许可/链接（无需新 API） |
| — | 登录 | `/admin/login`（或未登录时的同一个 `/admin/*` 渲染登录态） | P0 | `POST /api/admin/login` / `logout` / `GET /api/admin/session`（新） |

说明：`/admin` 默认 overview；每个路径返回同一 `index.html`，由 JS 按 pathname 显示（与 crossdesk 一致）。`GET /api/admin/*` 未登录返回 401；页面壳公开不泄数据。

### 5.3 登录、会话与安全（建议默认方案，待用户确认）

**方案 A（推荐）：账号密码 + Cookie 会话 + CSRF；保留 Bearer token 给脚本。**

| 项 | 设计 |
|---|---|
| 启用 | `SGLINK_ADMIN_USERNAME` + `SGLINK_ADMIN_PASSWORD`（两个都设才启用交互登录）；`SGLINK_ADMIN_TOKEN` 继续存在（脚本/CI 用）——任一凭据可用；都不设 → 管理 API 503 `admin_disabled`（现状保持） |
| 登录 | `POST /api/admin/login` JSON `{username,password}` → 200 `{ok:true, username, expires_at, csrf_token}` + `Set-Cookie: sglink_admin_session=<opaque>; HttpOnly; SameSite=Strict; Path=/`（**HTTPS/反代后加 `Secure`**，本机 HTTP 直连可配置省略）；错误统一 401 `invalid_credentials`；限速 429 `too_many_login_attempts` + `Retry-After` |
| 会话 | 服务端内存（与 crossdesk 一致；重启失效），默认 8h、可设 1–168h；每次请求校验过期时间；`POST /api/admin/logout` 删会话 + 清 Cookie；**密码只从环境变量读，不写库、不返回** |
| 当前会话 | `GET /api/admin/session` → `{username, expires_at, csrf_token}`（给页面初始化/取 CSRF；对标 crossdesk 的 `/api/admin/data-session`）；未登录 401 |
| CSRF | 所有 Cookie 认证的写请求（POST）必须 `Content-Type: application/json` + `X-SGLINK-CSRF`；token 与会话绑定，比较用常量时间；失败 403 `invalid_csrf`；GET 不需要。Bearer 认证的请求不需要 CSRF（不是环境凭据） |
| 限速 | 登录：同来源 IP 15 分钟 5 次失败 / 全站 20 次 → 冷却 15 分钟（来源取 TCP 对端，不信 XFF）；429 + `Retry-After`。管理员登录与普通用户登录分开计数。**普通用户 `/api/auth/login` 的限速也是本页「风控」要补的**（现状无） |
| 兼容 | 现有 `Authorization: Bearer <SGLINK_ADMIN_TOKEN>` 继续工作（不破坏脚本）；页面 UI 默认用账号密码；token 输入框降级为「脚本/应急」折叠项（可选）；任何 token 不写 localStorage；只有刷新偏好写 localStorage（与 crossdesk 一样） |
| 安全头 | 保持现有：`Content-Security-Policy`（拆文件后收紧，去 `unsafe-inline`）、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`、`frame-ancestors 'none'`；`Cache-Control: no-store`（页面与 API） |

**方案 B（最小改动）**：继续只用 `SGLINK_ADMIN_TOKEN`，把 token 从「每次输入」升级为 sessionStorage + 加过期；不做账号密码。优点：改动小；缺点：与 crossdesk 差距大，无多用户/审计，无法给非技术管理员使用。**取舍待用户定**（我建议 A）。

未登录交互：任意页面打开 → 渲染登录卡（与 crossdesk 相同，登录后留在当前页面）；任何 API 401 → 清视图显示登录；登录成功后按当前 pathname 拉数据。登录页也显示版本、语言（中文）。

### 5.4 逐页设计

#### 5.4.1 运行概览 `/admin/overview` — P0

**区块（自上而下、对齐截图 91 的结构）**

1. 页头：标题「运行概览」/ 手动刷新状态 + 最近刷新时间 + 「刷新列表」。
2. 指标板（5 卡，和 crossdesk 的 5 列一样；SgLink 没有移动端/CLI 等客户端分类，改为按**我们有的数据**）：
   - **在线设备**（信令 `/ws` 去重设备数，`SignalHub::online_devices()`）+ 小字「在线连接 N」（需要新增 `SignalHub` 连接计数；或注「未提供」）。
   - **中继会话**（mxpyrd `/relay` 共享负载的 `RelayLoad::current()` / `max()`；没有中继启用时显示 `—`；与 9586 共用一个计数）。
   - **注册账号**（`users` 总数）+ 今日新增（按 `created_at` 聚合，可选）。
   - **登记设备**（`devices` 表总数）+ 今日新增（可选）。
   - **账号会话**（`sessions` 表未过期数；**不是远控会话**，卡片文案要写清）或 **运行时长**（`started_at`）/ 版本。
   - 可选：**TURN**（secret 是否配置、URL 数、TTL、限速 30/min/IP），用小字，不放主卡。
   - **不显示假「日活 / 直连率」**：SgLink 服务端看不到 P2P 会话，也没有日活采集。卡片规则：无数据显示 `—` + 折叠「统计口径/未采集」说明；源码 crossdesk 的「连接质量」区在 v1 用「**未采集**」占位（或隐藏，等 P2 采集）。
3. 设备在线状态（Client Presence，主表）：
   - 分段：在线 / 离线 / 全部（「被控中」我们没有远控会话状态，**不做**，或另起「中继中」只对 relay 可见）；
   - 搜索设备 ID；类型/平台/版本筛选：**只有已登记设备**才有（来自 `devices`）；未登记在线 ID（Web 匿名 ID 等）显示「未登记/未知」；排序（最近活动 / 本次在线 / 设备 ID）+ 升降序；
   - 列：设备（device_id；平台/版本徽标）| 在线状态 | 归属账号（username/email，未登记显示 `—`）| 本次在线（无 `online_since` 时显示 `—`）| 最近活动（`last_seen_at`）| 连接数（同 ID 连接数，`SignalHub::lookup`；需新增逐行查询接口）| 详情（展开：name/platform/app_version/created_at/updated_at）。
   - 分页 10/50/100/200。
   - **数据来源/口径**：在线来自内存 `SignalHub`；元数据来自 SQLite `devices` JOIN `users`；在线但未登记 → 仅 ID。`online_since`、`connections` 目前无逐设备字段（`SignalHub` 内部有 conn 数但只有 `lookup` 返回计数；无「注册时间」）。v1 可先显示 `lookup` 计数 + 不显示 online_since；或给 `SignalHub` 加 `snapshot()`（返回 device_id → {connections}）与 register 时间。表里标「—」。
4. 活动会话（右侧或下方）：v1 **只能显示「中继会话数」**（RelayLoad），因为服务器没有 P2P 会话表/会话 ID；如果要列表，需要新增采集（见 §5.6）。可以先用一个空态：「SgLink 的 P2P/LAN 直连不经过服务器，暂不可见；中继会话 N」。
5. 刷新/自动刷新：同 crossdesk（手动 + 设置里开 5–60s；页面隐藏暂停）；在线时长每秒跳动需要客户端算。
6. 统计口径 `details`：写明「在线=已注册信令的设备 ID（同 ID 多连接只算 1）；连接=WS 连接数；中继会话=9585/9586 共享 RelayLoad；账号会话=未过期登录会话，不是远控会话；未登记设备无平台/版本」。
7. **API**：`GET /api/admin/overview?device_filter=online|offline|all&device_search=&device_platform=&device_version=&device_sort=last_seen|device_id&device_order=asc|desc&device_limit=&device_offset=`（+ 以后 `session_limit/offset`）。
   返回：`stats{online_devices, online_connections, relay_sessions{current,max}, users, devices, active_account_sessions, uptime_secs, role, server_version, turn{configured, urls, ttl_secs, rate_limit_per_min}}`；`devices[]{device_id, online, connections, owner_username?, owner_email?, name?, platform?, app_version?, last_seen_at?}`；`devices_page{limit,offset,total}`；`device_client_filters{platforms[],versions[]}`（只来自 devices 表）。**不改变现有 `/api/admin/stats`、`/users`、`/devices` 的字段**（只加可选字段），避免破坏现有页面/脚本。
   数据来源：`SignalHub::online_devices()`、`SignalHub::lookup`、`RelayLoad::{current,max}`、`Store::counts`（users/devices/sessions）、`devices`/`users`/`sessions` 表、`TurnRuntime`（secret/urls/ttl）。新增存储：无（读）。
   **未来（P2）**：`daily_active` 采集表、`connection_quality` 采集表、会话报告、`online_since`。

#### 5.4.2 服务器资源 `/admin/resources` — P0/P1

- 4 张卡对齐 crossdesk（截图 92）：CPU（整机 % + 服务进程 %）、内存（主机可用/总量 + 进程 RSS）、网络（入/出 Mbps + 网卡名）、容量（**信令连接 / 上限** + 打开 fd / 上限 + 中继会话 / 上限）。可加一行小字：运行时长、版本、role、采样时间。
- `—` 语义：平台/权限拿不到就显示 `—`（不要伪造 0）。速率首次采样无值。
- 数据来源：新增系统采样（Linux 用 `/proc/stat`、`/proc/meminfo`、`/proc/net/dev`、`/proc/self/status`、`/proc/self/fd`；或 `sysinfo` crate — 需确认最新稳定版并做 SPDX/许可登记）。**新增 `GET /api/admin/resources`**：`{cpu_percent, process_cpu_percent, memory_available_bytes, memory_total_bytes, process_rss_bytes, network_rx_bps, network_tx_bps, interface, connections, connection_limit?, fd_open, fd_limit, relay_sessions{current,max}, uptime_secs, sampled_at}`。`connections` 需新增 `SignalHub` 连接计数；`connection_limit` 当前没有信号连接上限（显示 `—`/「未设」）。
- 提醒：`role all` 才有同一进程的 `SignalHub`/RelayLoad 数据；单独 `--role admin` 时要显示「此进程无信令状态（请用 --role all 或接入内部状态）」而不是 0（现状问题在 `state.rs` 已有注释）。

#### 5.4.3 数据管理 `/admin/data` — P0 只读列表；P1 导出/清理

- 头部说明：「查询账号、登记设备与登录会话；设备数据请求可查询/导出/清理」。
- 顶部四张汇总（用户 / 登记设备 / 在线设备 / 未过期账号会话）。
- TAB 或分段：**用户** / **设备** / **设备数据请求**（crossdesk 只有最后一类；我们把现有 users/devices 表收进来，这是我们的自然扩展）。
  - 用户：搜索（邮箱/用户名）、分页；列：ID、邮箱、用户名、设备数、活跃账号会话数、注册时间；详情可展开（设备列表）。
  - 设备：搜索、平台/版本/在线筛选、排序、分页；列：设备 ID、名称、平台、版本、归属账号、在线、最近活跃（复用 overview 的 DeviceView，不重复实现）。
  - 设备数据请求（P1）：设备 ID + 请求编号 → 查询 → 摘要 + 在线表；导出 JSON（需再次输入管理员密码 + 勾选人工核验）；清理（范围：仅历史 / 历史+身份；输入设备 ID 确认；离线且无活动会话；写审计）。
- API：`GET /api/admin/users?search=&limit=&offset=&sort=`；`GET /api/admin/devices?search=&online=&platform=&version=&sort=&limit=&offset=`（扩展现有接口）；`GET /api/admin/sessions?user_id=&limit=&offset=`（账号会话，可选）；`POST /api/admin/device-data/{query,export,cleanup}`；`GET/POST /api/admin/settings`（retention 组）。
- 数据来源：SQLite `users`/`devices`/`sessions`；在线状态 `SignalHub`；审计新表 `admin_audit`（P1）。
- 需要定：账号删除/设备解绑是否允许？v1 只做离线设备记录清理（不做删用户）；删除账号需级联（devices/sessions）与「正在在线」保护 —— 先不做，等用户确认。

#### 5.4.4 风控管理 `/admin/risk` — P2（先设计，后实现）

- 现状：普通登录 `/api/auth/login`、注册 `/api/auth/register` **没有失败限速**；`/api/turn-credentials` 有 30 次/分钟/IP 的限速（`turn.rs` L42–44）；管理登录如果上 §5.3 也要有限速。
- 设计：在 `/api/auth/login`、`/api/auth/register`、`/api/auth/*`（以及登录后的管理端）加一个进程内「来源 IP / 来源+目标」失败计数与冷却；管理页照 crossdesk：
  - 汇总卡：匹配记录 / 正在限制 / 手动规则；
  - 添加限制：类型（用户 ID / 来源 IP）、对象、时长（1 分钟–30 天）、备注；
  - 列表：目标、状态、失败次数/阈值、剩余等待、备注、操作；按搜索/类型/来源筛选；分页；每 5 秒刷新；
  - 运行时设置组：阈值（各 1–1000）、初始/最长冷却（1–86400 秒）。
  - 语义：手动规则持久化到 `risk_rules` 表；自动计数在内存（重启清空，和 crossdesk 同口径）；**不统计被限制对象自身作为目标的总失败次数**（crossdesk 规则）；来源 IP 取 TCP 对端；签名登录/已有会话/管理员登录不受影响（我们的账号登录是 token，不影响已发 token，直到过期）。
  - API：`GET /api/admin/risk?search=&scope=all|user|ip|pair&kind=all|manual|auto&offset=`；`POST /api/admin/risk` `{action:"restrict"|"clear", scope, target, duration_seconds?, reason?}`。
  - 数据源：limiter（内存）、`risk_rules` 表（新）、审计表。**实施顺序在登录限速之后**。

#### 5.4.5 公告管理 `/admin/announcements` — P2

- 新表 `announcements(id INTEGER PK, title TEXT, body TEXT, status TEXT CHECK(status IN ('draft','published')), revision INTEGER, created_at, updated_at, published_at)`；纯文本，标题 ≤240 字节、正文 ≤8000 字节。
- 管理端：左列表（分页 20，刷新，新建） + 右编辑器（标题/正文/发布/保存草稿/删除）；`revision` 乐观锁；发布/更新后客户端重新视为未读（若做已读状态）。
- 下发给客户端：新增公开 `GET /api/announcements?since=`（或 WS `announcement` 推送）；客户端（Rust 桌面 + Web）需要一个公告抽屉/未读点——**这是 crossdesk 的客户端能力，我们两个客户端都还没有，需另排期**。
- API：`GET/POST /api/admin/announcements`（或 REST 化 `/api/admin/announcements/{id}`，建议 REST 一致）；`GET/POST /api/admin/settings`（announcements 组：推送间隔 ms）。
- 优先级：P2；v1 先保留导航入口 + 空态「未启用」，不阻塞整体改版。

#### 5.4.6 设置 `/admin/settings` — P1（只读 + 本地偏好）；P2（运行时写）

- Tab 1「接入与会话」：只读展示（v1）：当前 `signal` 连接数 / 中继 `RelayLoad` 上限（`state.mxpyrd.max_sessions`）、TURN 配置（URL 数、secret 已配置/未配置、TTL）、账号 session TTL（`state.session_ttl`）、admin token configured、role、bind 信息（不吐 secret）。展示「来源：环境变量/内置默认」，来源枚举与 crossdesk 对齐（`builtin`/`env`/`admin`）。
- Tab 2「ICE / TURN」：按组列出当前生效的 `ice_servers`/`turn` URL（`TurnRuntime.ice.endpoints()`），显示 `warnings()`（如缺 secret/URL 无效）；P2 才做编辑（需 `settings` 表 + `ArcSwap` + 地址校验，复用 `turn.rs::validate_ice_urls`）。
- Tab 3「管理偏好」（浏览器本地）：自动刷新开关 + 5/10/15/30/60s；仅存 localStorage；与 crossdesk 相同。
- P2 的运行时写入：`server_settings(key, value_json, revision, updated_at, updated_by)` 表；`GET /api/admin/settings` 返回 groups（value/default/source/revision）；`POST /api/admin/settings {group, expected, values, confirmed_*}`；只提交变化项；`stale_settings` 409；`invalid_*` 400；可安全热更新项：admin session TTL、TURN URL/TTL（签名密钥不变）、公告间隔、retention、risk 阈值；**需要重建资源的项（relay max、bind、session TTL 现有实现）明确标「下次重启生效」**（v1 不假装热生效）。
- 账密/session 相关：管理员会话 TTL 在 P2 才可调（先在环境变量/启动参数可设，默认 8h）。
- 不建议做的：`POST /api/admin/update`（没有更新器/签名验证；安全风险大）→ v1 的「关于」只显示版本/不提供更新按钮。

#### 5.4.7 关于 `/admin/about` — P0

- 产品卡：SgLink Server、版本（`CARGO_PKG_VERSION` + 若可得 git hash）、许可证 **AGPL-3.0-or-later**（不是 crossdesk 的 LGPL-3.0）、角色/运行时长/db 路径（不显示敏感路径可省）。
- 链接卡：源码（Gitee）、文档（docs/README）、问题反馈、Web 客户端（9589 `/app`）、桌面下载（如有）。
- 不做「检查更新/安装更新」（无签名校验 updater）；最多显示「更新方式：见 docs」。

### 5.5 管理台 API 与数据模型一览

**保留（兼容）**：`GET /api/admin/stats`（加字段不改旧字段）、`GET /api/admin/users`、`GET /api/admin/devices`（加 query 参数，旧调用无参数仍返回全量）。

**新增（按优先级）**

| 优先级 | 方法与路径 | 用途 | 数据源 |
|---|---|---|---|
| P0 | `POST /api/admin/login` / `POST /api/admin/logout` / `GET /api/admin/session` | 账号密码登录、退出、当前会话+CSRF | 环境变量 + 内存会话 |
| P0 | `GET /api/admin/overview` | 指标 + 设备在线分页 | SignalHub + RelayLoad + Store |
| P0 | `GET /api/admin/resources` | 主机/进程/中继/容量采样 | 新采样模块 + SignalHub + RelayLoad |
| P0 | `GET /api/admin/users`、`GET /api/admin/devices` 扩展参数 | 搜索/筛选/分页 | Store（users/devices） |
| P1 | `POST /api/admin/device-data/{query,export,cleanup}` | 数据请求（查询/导出/清理） | Store + 审计 |
| P1 | `GET/POST /api/admin/settings`、`POST /api/admin/settings/retention-preview` | 运行时配置（先只读；P2 写） | server_settings（新）、options/runtime |
| P2 | `GET/POST /api/admin/risk` | 风控规则 | 新 limiter + risk_rules |
| P2 | `GET/POST /api/admin/announcements` | 公告管理 | announcements |
| P2 | `GET /api/announcements`（公开） | 客户端拉公告 | announcements |

**新增表 / 数据结构（概念）**

| 名称 | 字段（概念） | 用途 |
|---|---|---|
| `server_settings`（P2） | `key TEXT PK, value TEXT(JSON), revision INTEGER, updated_at INTEGER, updated_by TEXT` | 运行时设置覆盖+乐观锁 |
| `admin_audit`（P1） | `id, ts, admin, action, target, detail, request_ref?` | 设置/导出/清理/风控写入审计（不要存密码/哈希） |
| `risk_rules`（P2） | `scope, target, reason, expires_at, created_by, created_at` | 手动限制（自动计数留内存） |
| `announcements`（P2） | `id, title, body, status, revision, created_at, updated_at, published_at` | 公告 CRUD |
| `daily_stats`（P2） | `day, kind, value`（如在线峰值/新增账号设备/日活） | 趋势；无数据不显示 |
| `connection_stats`（P2） | `day, route, count` | 连接质量；依赖客户端上报 |
| 内存：admin sessions | token→{expires, csrf, username} | 登录会话（重启失效） |
| 内存：risk limiter | IP/用户→失败时间戳 | 登录/注册限速 |
| 内存：relay session registry（P2） | session_id, started_at, route | 活动会话列表（现状 `RelayLoad` 只有计数） |

**数据口径（必须写进页面「统计口径」）**

- 在线设备 = `SignalHub` 中注册过的不同 `device_id`；一个 ID 多连接只算 1；≠ 账号设备数（未登录 Web/临时 ID 也算）。
- 在线连接 = 所有 `/ws` 连接数（需新增 `SignalHub` 计数）；目前只有「设备数」对外。
- 中继会话 = `RelayLoad.current()`（9585 WS `/relay` + 9586 mxpyrd + `/mxpyrd` WS 共用）；未启用 mxpyrd → `—`。
- 账号会话 = `sessions` 未过期条数（**登录会话**，不是远控连接）；`active_sessions` 这个名字容易误解，新 UI 用「账号会话」。
- 登记设备 = `devices` 行数（只含登录后登记的设备）；overview 的在线里含未登记 ID。
- 今日新增 = 按 `created_at >= 今日 00:00（服务器本地/北京时间待定）`；与 crossdesk 的「北京时间」口径对齐需显式写时区。
- 没有采集的项：日活、首次/曾经直连率、中继转直连率、活动远控会话列表 —— 显示 `—`/未采集，不估算。

### 5.6 跨进程数据与后续采集（需要拍板的架构点）

1. **admin 与 signal 同进程**：compose 已是 `--role all`，所以内存数据可用；如果将来用 `--role admin` 拆分，管理台会看不到在线/中继（现状 0）。v1 方案：文档与启动校验（admin 独立角色时在 overview 显示「此进程未接入信令状态」）；或新增一个仅 loopback 的内部状态接口由 signal 暴露、admin 拉取（需鉴权和 SSRF 边界）。**推荐 v1 保持 all 并在 README 写明**。
2. **有管理台 ≠ 能看到远控会话**：SgLink 的 P2P/LAN 直连在服务端不可见；只有 relay 经过服务器。要像 crossdesk 的 active sessions，必须让客户端在 `/ws` 上报 `session_report`（session_id、peer、route、started）并在服务端维护内存表 + 日汇总。crossdesk 已有这个机制（`session_report` / `route_generation`）——我们客户端没有。**P2 设计**：在 `ClientRequest` 加 `session_report`（服务端只做计数/审计，不转发），客户端发；admin 显示活动会话。
3. **DAU/连接质量**：同 P2，需要服务端日汇总表（北京时间/UTC 明确）或内存 ring；不先做采集就不能显示图。

### 5.7 管理台实施顺序（建议）

- **P0（壳/登录/只读三页）**：抽出 `admin/{index.html,admin.css,admin.js}`；7 页导航 + login 视图 + i18n 基础 + 布局响应式；`/api/admin/session`、login/logout/session、账号密码 + Cookie + CSRF + 限速；`overview`（在线设备表、指标、口径）、`resources`（采样）、`data` 的 users/devices 只读表、`about`。保留现有 API 兼容；`pages.rs` 的 ADMIN_HTML 删除（web 资源目录内嵌）。
- **P1**：数据管理 device-data query/export/cleanup + 审计；settings 只读 + 管理偏好（localStorage） + 自动刷新；可选：`overview` 的 `online_since`/连接数。
- **P2**：运行时 settings 写；risk（先普通登录限速，再做管理页）；announcements + 客户端下发；session_report/DAU/连接质量/图表；about update 不做。

## 6. 改版设计 v1 — Web 客户端

### 6.1 目标与边界

- **目标**：把 `apps/web-v7` 从「调试面板」重排成 crossdesk Web 那种「连接页 → 全屏会话 + 浮动控制面板」的产品形态；**保留我们已有的协议能力**（`/ws` 信令、L2/L3/L4、WebCodecs、`InputEvent`、账号/我的设备）。
- **不照搬**：密码（我们协议没有设备密码）、TURN 浏览器凭据（我们用 `/api/turn-credentials` 与 host 端不同）、赞助商/官网下载链接、MCP 文案、PWA/SEO 营销壳（可后续做）。
- **不能只靠 CSS**：crossdesk 的大多功能（音频、剪贴板、文件、画质/分辨率）依赖**被控端协议**；SgLink 远端 Host 现在没有这些 `LinkMessage` 变体/数据通道。这些功能不能在前端假装，列 P2 + 依赖。

### 6.2 页面结构（v1）

**A. 连接页（overlay，未连接）**

```
┌──────────────────────────────────────────────────────────────────────┐
│  [SgLink 品牌]                                    语言 | 我的设备 | 账号 │
│                                                                      │
│  左（hero）                           右（连接卡）                    │
│  「远程控制，就在浏览器里。」           ┌──────────────────────┐     │
│  一句话说明（SgLink Web 客户端）        │ 远程设备 ID  [        ]│     │
│  能力徽标：WebRTC · WebCodecs · 自托管   │ 连接方式: 自动 / 仅中继 │     │
│                                        │ [ 连接 ]  (禁用/加载态) │     │
│  [我的设备] [刷新]                      │ 状态/错误              │     │
│                                        │ version 0.6.x          │     │
│                                        └──────────────────────┘     │
└──────────────────────────────────────────────────────────────────────┘
```

- 左 hero 用 crossdesk 的排版比例（大标题两行 + 副文案 + 按钮），但文案与链接换 SgLink（不要外链营销）。
- 「我的设备」：保留现有账号登录/设备列表，但**收进弹层/抽屉**（crossdesk 没有）；未登录不阻塞连接。账号按钮在右上；登录后列表可一键填入设备 ID。
- 「本机身份」：现有「自动生成本机 ID / 注册为可被控设备」不是 crossdesk 连接页的内容 → 收进右上「本机」popover：显示 ID、应用/换 ID、复制。作为被控端的能力保留但不占主视觉。
- 「连接方式」：Auto（L2→L3→L4）/ 仅 L3（现有 `?l3=1` 的 UI 化）。不做 IP 直连（没有实现；浏览器也不适合裸 LAN TCP）。不照搬 6 位密码。
- 状态机文案：正在连接信令 → 等待对端 → offer/answer → 数据通道 → 首帧；失败分类（无此设备/离线/超时/解码不支持）；重试按钮。日志移到「诊断」抽屉（折叠、默认关）。

**B. 会话页（已连接）**

- 全屏 `#stage`：`<canvas>`（保留 WebCodecs，替代 crossdesk 的 `<video>`；canvas 撑满、等比、黑底）；上方浮动「连接中/重连」overlay；首帧后隐藏占位。
- 右上角悬浮折叠条（crossdesk 的 `panel-collapsed-bar` 样式，SgLink 品牌 icon）；点开 → 控制面板。
- 控制面板（`role=dialog`）：标题「远程控制」+ 连接质量/状态 LED（我们有层级 L2/L3/L4、WebCodecs 帧率）；
  - 主网格 tiles（对标 crossdesk，按可实现度标注）：
    - **仅观看**（P1，纯前端开关：禁用输入发送 + 隐藏输入相关 tile）
    - **键盘**（P1，虚拟键盘，复用现有 Android keycode 映射）
    - **鼠标**（P1，虚拟鼠标 + 固定指针；Web 端触控/相对模式）
    - **画面设置**（P2，需 host 支持质量/帧率/偏好；现有协议无）
    - **显示器**（P2，需 host 多显示器，现有单路）
    - **声音**（P2，需 host 音频采集/媒体轨，现有无）
    - **网络状态**（P1，客户端自算：帧率/码率/丢包/解码耗时/缓冲/层级；RTT 可用信令 ping；无需 host）
    - **文件传输**（P2，需新的文件通道/LinkMessage；现有只有 `InterconnectEvent` 的互联文件事件，不在远控 `LinkMessage`）
    - **剪贴板**（P2，同上；现有 `LinkMessage` 无剪贴板）
    - **断开连接**（P0，二次确认）
  - 子页（显示/画面/网络/文件/剪贴板/断开）结构与 crossdesk 一致；没有实现的能力显示不可用态并说明「待被控端支持」，不要空按钮。
  - 底部「断开连接」常驻（与 crossdesk 一样，且 danger 样式）。
- 虚拟键盘/虚拟鼠标（P1）浮层；移动端触控（P1）：canvas 上 tap/swipe 已有，补双指/长按/滚轮。
- 诊断抽屉（P1）：现有消息日志、二进制样例、连接角色/层级/ICE 状态、`?server=`/`?l3` 调试入口（或仅 console），默认折叠。
- 全屏（P1，浏览器 `requestFullscreen`；crossdesk Web 没有，但属于简单增强，可选）。

### 6.3 连接流程（保持现有协议）

```
页面加载 → 自动生成/复用本机 ID → WS /ws → {"type":"register","device_id":...}
（可选）登录 /api/auth/login → Bearer in memory → GET /api/devices
填对方设备 ID → 点连接（发起方 = offerer）
  └─ 确保信令就绪；L2: /ws signal rtc_offer（非 trickle SDP；等待 rtc_answer）
      失败/超时 → L3: /mxpyrd（默认；房间键 sha256(...)）或 /relay?token=（legacy）中转 LinkMessage
      仍失败 → L4: POST /api/turn-credentials → relay-only ICE
  成功后：DataChannel/中继交付 LinkMessage::Media(H.264 Annex-B) → WebCodecs → canvas
         canvas 鼠标/触控/键盘 → LinkMessage::Input{InputEvent}
  结束：disconnect → 释放 decoder/pc/ws；展示断开原因
```

（新 UI 只是在状态机上包一层：`connecting` / `waiting-peer` / `negotiating` / `decoding` / `failed` / `ended`，不改协议。现有 `?l3=1`、`?server=` 保留为调试。）

### 6.4 功能对照（crossdesk Web vs 我们）

| 功能 | crossdesk Web | apps/web-v7 现状 | v1 计划 |
|---|---|---|---|
| 连接方式 | 远程 ID + 6 位密码 | 设备 ID（无密码） | **保持 ID**，不造密码；加「仅中继」选择（已有 `?l3=1`） |
| 账号 / 我的设备 | 无 | 有（登录/注册/列表） | 收入右上「我的设备」抽屉；一等公民但非主屏 |
| 信令 | WSS：login/join_transmission/offer | `/ws`：register/lookup/signal/rtc_offer | 保留 |
| WebRTC 角色 | 浏览器 answerer（host offer） | 浏览器 offerer（非 trickle） | 保留 |
| TURN | host 采集 relay candidate；浏览器只 STUN | 浏览器 `/api/turn-credentials`，relay-only | 保留 |
| L3 自研中继 | 无 | `/mxpyrd`（默认）/`/relay` | 保留（我们的优势） |
| 视频 | `<video>` + WebRTC 多轨 | WebCodecs H.264 → canvas | 保留 canvas（crossdesk 无 WebCodecs） |
| 多显示器 | 有 | 无 | P2（需 host 多路 Media） |
| 音频 | 有（↔ host 采集） | 无 | P2（需 host 音频） |
| 画质 / 帧率 / 偏好 | 有 | 无 | P2（需 host 协议） |
| 分辨率 / 显示器切换 | 有 | 无 | P2（需 host 协议） |
| 剪贴板 | 有（自动 + 手动） | 无 | P2（需 host 协议） |
| 文件传输 / 文件管理 | 有 | 无 | P2（需 host 协议） |
| 键盘（物理） | 有 | 有（keydown → Key/Text） | 保留 + 优化 |
| 虚拟键盘 | 有 | 无 | P1（前端可做） |
| 鼠标（绝对/相对、指针锁） | 有 | 仅 canvas 点/拖（Tap/Swipe） | P1：加相对鼠标 + 指针锁（部分前端可做；需 host 支持相对输入） |
| 虚拟鼠标 / 固定指针 / 翻转滚轮 | 有 | 无 | P1（前端） |
| 触控手势 | tap/双击/长按/双指缩放 | tap/swipe（已有） | P1 补齐 |
| 只读（仅观看） | 有 | 无 | P1（前端禁输入） |
| 网络状态 | 有 | 仅日志/帧数 | P1（客户端统计） |
| 全屏 | 无 | 无 | P1 可选 |
| 重连 / 心跳 / 错误分类 | 有 | 信令细节有，UI 字段简单 | P0/P1 状态化 |
| 调试日志 | 无（用户界面） | 有（消息日志/二进制样例） | 收到「诊断」抽屉 |
| 移动端适配 / PWA | 有 | 部分（响应式） | P1 移动端（虚拟键鼠）；P2 PWA |
| i18n | 中文（中文页面） | 中文 | 可选 P1：中英；不引库，沿用 data-i18n 或轻量字典 |

### 6.5 技术选型建议（管理台与 Web 通用）

| 方案 | 优点 | 代价 / 风险 | 结论 |
|---|---|---|---|
| **原生 HTML/CSS/JS，无构建（推荐）** | 与参考实现一致；没有 npm/工具链；`include_str!` 一个二进制即可部署；CSP 严格（无 CDN/外部字体）；离线/内网友好；改动直接；包体小 | DOM 代码多，需要自己约束状态/组件；两人以上协作时易重复；测试要 CDP/Playwright 这类浏览器驱动 | **推荐默认**。管理台 7 页与 Web 客户端都以它做 v1。管理台拆成静态文件用 `include_str!` 内嵌；Web 可按需拆模块（仍无构建；ES modules 或 IIFE 顺序都行），先用现有单文件也行 |
| React / Vue + Vite | 组件化、生态、状态方便；大团队熟悉 | 需要 Node/pnpm 构建链与依赖治理（AGENTS 规则：最新稳定版/安全公告）；`dist` 产物进库/进二进制；CSP 需配置（内联脚本/样式或 hash）；升级维护成本；与 crossdesk 参考实现不一致 | **v1 不引入**。除非管理台扩展到 20+ 页或多人长期迭代，再评估 |
| Preact/Alpine/htm 等小库（无构建或轻构建） | 比原生少写 DOM | 仍是额外依赖 + 需要许可登记；团队不熟 | 不建议；收益不足 |
| 图表库（Chart.js/ECharts） | 折线/柱状好看 | 体积大、要打包/许可、与「无外部依赖」冲突；reference 也没有 | **不引入**；仅用 CSS meter/比例条；将来趋势用纯 SVG 手绘（P2） |
| icon 字体 / Tailwind CDN | 省事 | 外部请求 + CSP + 离线差 | 不引入；内联 SVG + 手写 CSS |

**如果用户决定要框架**：管理台单独换成 React/Vite 也可行（构建产物 `dist/` 用 `include_str!`/嵌入目录伺服）；Web 客户端建议仍保留原生（它已经 4k 行、协议耦合深，重写风险大）。但这属于改选型，需另开 ADR/排期。

### 6.6 Web 客户端分批优先级

- **P0（只重排、不动协议，1 个前端任务可做）**
  1. 连接页：hero + 连接卡 + 状态机（连接中/等待对端/错误/重试）；把「我的设备」收进抽屉/按钮；本机身份收进 popover。
  2. 会话页：canvas 全屏 stage、连接中 overlay、首帧处理、断开确认；移动端基础。
  3. 控制面板壳：折叠条 + 面板 + 主网格（P0 只放现有能力：断开、诊断日志、连接信息；其余 tile 按 P1/P2 逐步点亮或显示不可用原因）。
  4. 诊断信息收进抽屉；移除/隐藏调试按钮。
- **P1（纯前端可做，少量 host 配合）**：虚拟键盘、虚拟鼠标/固定指针/翻转滚轮、仅观看、触控手势、网络状态统计、全屏、重连 UI、移动端虚拟键鼠、i18n（可选）。
- **P2（需被控端协议/采集扩展）**：音频、质量/帧率/偏好、分辨率/显示器切换、剪贴板、文件传输/文件管理、多显示器、RTT/连接质量端到端。
- **不做（v1）**：IP 直连、屏幕墙、密码认证（协议没有）、浏览器 TURN 凭据（已由 host/我们的 L4 承担）、赞助商/下载导流、更新器。

### 6.7 服务端配合改动（明确范围）

- `pages.rs` 现有 `WEB_CSP` 放行 `connect-src http/https/ws/wss`（`?server=` 需要）；若拆 JS 为多文件，要加路由（`include_str!`）。Web 端重排**不要求**服务端协议改动（P0/P1）。
- 管理台拆分后 `html_page` 的 CSP 收紧；`WEB_*` 常量路径相应改；这是后续实现任务，**本文档不改代码**。

## 7. 待用户确认的决策点

1. **技术栈**：管理台/Web 都继续「无构建原生 HTML/CSS/JS」（推荐）？还是管理台引入 React/Vue 构建？——用户原话「先看他们页面用的是什么技术和框架，我先确定下」，这是首要确认项。
2. **管理台登录**：改成 `SGLINK_ADMIN_USERNAME/PASSWORD` + HttpOnly Cookie 会话 + CSRF + 限速（推荐，并保留 `SGLINK_ADMIN_TOKEN` 给脚本）？还是继续只用 token？
3. **v1 范围**：7 页都做（按 P0/P1/P2 分三批），还是先做 P0（overview/resources/data(users/devices)/about + 登录壳）？
4. **可见数据口径**：SgLink 的「日活 / 直连率 / 活动会话列表」目前没有采集（P2 需客户端 `session_report` 等服务端改动）；v1 显示「—/未采集」还是先不做这些卡片？
5. **Web 端功能边界**：剪贴板/文件/音频/画质/分辨率需要**被控端（Host）协议扩展**（不只是前端）；这些是否放进 v1？我建议 P2，v1 只重排现有能力 + 纯前端增强（虚拟键鼠/仅观看/网络状态）。
6. **Web 是否保持「可被控端」角色**（现在页面注册为设备、可接收入站 offer，crossdesk Web 只作控制端）：保留（放 popover）还是一刀切只做控制端？
7. **是否接受「更轻」的视觉**：线上 crossdesk 用深色侧栏 + 浅色画布（截图 91–97）；源码最新是浅色主题。v1 用线上深色侧栏版本，还是跟源码浅色主题？
8. **是否要 i18n（中/英）** 与 **暗色主题**：参考管理台只有浅色（i18n 有），Web 客户端没有统一暗色；我们 v1 默认都只做中文浅色，是否可接受？
9. **「数据管理」是否包含账号删除/设备解绑**：crossdesk 只做设备数据请求（隐私请求），我们账号模型不同；v1 建议只做列表 + 离线设备记录清理，不动账号。

## 8. 证据与复现

**关键文件 / 行数**（2026-12-28 实测）：

| 对象 | 文件 | 行数 / 大小 |
|---|---|---|
| crossdesk 管理台（源码） | `desk-gitea-demo/crossdesk/crossdesk-server/src/admin/web/index.html` | 731 行 / 55,003 B |
| | `…/admin.js` | 2,673 行 / 148,190 B；`fetch(` 16 处；`innerHTML` 0 处 |
| | `…/admin.css` | 648 行 / 48,713 B |
| | `…/admin-theme.css` | 1,000 行 / 39,597 B |
| crossdesk 管理台（线上） | `/admin/assets/admin.js`（curl） | 1,963 行 / 102,234 B；`admin-theme.css` 404；`/api/admin/settings` 404 |
| crossdesk Web（源码 = 线上） | `crossdesk-web-client/web_client.js` | 2,041 行 |
| | 全部 JS（不含 vendor） | 7,074 行；单文件最大 `control.js` 1,953 行 |
| | `index.html` / `styles.css` / `file_manager.css` | 445 / 1,125 / 144 行 |
| 我们管理台 | [pages.rs](../../packages/domain/sglink-server/src/pages.rs) / [admin.rs](../../packages/domain/sglink-server/src/admin/mod.rs) | 387 / 153 行 |
| 我们 Web | [apps/web-v7/index.html](../../apps/web-v7/index.html) / [app.js](../../apps/web-v7/app.js) / [styles.css](../../apps/web-v7/styles.css) | 215 / 4,167 / 737 行 |

**复现命令（只读）**

```bash
# 线上管理台：未登录 / 登录后
curl -sk -D - https://192.168.1.238:9090/admin/overview -o /tmp/admin.html
curl -sk -c /tmp/admin.cookies -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"sglink123"}' \
  https://192.168.1.238:9090/api/admin/login
curl -sk -b /tmp/admin.cookies https://192.168.1.238:9090/api/admin/overview | python3 -m json.tool | head -60
curl -sk -b /tmp/admin.cookies https://192.168.1.238:9090/api/admin/resources
curl -sk -b /tmp/admin.cookies https://192.168.1.238:9090/api/admin/settings   # 线上旧版：404
curl -sk -o /dev/null -w '%{http_code}\n' https://192.168.1.238:9090/admin/assets/admin-theme.css  # 404

# 管理台源码的框架/渲染证据
cd desk-gitea-demo/crossdesk/crossdesk-server/src/admin/web
grep -c innerHTML admin.js          # 0
grep -nE 'react|vue|jquery|echarts|chart\.js|canvas' admin.js admin.css | head   # 无库；canvas 0 命中
grep -n 'data-page=' index.html | head

# Web 客户端
cd desk-gitea-demo/crossdesk/crossdesk-web-client
wc -l *.js index.html styles.css
grep -n '<script' index.html
grep -nE 'RTCPeerConnection|createDataChannel|createAnswer|ontrack|ondatachannel' web_client.js | head
grep -n 'getIceServers\|Only the host gathers relay' web_client.js
```

**线上实测摘要（2026-12-28 20:40 左右）**

- `GET /api/admin/stats` 200：`online_device_count:2`、`active_connection_count:0`、`online_pc_client_count:2`、`daily_active_controllers`（今日/昨日全 0）、`server_version:"611c669-dirty"`。
- `GET /api/admin/overview` 200：`devices` 2 条（`621359144`、`964051121`，Linux 0.1.0，在线）；`device_counts`：online 2 / offline 1 / all 3；`sessions: []`。
- `GET /api/admin/resources` 200：返回字段见 §3.3（`memory_available_bytes`/`fd_open`/`limit_ceiling:65536` 等）。
- `GET /api/admin/risk` 200：空（`total:0`）。
- `GET /api/admin/announcements` 200：空（`total:0`）。
- 登录 `POST /api/admin/login` 200 `{"ok":true}` + `Set-Cookie: cd_admin_session=…; HttpOnly; Secure; SameSite=Strict; Path=/`；响应头有 CSP `default-src 'self'`。
- 线上页面 7 个 `/admin/{overview,resources,data,risk,announcements,settings,about}` 全部 200 且返回同一份 41,151 B HTML；都是 `SgLink Admin` 标题。

**线上截图（编号 91–98，`docs/design/live/`）**

| 编号 | 文件 | 内容 |
|---|---|---|
| 91 | `91-crossdesk-admin-overview.png` | crossdesk/SgLink 管理台「运行概览」（线上 9090；深色侧栏、5 指标卡、设备表、活动会话） |
| 92 | `92-crossdesk-admin-resources.png` | 服务器资源 4 卡 |
| 93 | `93-crossdesk-admin-data.png` | 数据管理（设备数据请求查询） |
| 94 | `94-crossdesk-admin-risk.png` | 风控管理（添加限制 + 空表） |
| 95 | `95-crossdesk-admin-announcements.png` | 公告管理（列表 + 编辑器） |
| 96 | `96-crossdesk-admin-settings.png` | 设置（线上旧版 3 卡：刷新偏好 / 连接上限 / 只读高级参数） |
| 97 | `97-crossdesk-admin-about.png` | 关于（线上旧版两卡） |
| 98 | `98-crossdesk-web-connect.png` | crossdesk Web 客户端连接页（`http://127.0.0.1:8080/`） |

![91 管理台运行概览](../design/live/91-crossdesk-admin-overview.png)
![92 服务器资源](../design/live/92-crossdesk-admin-resources.png)
![93 数据管理](../design/live/93-crossdesk-admin-data.png)
![94 风控管理](../design/live/94-crossdesk-admin-risk.png)
![95 公告管理](../design/live/95-crossdesk-admin-announcements.png)
![96 设置](../design/live/96-crossdesk-admin-settings.png)
![97 关于](../design/live/97-crossdesk-admin-about.png)
![98 Web 连接页](../design/live/98-crossdesk-web-connect.png)

> 说明：截图是浏览器 1440×857 视口；线上版本（`611c669-dirty`）比源码旧，因此截图里没有「连接质量」、ICE/TURN 编辑、关于页更新检查等源码新增区块。截图仅作信息架构与视觉基线，不作为功能完整性依据。

## 9. 遗留 / 未验证

- **未实现**：本任务只出设计；所有「新增 API / 新表 / 登录改造 / Web 重排」均未写代码、未跑测试。P0–P2 需另开实现任务。
- **未验证**：管理台源码新版（带 `admin-theme.css` / 连接质量 / ICE-TURN）没有部署到线上，未在线上逐页核对；本文源码部分的页面描述来自 `index.html`/`admin.js` 静态阅读，不是线上点击验证。
- **未验证**：crossdesk 管理台移动端/窄屏响应式只从 CSS 断点与 `docs/ADMIN.md` 确认，未用手机/窄窗口截图。
- **未验证**：crossdesk Web 的「已连接会话」界面（浮动面板、虚拟鼠标/键盘、文件/剪贴板）没有实际连上远端主机，页面行为来自源码阅读；没有截图（缺远端可用 host / crossdesk 账号）。
- **跨进程状态**：`--role admin` 单独运行时 overview/resources 的在线/中继数据从本进程内存读，会为 0（现有 `state.rs` 注释已说明）；v1 需保持 `--role all` 或设计内部状态聚合（未实现）。
- **数据可得性**：SgLink 无 DAU / 连接质量 / 远控会话表 / `online_since` / 每设备连接数对外字段 / 系统资源采样；这些是设计中的「未来采集」，当前无数据，页面不应显示假数。
- **TURN 用量**：我们的服务端只发凭据（30/min/IP 限速），没有 coturn 侧用量/在线 relay 统计；管理台只能显示配置与签发限速，不能显示 TURN 带宽/会话数（未验证/不可得）。
- **API 细节**：`/api/admin/settings`、`/api/admin/risk`、`/api/admin/announcements` 等响应字段来自源码阅读（未逐一 curl 全部成功响应，因为线上旧版部分路由不存在）；设计中的新 API 结构是建议，尚未定稿。
