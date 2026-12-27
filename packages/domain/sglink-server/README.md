<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-server

> SgLink Rust 服务端 **v2（WP4b + WP9a）**：**9585/TCP 信令 + 自研 TCP 中继 + 账号 / 设备 / TURN 凭据 API**，**9588 管理 API + 简易管理台**，**9589 真 Web 客户端（WP9a，纯静态页面 + 9585 API CORS）**，一个二进制按角色启动；账号 / 会话 / 设备持久化到 **SQLite**。
> 对应 [连接与端口方案 v7](../../../docs/连接与端口方案-v7-四级回落.md)、[开发计划 v8 · WP4/WP4b/WP9a](../../../docs/计划-v8-实施计划.md)、[技术框架选型 v5 §3.5](../../../docs/技术框架选型-v5-全平台与音视频.md)、[Web 客户端 README](../../../apps/web-v7/README.md)。
> 许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 端口 | 服务 | 角色 / listener | 路由 |
|---|---|---|---|
| **9585/TCP** | 信令 + 自研 TCP 中继（v7 L3）+ 账号/设备/TURN API | `--role signal`；`relay` 是它的别名 | `GET /`（路由表）、`GET /health`、`GET /ws`、`GET /relay?token=...`、`POST /api/relay-token`、`POST /api/auth/register`、`POST /api/auth/login`、`GET /api/auth/me`、`POST /api/auth/logout`、`GET/POST /api/devices`、`GET /api/devices/{id}`、`POST /api/turn-credentials` |
| **9585/TCP（同端口复用）** | **原生 mxpyrd 中继**（WP19a/WP19f，裸 TCP 帧：首字节 `0x00` 分流 → mxpyrd；HTTP/WS 照旧） | 默认 `--bind-relay-tcp same` | 与上一行同一监听；`register/connect/paired/relay/relay-to/join/status` |
| **9588/TCP** | 管理台 + 管理 API | `--role admin` | `GET /`、`GET /admin`（同一管理台 HTML）、`GET /health`、`GET /api/admin/stats`、`GET /api/admin/users`、`GET /api/admin/devices`（后三者需 admin token） |
| **9589/TCP** | Web 客户端（真页面，WP9a） | `--role web` | `GET /`、`GET /app`（Web 客户端 HTML）、`GET /app.js`、`GET /app.css`、`GET /styles.css`（别名）、`GET /favicon.svg`、`GET /health` |

- **TLS 由 nginx 终止**；本进程只监听明文 HTTP/WS（`ws://`），公网对应 `wss://`。
- 9585/TCP **同端口按路径分流**：`/ws` 信令、`/relay` 中继；`/api/auth/*`、`/api/devices*`、`/api/turn-credentials` 也在 9585。
- **9585/TCP 同端口复用（WP19f）**：同一监听按**首字节**分流 —— `0x00` 是 mxpyrd 的 4 字节长度前缀（帧 ≤ 64 KiB），其余按 HTTP/WS 交给 axum。于是 **9585/TCP = ID 注册 + 信令 `/ws` + 自研中继（mxpyrd）+ API**，与 mxpyrd/crossdesk 参考的端口模型一致。9585 的 `GET /relay?token=…`（WebSocket 载具）仍保留给未迁移的旧客户端；两者共享 `RelayLoad`：WS 会话在 mxpyrd `status.n` 里计 1 次（一个配对会话计一次）。
- **9586/UDP = STUN/TURN**（coturn，独立容器，见 `deploy/coturn/`）——9586 不再用于 TCP 中继。
- `--bind-relay-tcp <same|IP:PORT|off>` / `SGLINK_BIND_RELAY_TCP`（默认 `same` = 复用 9585/TCP；`IP:PORT` = 独立裸 TCP 监听；`off` 关闭）；`SGLINK_RELAY_MAX_SESSIONS` 并发上限（0=不限）；`SGLINK_RELAY_PROTO=mxpyrd|legacy` 仅独立 `sglink-relay` 二进制用。
- **SQLite 持久化**：`users` / `sessions` / `devices` 三张表；重启后账号、会话、设备仍在。**在线设备表与 relay token 表仍在内存**（重启即丢，见 §7）。
- 兼容 v1（WP4）：原有 9585 信令 / `/relay` / `/api/relay-token` / 三个 `/health` 行为不变；9588 占位页已换成真实管理台，9589 占位页已换成真实 Web 客户端（`apps/web-v7/`，WP9a）；v1 的测试保留，其中涉及 9588/9589 页面文案的断言随页面替换更新。
- v7 里 **9585/UDP 的 STUN/TURN 控制**、**9586/UDP 的 TURN 中继**（coturn multiplex-peer 补丁）不在本 crate；本 crate 只按 coturn REST 约定**签发临时凭据**（§6）。9587/TCP+UDP 是客户端侧（被控端局域网直连），也不在服务端。

## 2. 构建 / 启动

```bash
export PATH="$HOME/.cargo/bin:$PATH"

# 默认：role=all，监听 0.0.0.0:9585 / 0.0.0.0:9588 / 0.0.0.0:9589，SQLite 文件 ./sglink.db
cargo run -p sglink-server

# 按角色拆进程（像 RustDesk hbbs/hbbr）：
cargo run -p sglink-server -- --role signal   # 只起 9585（信令 + 中继 + 账号/设备/TURN API）
cargo run -p sglink-server -- --role admin    # 只起 9588（管理台 + 管理 API）
cargo run -p sglink-server -- --role web      # 只起 9589（Web 客户端）
cargo run -p sglink-server -- --role all      # 三个 listener 同进程

# 指定监听地址与数据库；端口写 0 让系统分配随机端口（启动时打印实际地址）
cargo run -p sglink-server -- --role all \
  --bind-signal 127.0.0.1:9585 \
  --bind-admin 127.0.0.1:9588 \
  --bind-web 127.0.0.1:9589 \
  --db /var/lib/sglink/sglink.db

cargo run -p sglink-server -- --role signal --bind-signal 127.0.0.1:0

# 生产：用环境变量提供密钥（不要放进 argv）
export SGLINK_ADMIN_TOKEN='<32+ 字节随机串>'
export SGLINK_TURN_SECRET='<与 coturn static-auth-secret 相同的随机串>'
export SGLINK_DB_PATH='/var/lib/sglink/sglink.db'
cargo run -p sglink-server -- --role all

cargo run -p sglink-server -- --help
```

构建产物：`target/debug/sglink-server`（或 `cargo build -p sglink-server --release` 后的 `target/release/sglink-server`）。`Ctrl+C` 触发优雅退出（等 listener 最多 2 秒，超时则中止）。

启动时打印：角色、SQLite 路径、各 listener 地址，以及 TURN / 管理 API 是启用还是因未配置密钥而禁用。**SQLite 打开/初始化失败 → 打印错误，退出码 `1`，不会启动部分 listener。**

### 2.1 配置（CLI > 环境变量 > 默认值）

**v1 设置（[`ServerConfig`]，字段集保持不变）**

| 含义 | CLI | 环境变量 | 默认值 |
|---|---|---|---|
| 角色 | `--role <all\|signal\|relay\|admin\|web>` | `SGLINK_ROLE` | `all` |
| 信令 + 中继监听 | `--bind-signal <IP:PORT>` | `SGLINK_BIND_SIGNAL` | `0.0.0.0:9585` |
| 管理台监听 | `--bind-admin <IP:PORT>` | `SGLINK_BIND_ADMIN` | `0.0.0.0:9588` |
| Web 监听 | `--bind-web <IP:PORT>` | `SGLINK_BIND_WEB` | `0.0.0.0:9589` |
| relay token 有效期（秒） | `--relay-token-ttl-secs <N>` | `SGLINK_RELAY_TOKEN_TTL_SECS` | `30` |
| 第一方等第二方的超时（秒） | `--relay-pair-timeout-secs <N>` | `SGLINK_RELAY_PAIR_TIMEOUT_SECS` | `15` |

**v2 设置（[`ServerOptions`]）**

| 含义 | CLI | 环境变量 | 默认值 |
|---|---|---|---|
| SQLite 数据库文件 | `--db <PATH>` | `SGLINK_DB_PATH` | `sglink.db`（相对工作目录；`:memory:` 支持） |
| 管理 API token | —（仅 env） | `SGLINK_ADMIN_TOKEN` | 未设置 → 管理 API 关闭（`503 admin_disabled`） |
| TURN REST 共享密钥 | —（仅 env） | `SGLINK_TURN_SECRET` | 未设置 → TURN 凭据关闭（`503 turn_disabled`） |
| TURN URLs（逗号分隔） | `--turn-urls <CSV>` | `SGLINK_TURN_URLS` | `turn:9586?transport=udp` |
| TURN 凭据默认 TTL（秒） | `--turn-ttl-secs <N>` | `SGLINK_TURN_TTL_SECS` | `600`（允许 1–3600） |
| 登录会话有效期（秒） | `--session-ttl-secs <N>` | `SGLINK_SESSION_TTL_SECS` | `2592000`（30 天） |

- CLI 支持 `--flag value` 与 `--flag=value` 两种写法。`--help` / `--version` 由二进制在解析前处理。
- **密钥只从环境变量读取**（`SGLINK_ADMIN_TOKEN` / `SGLINK_TURN_SECRET`），不接受 CLI 参数，避免出现在进程列表 / shell history 里；推荐 ≥32 字节随机串（例如 `openssl rand -hex 32`）。环境变量值首尾空白会被 trim，空值视为未设置。
- `--role` 只绑定它自己的 listener；其余 bind 配置被忽略（但仍会校验格式）。DB 在所有角色下都会打开（即使 `--role web`）。
- `--role relay` 等价于 `--role signal`：v7 里中继与信令共用一个 9585/TCP listener，`/ws` 与 `/relay` 始终同时提供。
- 地址必须是 `IP:PORT` 形式（不支持主机名，如 `localhost:9585`）；测试/本地可用 `127.0.0.1:0` 拿临时端口。
- `--db` 父目录不存在时会自动创建；空路径 / 纯空白被拒绝。`:memory:` 每次启动都是全新内存库（不持久化）。
- TURN URL 必须以 `turn:` 或 `turns:` 开头，最多 512 字节；`--turn-urls` 可写多个逗号分隔（如 `turn:relay.example.com:9586?transport=udp,turns:relay.example.com:5349?transport=tcp`）。**默认值 `turn:9586?transport=udp` 不含主机名，按 v7 端口表记录；公网部署请改成实际主机名**。
- TURN TTL 1–3600 秒；`--session-ttl-secs` 必须 ≥1。空的环境变量值视为未设置。
- 非法参数 / 值 → 打印错误与用法，退出码 `2`；监听绑定失败 / SQLite 打开失败 → 退出码 `1`。

### 2.2 库 API（给集成测试 / 嵌入方）

- [`ServerConfig`]：v1 的 6 个字段（`role`、三个 bind、`relay_token_ttl`、`relay_pair_timeout`），**字段集未变**，旧的结构体字面量继续可编译。
- [`ServerOptions`]：v2 的 `db_path` / `admin_token` / `turn_secret` / `turn_urls` / `turn_ttl` / `session_ttl`，实现 `Default`（默认值同 §2.1 的二进制默认）。
- `RunningServer::start_with(config, options)`：显式传入两套设置（二进制与 `tests/v2.rs` 使用）。
- `RunningServer::start(config)`：v1 兼容入口，从当前进程环境读取 v2 设置；**当 `SGLINK_DB_PATH` 未设置时 DB 默认 `:memory:`**（避免库调用方/测试在工作目录留下 `sglink.db`）。要落盘请设 `SGLINK_DB_PATH` 或改用 `start_with`。二进制走 `ServerOptions::from_sources`，默认是 `sglink.db`。
- `ServerOptions::from_sources(args, env)` 一次性解析 v1 + v2；`ServerConfig::from_sources(args, env)` 保留旧签名（也接受 v2 参数但丢弃 v2 值）。
- `RunningServer` 访问器：`role()`、`signal_addr()` / `admin_addr()` / `web_addr()`、`db_path()`、`shutdown()`；`ServerError` 新增 `Database { path, source }` 与 `Config` 变体。
- TURN 纯函数导出：`turn_password(secret, username)`、`mint_credentials(secret, name, urls, now_unix, ttl_secs)`、`is_expired(expires_at, now_unix)`、`TurnCredentials`（供测试/客户端核对签名，见 §6）。

## 3. `/health`

三个 listener 都有 `GET /health` → `200` + `application/json`（行为与 v1 相同）：

```json
{
  "ok": true,
  "service": "sglink-server",
  "version": "0.1.0",
  "time": 1766574000,
  "uptime_secs": 12,
  "role": "all",
  "online_devices": 2
}
```

| listener | `service` | 额外字段 |
|---|---|---|
| 9585 | `sglink-server` | `online_devices`（当前信令在线设备数） |
| 9588 | `sglink-admin` | — |
| 9589 | `sglink-web` | — |

`time` 是 Unix 秒；`role` 是进程启动时的角色（`all` / `signal` / `admin` / `web`）。`/health` 永远公开，不要求 admin token。

## 4. 账号 API（9585）

统一 JSON 错误形状：`{"ok":false,"error":"<code>","message":"..."}`。成功响应带 `Cache-Control: no-store`。所有密码只以 **Argon2id** PHC 字符串存库（`argon2` 默认参数：m=19456 KiB、t=2、p=1，随机盐）；响应里从不出现密码或哈希。会话 token 是 **32 字节随机数的 64 位 hex**，DB 只存其 **SHA-256 hex**。

### 4.1 `POST /api/auth/register`

请求：`{"email":"Alice@Example.COM","username":"Alice","password":"correct horse battery"}`

- 邮箱 trim + 小写（`alice@example.com`）；用户名 trim 但保留大小写（展示用；唯一性大小写不敏感）。
- 邮箱校验（基础，不做 DNS/MX）：1–254 字节、单个 `@`、本地部分 ≤64 字节仅允许 ASCII 字母数字与 `. _ + -`、域名 ≤253 字节且必须是点分标签（字母数字与 `-`，标签不能以 `-` 开头/结尾，至少一个 `.`）。
- 用户名：3–32 个字符，仅 ASCII 字母数字与 `. _ -`。
- 密码：8–128 **字节**（其余不限制；允许空格，不 trim）。
- 注册成功即自动创建会话并返回 token（**201**）：

```json
{
  "ok": true,
  "token": "64 位十六进制（32 字节随机）",
  "token_type": "Bearer",
  "expires_in_secs": 2592000,
  "expires_at": 1769166000,
  "user": { "id": 1, "email": "alice@example.com", "username": "Alice", "created_at": 1766574000 }
}
```

| 状态 | `error` | 何时 |
|---|---|---|
| 400 | `invalid_email` / `invalid_username` / `invalid_password` | 输入校验失败 |
| 400 | `invalid_request` | JSON 结构不对 / 缺字段 / 字段类型错 |
| 400 | `invalid_json` | 空 body 或不是合法 JSON |
| 409 | `email_taken` / `username_taken` | 邮箱或用户名已被占用（**大小写不敏感**） |
| 500 | `internal_error` | SQLite / 哈希等内部错误（细节只打 stderr） |

### 4.2 `POST /api/auth/login`

请求：`{"email_or_username":"alice@example.com","password":"..."}`

- `email_or_username` 同时匹配邮箱与用户名，**大小写不敏感**。为方便调用方，也接受 `identifier`、`email`、`username` 任一字段作为别名（取第一个非空值）。
- 每个成功登录都会新建一个独立会话（新 token），旧会话不受影响。
- 成功 **200**：响应形状同注册（`ok`、`token`、`token_type`、`expires_in_secs`、`expires_at`、`user`）。
- 未知账号与密码错误**同一响应**：`401 {"ok":false,"error":"invalid_credentials","message":"email/username or password is incorrect"}`，降低账号枚举。
- 缺 identifier / 缺 password → `400 invalid_request`；JSON 非法 → `400 invalid_json`。
- **没有登录限速 / 锁定**（见 §9）；生产请用 nginx `limit_req` 或后续补应用层限速。

### 4.3 `GET /api/auth/me`

- 需要 `Authorization: Bearer <token>`。
- 200：`{"ok":true,"user":{"id":1,"email":"alice@example.com","username":"Alice","created_at":1766574000}}`
- 缺失 / 格式错 / 未知 / 过期 / 已 logout 的 token → `401 {"ok":false,"error":"unauthorized","message":"..."}`，带 `WWW-Authenticate: Bearer realm="sglink"`。只接受 `Bearer` 方案（大小写不敏感）；`Token ...`、`Basic ...` 一律 401。
- 每次成功校验会更新 `sessions.last_used_at`。

### 4.4 `POST /api/auth/logout`

- 需要 Bearer token；无 body。删除当前 token 对应的会话行；成功后该 token 立即失效。
- 200：`{"ok":true}`；无效 / 已登出 token → 401 `unauthorized`（因此重复 logout 是 401）。只撤销当前会话，不影响同账号其它会话。

### 4.5 会话生命周期

- `sessions` 行：`token_hash`（主键）、`user_id`、`created_at`、`expires_at`、`last_used_at`；TTL 由 `--session-ttl-secs` / `SGLINK_SESSION_TTL_SECS` 控制（默认 30 天）。
- **TTL 从密码哈希/校验完成之后开始算**（新会话始终拿到完整有效期）。
- 过期判断 `expires_at > now`；过期会话不再通过 `GET /me`；`create_session` 时顺手清理所有已过期行。
- 过期 / 退出只影响会话，不影响账号（可重新登录）。
- 重启后会话仍有效（token 哈希在 SQLite 中）。

## 5. 设备 API（9585，需 Bearer）

所有设备属于登录用户；**设备 id 按用户隔离**（`PRIMARY KEY (user_id, device_id)`）。别人的 `device_id` 一律按不存在处理（404），不泄露是否存在。

### 5.1 `POST /api/devices`（注册或更新 / upsert）

请求：`{"device_id":"dev-a","name":"Alice Mac","platform":"macos","app_version":"0.1.0"}`

- `device_id` 必填（也接受别名 `id`）；校验同信令：非空、≤128 字节、不含空白/控制字符。
- 可选 `name`：trim 后 1–128 字符、无控制字符；首次注册缺省为 `device_id`。
- 可选 `platform`：trim 后 ≤64 字符、无控制字符；缺省 `""`。
- 可选 `app_version`：trim 后 ≤32 字符、无控制字符；缺省 `""`。
- **upsert**：同一用户重复提交相同 `device_id` 会更新该行；未提供的可选字段**保留旧值**（不同于首次注册的默认值）。`created_at` 保留，`updated_at` 与 `last_seen_at` 更新为当前 Unix 秒。
- 200：

```json
{
  "ok": true,
  "created": true,
  "device": {
    "user_id": 1, "device_id": "dev-a", "name": "Alice Mac", "platform": "macos",
    "app_version": "0.1.0", "created_at": 1766574000, "updated_at": 1766574000,
    "last_seen_at": 1766574000, "online": false
  }
}
```

- `created`（bool）表示本次是否新建；`online` 来自信令 WebSocket 在线表（见下）。
- 错误：`401 unauthorized`；`400 invalid_device_id` / `invalid_name` / `invalid_platform` / `invalid_app_version` / `invalid_request` / `invalid_json`；`405` 其它方法。

### 5.2 `GET /api/devices`

- 200：`{"ok":true,"devices":[<device>...]}`，仅当前用户的设备；按 `last_seen_at DESC, device_id ASC` 排序。每个 device 形状同 §5.1（含 `online`）。

### 5.3 `GET /api/devices/{id}`

- 200：`{"ok":true,"device":<device>}`（仅属于当前用户）；否则 `404 {"ok":false,"error":"device_not_found","message":"..."}`。路径里的 `id` 按 URL 解码后的设备 id 匹配（不校验格式，查不到即 404）。

### 5.4 `last_seen` 与 `online` 的语义（重要）

- `last_seen_at` 目前只在 **`POST /api/devices` upsert 成功**时更新；WS 信令 `register` **不写库、不更新 last_seen**（按任务要求“先不强耦合”，保持 v1 WS 行为）。
- `online` 是**旁路推断**：`device_id` 当前是否出现在内存信令在线表（即是否有 WS 连接 `register` 了同一个 id）。它**不验证 WS 连接的身份**；任何人可以在 `/ws` 注册任意 `device_id`，因此 `online` 只表示“有人用这个 id 在线”，不等于“设备主人已认证在线”。
- 当前没有 `DELETE /api/devices/{id}`、分组、信任标记等；后续可加。

## 6. TURN 临时凭据（coturn REST 风格，9585）

### 6.1 `POST /api/turn-credentials`（公开但限速）

- **无需 Bearer**（按方案：TURN 是最后一级回落，客户端可能尚未登录；公开但限速）。**配置 `SGLINK_TURN_SECRET` 前返回 `503 turn_disabled`**。
- 请求体可空、`{}` 或 `{"name":"alice","device_id":"dev-a","ttl_secs":300}`：
  - 名字优先级：`name` > `device_id` > 随机（`sglink-<16 位 hex>`）。名字 1–64 字节，仅 ASCII 字母数字与 `. _ -`（**不能含 `:`**，避免 `<expiry>:<name>` 歧义）。
  - `ttl_secs` 可选；缺省取 `--turn-ttl-secs`（默认 600）；范围 **1–3600**，否则 `400 invalid_ttl`。
  - 非法名字 `400 invalid_name`；JSON 结构错 `400 invalid_request`；不是 JSON `400 invalid_json`；仅 POST（其它方法 405）。
- 200：

```json
{
  "ok": true,
  "username": "1766574600:alice",
  "password": "PCD++NhbVgx17+CEIAyy5f8jVb4=",
  "urls": ["turn:9586?transport=udp"],
  "ttl": 300,
  "expires_at": 1766574600
}
```

- **算法**（与 coturn `use-auth-secret` / `static-auth-secret` 一致）：

```text
expires_at = now_unix + ttl
username   = "<expires_at>:<name>"
password   = base64( HMAC-SHA1( secret, username ) )   # 标准 Base64，带 padding
```

  `secret` = `SGLINK_TURN_SECRET`（与 coturn 的 `static-auth-secret` 相同）。`urls` 原样来自配置。
- **过期逻辑**：`expires_at` 是 coturn 校验的过期 Unix 秒；`is_expired(expires_at, now) = now >= expires_at`（边界与 coturn 一致）。服务端签发后不再跟踪单个凭据；coturn 按 `expires_at` 拒绝过期用户名。`ttl_secs` 越小过期越快。
- **限速**：按 TCP 对端 IP 滑动窗口 **30 请求 / 60 秒**（进程内，`TURN_RATE_LIMIT` / `TURN_RATE_WINDOW` 常量）；超限 `429 {"ok":false,"error":"rate_limited",...}` + `Retry-After: <1..60>` 秒。配置 secret 后的每次请求（含畸形请求）都计入预算；未配置 secret 时先返回 503、不计入。**在 nginx 反代之后，对端 IP 是 nginx 的地址** → 所有客户端共享 30/分钟，除非在该层做 real-IP/限速；限速状态重启即清零，也没有按账号/全局的 TURN 配额。
- 示例验证 / 手工签发（与 `turn_password` 等价）：

```bash
secret='<SGLINK_TURN_SECRET>'; username='1700000600:alice'
printf '%s' "$username" | openssl dgst -sha1 -hmac "$secret" -binary | base64
# → PCD++NhbVgx17+CEIAyy5f8jVb4=   （secret=test-turn-secret 的已知向量，仅测试用）
```

- **coturn 侧**（部署不在本 crate，仅配置提示）：`use-auth-secret`、`static-auth-secret=<同 secret>`、`realm=<realm>`；9586/UDP 的 multiplex-peer 补丁、`--no-tcp`（避免占 9585/TCP）见 v6/v7 文档。本 crate **不启动 coturn、不代理 TURN 数据**，只签发凭据。
- 测试辅助：`sglink_server::turn_password` / `mint_credentials` / `is_expired` / `TurnCredentials` 是纯函数；`tests/v2.rs` 用独立的 HMAC-SHA1 计算交叉验证，并验证 TTL 过期与已知向量。

## 7. SQLite 持久化

- 文件路径：`--db` > `SGLINK_DB_PATH` > `sglink.db`（相对进程工作目录）。父目录自动创建；支持 `:memory:`（仅测试/临时）。打开时执行 `PRAGMA foreign_keys=ON; busy_timeout=5000; journal_mode=WAL; synchronous=NORMAL`，随后 `CREATE TABLE IF NOT EXISTS` 建表。
- 表结构（`src/db.rs` 的 `SCHEMA`）：

| 表 | 主要列 | 说明 |
|---|---|---|
| `users` | `id` INTEGER PK AUTOINCREMENT、`email`、`username`（均 `COLLATE NOCASE UNIQUE`）、`password_hash`、`created_at` | 邮箱存小写；用户名唯一性大小写不敏感 |
| `sessions` | `token_hash` TEXT PK、`user_id` FK→users ON DELETE CASCADE、`created_at`、`expires_at`、`last_used_at` | 只存 token 的 SHA-256 hex；有 `user_id` / `expires_at` 索引 |
| `devices` | `user_id`、`device_id`、`name`、`platform`、`app_version`、`created_at`、`updated_at`、`last_seen_at`；PK `(user_id, device_id)`；FK→users ON DELETE CASCADE | 有 `last_seen_at` 索引 |

- 一个进程一个 `Store`（`Mutex<rusqlite::Connection>`，单连接、写事务串行化）。WAL 允许之后加读连接；当前没有连接池。
- **重启后持久**：账号（Argon2 哈希）、会话（token 哈希 + 过期时间）、设备（全部字段）都保留；`tests/v2.rs::sqlite_state_survives_a_server_restart` 用临时文件库重启 `RunningServer` 验证（旧 Bearer 仍有效、密码可登录、设备/统计仍在、唯一约束仍在）；测试还直接读库确认 `password_hash` 是 `$argon2id$...`、库里没有明文密码/原始 token。
- **不持久**：在线设备表（WS 连接）、relay token 表、TURN 限速计数；重启即清空。
- **迁移**：只有 `CREATE TABLE IF NOT EXISTS`，尚无 schema 版本号 / 迁移框架。升级表结构前需要补迁移（或手工迁移）；旧 v1 没有数据库文件，所以首次启动即创建 v2 表。
- 损坏 / 不可写 / 目录不可创建 → 启动失败（`ServerError::Database`，二进制退出码 1）。运行时 SQL 错误 → 500 `internal_error`，细节打 stderr。
- 备份/权限：数据库文件未加密，包含邮箱、用户名、密码哈希、设备信息、会话哈希；请用系统权限限制文件访问（并按需备份 `sglink.db` 与 WAL）。不要把 `--db` 指向公共可写目录。

## 8. 9585 信令：`GET /ws`（v1 行为不变）

WebSocket，**JSON 文本帧**，每条客户端消息得到一条服务端回复（`signal` 额外转发给目标）。`data` 原样转发，服务端不解释（可放 WebRTC SDP/ICE 或自己的互联帧）。**当前 WS 不要求登录 token**，也不校验 `device_id` 归属（见 §10）。

### 8.1 客户端 → 服务端 / 回复

| 请求 | 成功回复 | 说明 |
|---|---|---|
| `{"type":"register","device_id":"alice"}` | `{"type":"ack","op":"register","device_id":"alice","connections":1}` | 把当前连接登记为 `alice`；`connections` 是该设备当前连接数 |
| `{"type":"lookup","device_id":"bob"}` | `{"type":"lookup_result","device_id":"bob","online":true,"connections":1}` | 查询在线设备；不在线 → 错误 `device_not_found` |
| `{"type":"signal","to":"bob","data":<任意 JSON>}` | 发送方：`{"type":"ack","op":"signal","to":"bob","delivered":1}`；接收方（所有在线连接）：`{"type":"signal","from":"alice","to":"bob","data":<原样>}` | 要求本连接已 `register`；目标不在线 → 错误 `device_offline` |
| `{"type":"unregister"}` 或 `{"type":"unregister","device_id":"alice"}` | `{"type":"ack","op":"unregister","device_id":"alice"}` | 解除本连接的注册；带 `device_id` 时必须等于本连接当前注册的 id |

### 8.2 错误消息

统一形状：`{"type":"error","code":"...","message":"...", ...}`，可能附带 `op`、`device_id` / `to`。

| `code` | 何时 |
|---|---|
| `invalid_json` | 文本帧不是合法 JSON |
| `invalid_request` | 缺字段 / 字段类型错 / `device_id` 不合法（空、>128 字节、含空白或控制字符） |
| `unknown_type` | `type` 不是 `register` / `lookup` / `signal` / `unregister` |
| `not_registered` | 未注册就发 `signal`，或 `unregister` 时本连接没有对应注册 |
| `device_not_found` | `lookup` 的设备不在线（含从未注册、已 unregister、已断开） |
| `device_offline` | `signal` 的目标设备不在线 |
| `unsupported_binary` | 在 `/ws` 发了二进制帧（信令只收 JSON 文本） |

### 8.3 语义

- **同一 `device_id` 允许多条 WS 连接**（多端 / 重连）：后注册的 `connections` 递增；`signal` 会发给该设备的所有连接，`delivered` 是成功入队的连接数。
- 同一连接**重复 `register` 同一 `device_id`**：幂等；**改注册另一个 `device_id`**：先解除旧的，再注册新的。
- `unregister` 或 WS 断开只移除**本连接**；最后一条连接消失时设备立即离线。
- 心跳：客户端可发 WS Ping，axum 自动回 Pong；没有业务层心跳。
- `/ws` **不写数据库、不关联 `users`/`devices` 表**；`online` / `online_devices` 只来自该内存表。

## 9. 9585 自研 TCP 中继（L3）：`/relay` + `POST /api/relay-token`（v1 行为不变）

对应 v7 L3（原生 App 在 L2 P2P 失败后走的自研 TCP 中继）。流程：API 发短时 token → 双方带同一 token 连 `/relay` → 服务器配对 → 双向转发字节。**token 一次性、短时、内存态**。

### 9.1 发 token：`POST /api/relay-token`

请求体可为空、`{}` 或 `{"device_id":"alice"}`（可选，仅校验+回显，不要求在线）：

```json
{
  "ok": true,
  "token": "3f9c...（32 位十六进制，16 字节随机数）",
  "relay_path": "/relay?token=3f9c...",
  "expires_in_secs": 30,
  "pair_timeout_secs": 15,
  "device_id": null
}
```

- 200 成功；`400 {"ok":false,"error":"invalid_json"|"invalid_request","message":"..."}`；其它方法 `405`。
- **任何调用者都可签发 token**（无鉴权/限流，见 §10）；`device_id` 只是备忘字段，不绑定 token 或账号。

### 9.2 连中继：`GET /relay?token=<token>`（WebSocket）

1. 信令/API 拿到 token 后，双方各自连 `ws://<host>:9585/relay?token=<token>`（TLS 后 `wss://`）。
2. **第一个**连入的连接进入等待；**第二个**带同一 token 连入即配对成功，开始双向转发。
3. 配对后：**Binary 帧原样双向转发**；Text 帧也原样转发；Ping/Pong 不转发。**服务端不会额外发 "ready" 文本帧**。
4. **一方 Close / 断开 / 出错 → 服务端向另一方发 Close 并关闭两边**。
5. 先连的一方在等待期间可以先发帧：帧留在缓冲里，配对后转发。
6. token 规则：一次性；第一方必须在签发后 `token_ttl`（默认 30s）内连入，过期 → `relay_token_expired`；第二方必须在第一方连入后 `pair_timeout`（默认 15s）内连入，超时 → 第一方收到 `relay_pair_timeout`，token 作废；第一方已在等待时不再检查签发 TTL。
7. 失败时：WS 升级成功后服务端先发一条错误文本帧，再发 Close：

```json
{"type":"error","code":"relay_token_invalid","message":"relay token is unknown, already used, or was cancelled"}
```

| `code` | 何时 |
|---|---|
| `relay_token_invalid` | token 未知 / 已用过 / 已取消 / 超时后作废 |
| `relay_token_expired` | token 签发后超过 `token_ttl` 才第一次连入 |
| `relay_pair_timeout` | 第一方在 `pair_timeout` 内没等到第二方；或第二方到达时第一方已放弃 |
| `missing_token`（HTTP 400，不是 WS 错误帧） | `/relay` 没带 `?token=`（WS 握手直接 400，不升级） |

> 非法 token 仍会完成 WS 升级（HTTP 101），随后收到错误文本帧并被 Close；`?token` 缺失则是握手 HTTP 400。

## 10. 9588 管理 API + 管理台

### 10.1 鉴权

- `SGLINK_ADMIN_TOKEN` 未设置/为空 → **`/api/admin/*` 全部返回 `503 {"ok":false,"error":"admin_disabled","message":"..."}`**（管理台 HTML 与 `/health` 仍 200；页面本身不含数据）。设置了但请求没带/带错 token → `401 {"ok":false,"error":"admin_unauthorized"}`，带 `WWW-Authenticate: Bearer realm="sglink-admin"`。
- 接受两种请求头（任一匹配即可）：`Authorization: Bearer <token>` 或 `X-Admin-Token: <token>`。比较用常量时间逐字节比较。token 只在环境变量里（无 CLI 参数、无默认值、不落库、不打印日志）。
- 简单请求头认证无会话/过期/轮换：token 是共享静态密钥；没有多管理员账号、角色、审计。修改 token 需重启进程。

### 10.2 `GET /api/admin/stats`

```json
{
  "ok": true,
  "users": 2,
  "devices": 3,
  "online_devices": 1,
  "active_sessions": 2,
  "turn_configured": true,
  "admin_configured": true,
  "role": "all",
  "time": 1766574000,
  "uptime_secs": 42
}
```

- `users`：账号总数；`devices`：全部已注册设备数（所有用户）；`online_devices`：**本进程**信令在线设备数；`active_sessions`：`expires_at > now` 的会话数；`turn_configured` / `admin_configured`：对应密钥是否配置；`time` / `uptime_secs`。
- **多进程注意**：`online_devices` 来自本进程内存。`--role all` 或单进程同时挂 9585+9588 时准确；`--role signal` 与 `--role admin` 拆进程时，admin 进程看不到 signal 进程的在线表，`online_devices` 恒为 0（后续需共享状态 / 查询 signal）。用户、设备、会话数来自共享 SQLite（分进程时也一致，DB 文件需可并发访问）。
- **`online_devices` 与设备 `online` 都是未认证的 WS 在线表推断**（见 §5.4 / §8）。

### 10.3 `GET /api/admin/users`

`{"ok":true,"users":[{"id":1,"email":"alice@example.com","username":"Alice","created_at":1766574000,"device_count":2,"active_sessions":1}]}`（按 `id` 升序；**从不返回密码哈希**；`active_sessions` 只计未过期会话）。

### 10.4 `GET /api/admin/devices`

`{"ok":true,"devices":[{ ...device 字段（user_id, device_id, name, platform, app_version, created_at, updated_at, last_seen_at）, "email":"alice@example.com", "username":"alice", "online":true}]}`（按 `last_seen_at DESC, device_id ASC`）。`online` 是实时 WS 在线推断；同样不泄露密码哈希。

### 10.5 管理台页面（`GET /`、`GET /admin`，9588）

- 单文件内联 HTML/CSS/JS，**无外部 CDN / 字体 / 图片**；响应头带 `Content-Security-Policy`（`default-src 'self'`、内联 script/style、`connect-src 'self'`、`frame-ancestors 'none'`）、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`、`Cache-Control: no-store`。
- 页面：admin token 输入框（`type=password`，**只保存在 JS 变量里，不写 localStorage/sessionStorage、不写 cookie**）+「连接 / 刷新」按钮；用 `Authorization: Bearer` 拉 `/api/admin/stats`、`/api/admin/users`、`/api/admin/devices`；展示 4 张统计卡（用户数 / 设备数 / 在线设备数 / 活跃会话）与用户、设备两张表；401 / 503 / 网络错误显示在状态栏；全部用 `textContent` 渲染（不用 `innerHTML` 插数据，避免 XSS）。
- 页面公开可访问（不含数据），数据只在 token 校验通过后经管理 API 返回；**生产请让 9588 走 nginx TLS**（否则 token 明文过网）。
- v1 的“占位”文案已替换为真实管理台（`tests/server.rs` 中对应的 title 断言随之更新为 `SgLink 管理台` + `/api/admin/stats` 引用）。

### 10.6 9589 Web 客户端（WP9a，真页面）

- `GET /` 与 `GET /app` 返回 `apps/web-v7/index.html`（标题 `SgLink · Web 客户端`）；`GET /app.js`、`GET /app.css`（别名 `/styles.css`）、`GET /favicon.svg` 返回静态资源；`GET /health` 仍返回 `{"service":"sglink-web",...}`；其余路径 404。
- 文件是纯静态（`apps/web-v7/{index.html,styles.css,app.js,favicon.svg}`，无构建步骤）；`pages.rs` 用 `include_str!` 内嵌进二进制，**运行时不需要 `apps/web-v7/` 存在**；改页面后重新 `cargo build -p sglink-server` 即可。
- HTML 响应头：`Cache-Control: no-store`、CSP、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`。CSP 为 `default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' http: https: ws: wss:; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`（`connect-src` 需允许同 host 9585 的跨源 API/WS 以及 `?server=` 覆盖）；静态资源 `Cache-Control: no-cache`。
- 页面功能：自动生成 9 位设备 ID 并 `/ws` `register`（无需登录）；登录/注册（`POST /api/auth/register` / `/api/auth/login`，Bearer 仅保存在内存）；设备列表（`GET /api/devices`，可 `POST /api/devices` 登记本机）；按设备 ID 连接（`lookup` 预检 → L2 WebRTC `rtc_offer`/`rtc_answer` → `sglink` DataChannel 文本/二进制收发 → 失败后 L4 TURN 凭据 `/api/turn-credentials` + `"level":"turn"`）；断开/错误/超时提示。浏览器不支持 L3 自研 TCP 中继。
- 协议与 `sglink-flow` 一致（`device_id` 字典序较小者 offerer、非 trickle SDP、L2 不带 `level`、L4 带 `"level":"turn"`、DataChannel 标签 `sglink`）；页面默认把 9585 推导为「同 host、9585 端口」，可用 `?server=host:port` 覆盖。详见 [apps/web-v7/README.md](../../../apps/web-v7/README.md)。
- 新增 `tests/web.rs`（2 个）验证静态页/资源/头/CSP/404；原有 `tests/server.rs`、`tests/v2.rs` 的 9589 占位文案断言改为真实客户端标题与资源引用。

### 10.7 9585 `/api/*` CORS（给 9589 页面用）

- `signal.rs` 的 `api_cors` 中间件只作用于路径以 `/api/` 开头的请求：普通响应加 `Access-Control-Allow-Origin: *`；`OPTIONS` 预检在路由前直接返回 `204 No Content`，带 `Access-Control-Allow-Methods: GET, POST, OPTIONS`、`Access-Control-Allow-Headers: Authorization, Content-Type`、`Access-Control-Max-Age: 600`。
- 使用 `*` 而不是回显 Origin：API 只用显式 `Authorization: Bearer`，不使用 Cookie/环境凭据，故无需 `Allow-Credentials`；`/ws`、`/relay` 的 WebSocket 升级不受 CORS 影响，也不加这些头；`/`、`/health`、管理路由不加 CORS 头。
- 401/400/409 等错误响应同样带 `ACAO: *`（浏览器才能读到错误 JSON）；`WWW-Authenticate` 保留。`tests/web.rs` 覆盖预检、跨源注册 → 带 Bearer 的 `POST/GET /api/devices` 全链路；既有测试不受影响（仅在 `/api/*` 上新增响应头）。
- 安全注意：`*` 允许任意站点调用 9585 的公开 API（注册/登录/TURN 凭据本来就公开；设备 API 仍需 Bearer）；如未来加 Cookie 会话应改为回显指定 Origin 并加 `Vary: Origin`。

## 11. 与 v7 端口方案的对应

| v7 项 | 本 crate 状态 |
|---|---|
| **9585/TCP 信令 WSS `/ws`** | ✅ 明文 WS `/ws`（TLS 由 nginx 终止），设备注册 / 查找 / 信号转发 / 断开清理 |
| **9585/TCP 自研 TCP 中继 `/relay`（L3）** | ✅ 同端口 `/relay`，短时一次性 token 配对，双向转发二进制帧 |
| **9588/TCP 管理台** | ✅ 真实管理台 HTML + 管理 API（`/api/admin/stats|users|devices`，admin token 保护）+ `/health` |
| **9589/TCP Web 客户端** | ✅ 真 Web 客户端（登录/设备/WebRTC 会话，`apps/web-v7/`）+ 静态资源 + `/health`；L2 已与 `sglink-flow` 示例互通验证（`tests/web.rs` + headless Chrome） |
| 账号（邮箱+用户名）/ 会话 / 设备档案 | ✅ SQLite + Argon2id + Bearer 会话 + 设备 upsert/列表/查询 |
| TURN 临时凭据（REST 风格） | ✅ `POST /api/turn-credentials`（HMAC-SHA1，公开+限速，需 `SGLINK_TURN_SECRET`） |
| 9585/UDP STUN + TURN 控制 | ❌ 不在本 crate（部署 coturn，`--no-tcp` 避免占 9585/TCP） |
| 9586/UDP TURN 中继（multiplex-peer 补丁） | ❌ 不在本 crate（凭据由本服务签发，中继由 coturn 承担） |
| 50000–60000/UDP 按需标准 TURN 池 | ❌ 默认不开 |
| 9587/TCP+UDP 被控端局域网直连（L1） | ❌ 客户端侧，不在服务端 |
| WebRTC 候选交换 / 连接码握手 / 首次确认 | 🟡 Web 客户端已用 `signal.data` 承载 SDP/ICE（`rtc_offer`/`rtc_answer`，L4 带 `level:"turn"`）；连接码握手/首次确认仍待后续 |

### 11.1 TLS：nginx 反代（示意，未在本轮实测）

公网 nginx 在 9585 终止 TLS，再反代到只监听回环的进程。注意 nginx 与后端不要绑同一个 `IP:PORT`（例如 nginx 绑公网 IP 的 9585，后端 `--bind-signal 127.0.0.1:9585`；或换端口）。

```nginx
server {
    listen 9585 ssl;
    server_name sglink.example.com;
    ssl_certificate     /etc/ssl/sglink/fullchain.pem;
    ssl_certificate_key /etc/ssl/sglink/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:9585;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_read_timeout 1h;   # 信令 / 中继 WS 长连接
    }
}
```

9588 / 9589 同理（各自 `listen 9588 ssl` / `listen 9589 ssl` 并反代到对应后端端口）。上线前需实测 nginx 对 `/ws`、`/relay` 的 Upgrade 转发与超时。**反代后 TURN 限速看到的对端是 nginx 地址**，需要在 nginx 层按真实客户端 IP 限速或配置 real-IP 后再评估。

## 12. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p sglink-server
cargo clippy -p sglink-server --all-targets -- -D warnings
cargo fmt -p sglink-server -- --check
```

**共 34 个测试**（v1/v2 32 个保留 + WP9a 新增 2 个）：

- `tests/config.rs`（7 个，纯单测）：v1 默认值/优先级/别名/非法值 6 个 + v2 `ServerOptions`（env/CLI 优先级、token/secret 只来自 env、URL 校验、TTL 范围、默认值）1 个。
- `tests/server.rs`（9 个，v1 端到端，全部保留）：health / 页面（9588 断言更新为真实管理台标题 + API 引用，9589 断言更新为真实 Web 客户端标题 `SgLink · Web 客户端` + `/app.js`/`/app.css` 引用）、角色 listener、WS 信令全部语义与错误码、relay 配对/转发/TTL/超时/一次性。使用 `RunningServer::start`（默认 `:memory:` DB，不落盘）。
- `tests/v2.rs`（9 个，新端到端，均用临时/内存库、`127.0.0.1:0`）：
  1. `auth_register_login_me_and_validation`：注册 201/token/用户视图；`/me`；邮箱/用户名大小写不敏感登录；错密码/未知账号 401；重复邮箱/用户名（含大小写）409；非法输入 400；被拒绝的注册不产生账号。
  2. `sessions_expire_and_logout`：logout 只撤销当前会话、重复 logout 401、登出后仍可重新登录。
  3. `sessions_expire_after_the_configured_ttl`：1 秒 TTL 会话先有效后过期（401），账号仍可重新登录。
  4. `devices_are_owned_upserted_and_validated`：注册/更新保留字段、`id` 别名、仅见自己的设备、他人设备 404、跨用户同 `device_id` 隔离、输入校验。
  5. `admin_api_requires_token_and_reports_stats_users_and_devices`：Bearer / `X-Admin-Token` / 缺/错 token；统计；用户/设备列表无密码哈希；WS 在线 → `online_devices` 与设备 `online` 变化，断开归零；admin API 不在 9585。
  6. `admin_console_is_self_contained_and_admin_api_can_be_disabled`：`/`、`/admin` 页面含 token 输入框与三个 API 调用、无外部 URL、CSP 头；未配置 token 时三个 API 503 `admin_disabled`；`/health`、9589 真 Web 客户端标题、9585 health 不变。
  7. `turn_credentials_match_coturn_rest_hmac_and_ttl`：已知 secret 独立 HMAC 校验、默认/自定义 name、`device_id`、TTL 范围、1 秒凭据过期、非法输入、405；纯函数已知向量与过期边界。
  8. `turn_endpoint_is_disabled_without_secret_and_rate_limited`：未配置 secret 503；30 次后 429 + `Retry-After`，限速先于 body 校验。
  9. `sqlite_state_survives_a_server_restart`：临时文件库（含嵌套目录）重启；旧 token / 密码 / 设备 / 统计 / 唯一约束保留；直接读库确认 Argon2 哈希、token 哈希、无明文。
- `tests/web.rs`（2 个，WP9a 新增）：
  1. `web_client_serves_real_page_and_embedded_assets`：`/`、`/app` 的 HTML 标题/资源引用/CSP/安全头；`/app.js`（协议、API、WebRTC 关键字，`text/javascript`）；`/app.css` 与 `/styles.css` 别名；`/favicon.svg`；`/health`；`/does-not-exist` 等 404；不再含占位文案。
  2. `api_cors_allows_browser_preflight_and_cross_origin_requests`：`OPTIONS /api/{auth/register,auth/login,devices,turn-credentials}` → 204 + `ACAO: *` + 允许 `Authorization, Content-Type`；跨源 401/201/200 响应带 `ACAO: *`；跨源注册 → 带 Bearer 的 `POST /api/devices` → `GET /api/devices`；`/`、`/health`、未知路径不含 CORS 头。
- 单元测试（lib 内 7 个）：Argon2 往返/错密码/随机盐；邮箱/用户名/密码校验；token 随机性与哈希；TURN 已知 HMAC-SHA1 向量；TTL/过期边界与饱和；限速器窗口；TURN name 校验。
- WS 客户端用 `tokio-tungstenite 0.29`；HTTP 用测试内原始 `TcpStream` 客户端；密码哈希测试在 debug 构建下较慢（Argon2 默认参数），整套测试在本机约十几秒。
- 依赖：新增 `rusqlite`（bundled，自带 SQLite C 源码）、`argon2 0.6`、`hmac`（workspace）、`sha1`、`sha2`（workspace）、`base64`；dev 新增 `tempfile`。

## 13. 安全提示 / 已知限制

这是面向自托管的 **v2 服务端**，比 v1 骨架多账号/持久化/管理台，但仍不是开箱即用的公网生产服务：

- **WS 身份未绑定账号**：`/ws` 的 `register` 无 token / 无 Ed25519 challenge-response，任何人可注册任意 `device_id` 收发 `signal`；`online` / `online_devices` 只是未认证在线表。设备 API 的归属校验（Bearer）不覆盖 WS。上线前应把 WS `register` 与 Bearer 会话/设备公钥绑定。
- **登录/注册无应用层限速**（无验证码、无锁定、无失败次数限制）；建议 nginx `limit_req` / fail2ban。注册返回 `email_taken`/`username_taken` 会暴露账号是否存在（可用统一 4xx 文案缓解）。
- **admin token 是共享静态密钥**：无管理员账号体系、无审计/操作日志、无 token 轮换/失效列表、无细粒度权限；泄漏即全部管理 API 可用。管理台无外部资源、CSP 限制较严，但页面与服务若走明文 HTTP，token 可被链路窃听 → **必须前置 TLS**。
- **TURN 端点公开**：任何能访问 9585 的调用方可按限速（30/min/IP，进程内）领取凭据；凭据在 TTL 内可经 coturn 中继流量，无法按账号追溯/吊销；TTL 上限 3600 秒。请设强随机 `SGLINK_TURN_SECRET`（与 coturn 一致），必要时在 nginx / 防火墙限制来源或加账号绑定；反代后限速会按代理 IP 合并计算。
- **SQLite**：单连接 + `Mutex`；Argon2 在 async handler 里同步执行（debug 构建尤其慢），高并发注册/登录会占住 tokio worker；生产需考虑 `spawn_blocking` / 信号量 / 连接池。文件未加密；无自动迁移；无备份；WAL 文件需与主库一起保留。
- **会话 token**：随机 256-bit、只存 SHA-256；但无 refresh/rotation、无“登出全部”、无管理员强制下线；默认 30 天较长，可按部署调短 `--session-ttl-secs`。logout 仅删当前 token 会话。
- **无密码重置 / 邮箱验证 / 改密 / 删号 / 禁用 / 注销**；`users` 没有 `disabled` 列（登录错误里的“禁用”只是预留说法，当前不存在该功能）。
- **设备 API** 无删除/分组/信任标记；`last_seen_at` 仅由 `POST /api/devices` 更新，WS 在线不更新；`online` 可能被任意 WS `register` 伪造。
- **CORS 已放开（`/api/*` → `Access-Control-Allow-Origin: *`）**：9589 Web 客户端可跨源调用 9585 API。API 不使用 Cookie（Bearer 显式携带），故 `*` 无凭据泄露风险；但任意站点也能调用公开端点（注册/登录/TURN 凭据，仍受限速），生产如需限制来源应在 nginx 层做 Origin 白名单或以后改为回显指定 Origin。
- **9589 Web 客户端（WP9a）的验证边界**：真实 STUN 9585/UDP 与 coturn 9586/UDP 联调未做；L4 TURN 成功路径未验证（只验证了未配置 TURN 时 503 的报错）；Chrome↔webrtc-rs L2 互通测试用了 `--disable-features=WebRtcHideLocalIpsWithMdns`（默认 mDNS 混淆未验）；浏览器无 L3；仅 Chrome 150 headless；详见 [apps/web-v7/README.md](../../../apps/web-v7/README.md) §7.4。
- **在线统计跨进程**：拆 `--role signal` / `--role admin` 时 `online_devices` 为 0（仅本进程内存）；DB 可由多进程共享但需注意 SQLite 并发写。
- **无结构化日志 / 指标 / 审计**：只有启动日志、stderr 错误与 `/health`；无请求日志（不会打印 token/密码）。
- 无 UDP STUN/TURN（9585/UDP、9586/UDP）、无 coturn 补丁、未在真实 TLS/nginx 下实测；TURN 默认 URL 不含主机名，部署必改。
- WS 消息上限沿用 axum 默认（单帧 16 MiB / 单消息 64 MiB）；大帧请自行分片。
- 限速器、在线表、relay token 都在内存；重启清空。过期会话只在 `create_session` 时清理（过期后本来也无效，读取不会返回）；relay 过期 token 在下次 `issue_token` 时顺带清理，无后台清理任务。
- 未知账号登录不执行 dummy Argon2（时间差可被用来区分“账号不存在”与“密码错误”的耗时，虽然响应相同）；若需要强抗枚举可后续补固定耗时校验。
- **未验证**：真实公网 coturn 联调、nginx TLS/WSS 实测、大并发/长时间运行压测、跨进程 admin 在线统计。

## 14. 文件结构

```text
packages/domain/sglink-server/
├── Cargo.toml
├── README.md
├── src/
│   ├── main.rs      # 二进制：--help/--version → ServerOptions::from_sources → start_with → 等 Ctrl+C → shutdown
│   ├── lib.rs       # 导出 ServerConfig / ServerOptions / Role / RunningServer / ServerError / TURN 纯函数
│   ├── config.rs    # v1 ServerConfig + v2 ServerOptions（env + CLI 解析、默认值、校验）
│   ├── server.rs    # 打开 DB/共享状态、绑定 listener、角色选择、优雅退出、ServerError
│   ├── state.rs     # AppState：signal/relay/store/turn/role/started_at/admin_token/session_ttl
│   ├── api.rs       # JSON 错误/成功响应、Bearer 解析、常量时间比较、device_id 校验、随机 hex
│   ├── db.rs        # SQLite schema、users/sessions/devices 查询（rusqlite，单连接 + Mutex）
│   ├── auth.rs      # /api/auth/*：Argon2id 哈希、注册/登录/me/logout、require_user
│   ├── devices.rs   # /api/devices*：upsert/列表/单查 + online 视图
│   ├── admin.rs     # /api/admin/*：admin token 校验、stats/users/devices
│   ├── turn.rs      # TURN REST 纯函数 + 限速器 + /api/turn-credentials
│   ├── signal.rs    # /ws 信令、/api/relay-token、/relay WS、/health、/ 路由表；合并 auth/devices/turn 路由 + /api/* CORS 中间件
│   ├── relay.rs     # relay token 表与配对状态（一次性 token、TTL、pair timeout）
│   └── pages.rs     # 9588 管理台 HTML + /health + 合并 admin 路由；9589 静态 Web 客户端（include_str! apps/web-v7/*）
└── tests/
    ├── config.rs    # v1 + v2 配置纯测试（7）
    ├── server.rs    # v1 端到端（9，保留）
    ├── v2.rs        # v2 端到端：账号/会话/设备/管理/TURN/持久化（9）
    └── web.rs       # WP9a：9589 真页面/资源 + 9585 /api CORS（2）

apps/web-v7/         # 9589 静态 Web 客户端（index.html / styles.css / app.js / favicon.svg / screenshots）
packages/core/sglink-flow/examples/web_peer.rs  # 可选：L2 互通示例（Rust FlowClient 对端）
```

## 15. 后续（本次未做）

1. **WS 与账号/设备绑定**：`register` 接受 Bearer 或设备挑战响应；`last_seen` 在 WS 上线时更新；首次确认/可信设备/连接码 challenge-response（配合 WP2）。
2. 账号完善：邮箱验证、密码重置/改密、管理员禁用/删除、登录失败限速/锁定、会话列表/强制下线、token 轮换。
3. SQLite 迁移版本管理、备份/归档、`spawn_blocking` 或连接池；`online_devices` 跨进程共享（例如 admin 向 signal 查询或共享内存/Redis）。
4. 管理台增强：分页/搜索、审计日志、TURN 使用统计、公告/准入密钥；9588 管理台与 9589 Web 客户端的登录态统一（同源/SSO）。
5. TURN 实操：coturn 部署（9585/UDP STUN + 9586/UDP multiplex-peer 补丁）、真实 relay 联调、按账号限额与吊销策略。
6. Web 客户端后续（WP9a 已落地 9589 真页面 + L2 互通）：真实 STUN 9585/UDP 与 coturn 9586/UDP 联调（验证 L4 TURN 成功路径）、TURN/TCP 或 TURN/TLS 兜底（UDP 全封时）、默认 mDNS 混淆下的 Chrome↔webrtc-rs 互操作、音视频/输入注入、移动端浏览器。
7. 结构化日志 / 指标 / 请求限流 / 安全头统一中间件；L3 复用 `sglink-interconnect` 的 Media/Input/Chat 帧格式对接（当前转发裸字节，帧语义由客户端约定）。
