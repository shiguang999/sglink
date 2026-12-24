<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-server

> SgLink Rust 服务端（WP4 骨架）：**9585/TCP 信令 + 自研 TCP 中继**，**9588 管理台占位**，**9589 Web 客户端占位**，一个二进制按角色启动。
> 对应 [连接与端口方案 v7](../../docs/连接与端口方案-v7-四级回落.md)、[开发计划 v8 · WP4](../../docs/计划-v8-实施计划.md)、[技术框架选型 v5 §3.5](../../docs/技术框架选型-v5-全平台与音视频.md)。
> 许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 端口 | 服务 | 角色 / listener | 路由 |
|---|---|---|---|
| **9585/TCP** | 信令 + 自研 TCP 中继（v7 L3） | `--role signal`；`relay` 是它的别名 | `GET /health`、`GET /ws`、`GET /relay?token=...`、`POST /api/relay-token`、`GET /`（路由表） |
| **9588/TCP** | 管理台占位 | `--role admin` | `GET /`、`GET /admin`（同一占位 HTML）、`GET /health` |
| **9589/TCP** | Web 客户端占位 | `--role web` | `GET /`、`GET /app`（同一占位 HTML）、`GET /health` |

- **TLS 由 nginx 终止**；本进程只监听明文 HTTP/WS（`ws://`），公网对应 `wss://`。
- 9585/TCP **同端口按路径分流**：`/ws` 信令、`/relay` 中继（v7 §0.2、§2 L3）。
- 运行状态全在内存：在线设备表、relay token 表；重启即丢。**不含账号、权限、持久化**。
- v7 里 **9585/UDP 的 STUN/TURN 控制**、**9586/UDP 的 TURN 中继**（coturn multiplex-peer 补丁）不在本 crate；后续接入。50000–60000/UDP 默认未启用。9587/TCP+UDP 是客户端侧（被控端局域网直连），也不在服务端。

## 2. 构建 / 启动

```bash
export PATH="$HOME/.cargo/bin:$PATH"

# 默认：role=all，监听 0.0.0.0:9585 / 0.0.0.0:9588 / 0.0.0.0:9589
cargo run -p sglink-server

# 按角色拆进程（像 RustDesk hbbs/hbbr）：
cargo run -p sglink-server -- --role signal   # 只起 9585（信令 + 中继）
cargo run -p sglink-server -- --role admin    # 只起 9588（管理台占位）
cargo run -p sglink-server -- --role web      # 只起 9589（Web 占位）
cargo run -p sglink-server -- --role all      # 三个 listener 同进程

# 指定监听地址；端口写 0 让系统分配随机端口（启动时打印实际地址）
cargo run -p sglink-server -- --role all \
  --bind-signal 127.0.0.1:9585 \
  --bind-admin 127.0.0.1:9588 \
  --bind-web 127.0.0.1:9589

cargo run -p sglink-server -- --role signal --bind-signal 127.0.0.1:0

cargo run -p sglink-server -- --help
```

构建产物：`target/debug/sglink-server`（或 `cargo build -p sglink-server --release` 后的 `target/release/sglink-server`）。`Ctrl+C` 触发优雅退出（等 listener 最多 2 秒，超时则中止）。

### 2.1 配置（CLI > 环境变量 > 默认值）

| 含义 | CLI | 环境变量 | 默认值 |
|---|---|---|---|
| 角色 | `--role <all\|signal\|relay\|admin\|web>` | `SGLINK_ROLE` | `all` |
| 信令 + 中继监听 | `--bind-signal <IP:PORT>` | `SGLINK_BIND_SIGNAL` | `0.0.0.0:9585` |
| 管理台监听 | `--bind-admin <IP:PORT>` | `SGLINK_BIND_ADMIN` | `0.0.0.0:9588` |
| Web 监听 | `--bind-web <IP:PORT>` | `SGLINK_BIND_WEB` | `0.0.0.0:9589` |
| relay token 有效期（秒） | `--relay-token-ttl-secs <N>` | `SGLINK_RELAY_TOKEN_TTL_SECS` | `30` |
| 第一方等第二方的超时（秒） | `--relay-pair-timeout-secs <N>` | `SGLINK_RELAY_PAIR_TIMEOUT_SECS` | `15` |

- CLI 支持 `--flag value` 与 `--flag=value` 两种写法。
- `--role` 只绑定它自己的 listener；其余 bind 配置被忽略（但仍会校验格式）。
- `--role relay` 等价于 `--role signal`：v7 里中继与信令共用一个 9585/TCP listener，`/ws` 与 `/relay` 始终同时提供。
- 地址必须是 `IP:PORT` 形式（不支持主机名，如 `localhost:9585`）；测试/本地可用 `127.0.0.1:0` 拿临时端口。
- 空的环境变量值视为未设置；超时必须是 ≥1 的整数秒。
- 非法参数 / 值 → 打印错误与用法，退出码 `2`；监听绑定失败 → 退出码 `1`。

## 3. `/health`

三个 listener 都有 `GET /health` → `200` + `application/json`：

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
| 9585 | `sglink-server` | `online_devices`（当前在线设备数） |
| 9588 | `sglink-admin` | — |
| 9589 | `sglink-web` | — |

`time` 是 Unix 秒；`role` 是进程启动时的角色（`all` / `signal` / `admin` / `web`）。

## 4. 9585 信令：`GET /ws`

WebSocket，**JSON 文本帧**，每条客户端消息得到一条服务端回复（`signal` 额外转发给目标）。`data` 原样转发，服务端不解释（后续可放 WebRTC SDP/ICE 或自己的互联帧）。

### 4.1 客户端 → 服务端 / 回复

| 请求 | 成功回复 | 说明 |
|---|---|---|
| `{"type":"register","device_id":"alice"}` | `{"type":"ack","op":"register","device_id":"alice","connections":1}` | 把当前连接登记为 `alice`；`connections` 是该设备当前连接数 |
| `{"type":"lookup","device_id":"bob"}` | `{"type":"lookup_result","device_id":"bob","online":true,"connections":1}` | 查询在线设备；不在线 → 错误 `device_not_found` |
| `{"type":"signal","to":"bob","data":<任意 JSON>}` | 发送方：`{"type":"ack","op":"signal","to":"bob","delivered":1}`；接收方（所有在线连接）：`{"type":"signal","from":"alice","to":"bob","data":<原样>}` | 要求本连接已 `register`；目标不在线 → 错误 `device_offline` |
| `{"type":"unregister"}` 或 `{"type":"unregister","device_id":"alice"}` | `{"type":"ack","op":"unregister","device_id":"alice"}` | 解除本连接的注册；带 `device_id` 时必须等于本连接当前注册的 id |

### 4.2 错误消息

统一形状：`{"type":"error","code":"...","message":"...", ...}`，可能附带 `op`（对应请求类型）与 `device_id` / `to`。

| `code` | 何时 |
|---|---|
| `invalid_json` | 文本帧不是合法 JSON |
| `invalid_request` | 缺字段 / 字段类型错 / `device_id` 不合法（空、>128 字节、含空白或控制字符） |
| `unknown_type` | `type` 不是 `register` / `lookup` / `signal` / `unregister` |
| `not_registered` | 未注册就发 `signal`，或 `unregister` 时本连接没有对应注册 |
| `device_not_found` | `lookup` 的设备不在线（含从未注册、已 unregister、已断开） |
| `device_offline` | `signal` 的目标设备不在线 |
| `unsupported_binary` | 在 `/ws` 发了二进制帧（信令只收 JSON 文本） |

### 4.3 语义

- **同一 `device_id` 允许多条 WS 连接**（多端 / 重连）：后注册的 `connections` 递增；`signal` 会发给该设备的所有连接，`delivered` 是成功入队的连接数。
- 同一连接**重复 `register` 同一 `device_id`**：幂等（`connections` 不变）；**改注册另一个 `device_id`**：先解除旧的，再注册新的。
- `unregister` 或 WS 断开只移除**本连接**；设备最后一条连接消失时设备立即离线。
- `device_id`：非空、≤128 字节、不含空白/控制字符；不要求事先入库（骨架阶段任意字符串均可注册）。
- 心跳：客户端可发 WS Ping，axum/服务自动回 Pong；没有业务层心跳。
- 服务端不校验设备身份（任何人可 `register` 任意 `device_id`）——见 §9 安全提示。

### 4.4 交互示例

```text
alice (ws) ──▶ {"type":"register","device_id":"alice"}
alice (ws) ◀── {"type":"ack","op":"register","device_id":"alice","connections":1}
bob   (ws) ──▶ {"type":"register","device_id":"bob"}
alice (ws) ──▶ {"type":"lookup","device_id":"bob"}
alice (ws) ◀── {"type":"lookup_result","device_id":"bob","online":true,"connections":1}
alice (ws) ──▶ {"type":"signal","to":"bob","data":{"kind":"offer","sdp":"v=0..."}}
alice (ws) ◀── {"type":"ack","op":"signal","to":"bob","delivered":1}
bob   (ws) ◀── {"type":"signal","from":"alice","to":"bob","data":{"kind":"offer","sdp":"v=0..."}}
```

## 5. 9585 自研 TCP 中继（L3）：`/relay` + `POST /api/relay-token`

对应 v7 L3（原生 App 在 L2 P2P 失败后走的自研 TCP 中继）。流程：信令/API 发短时 token → 双方带同一 token 连 `/relay` → 服务器配对 → 双向转发字节。**token 一次性、短时**。

### 5.1 发 token：`POST /api/relay-token`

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

- 200 成功；`400 {"ok":false,"error":"invalid_json"|"invalid_request","message":"..."}`（body 非法 JSON、`device_id` 不合法）；其它方法 `405`。
- **任何调用者都可签发 token**（无鉴权/限流，见 §9）；`device_id` 只是备忘字段，不绑定 token。

### 5.2 连中继：`GET /relay?token=<token>`（WebSocket）

1. 信令/API 拿到 token 后，双方各自连 `ws://<host>:9585/relay?token=<token>`（TLS 后 `wss://`）。
2. **第一个**连入的连接进入等待；**第二个**带同一 token 连入即配对成功，开始双向转发。
3. 配对后：**Binary 帧原样双向转发**（媒体/互联帧）；Text 帧也原样转发（服务端不解释内容）；Ping/Pong 不转发。**服务端不会额外发 "ready" 文本帧**——第二个连入后直接开始收发即可。
4. **一方 Close / 断开 / 出错 → 服务端向另一方发 Close 并关闭两边**。
5. 先连的一方在等待期间可以先发帧：帧留在缓冲里，配对后转发。
6. token 规则：
   - 一次性：第二方 claim 的瞬间 token 从表中移除（配对失败/过期/超时同样作废）。
   - **第一方**必须在签发后 `token_ttl`（默认 30s）内连入；过期 → `relay_token_expired`。
   - **第二方**必须在第一方连入后 `pair_timeout`（默认 15s）内连入；超时 → 第一方收到 `relay_pair_timeout`，token 作废。
   - 第一方已在等待时不再检查签发 TTL（由 `pair_timeout` 约束第二方）。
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

> 说明：`/relay` 的非法 token 仍会完成 WS 升级（HTTP 101），随后收到上面的错误文本帧并被 Close；`?token` 缺失则是握手 HTTP 400。

## 6. 9588 管理台占位 & 9589 Web 客户端占位

- 9588：`GET /` 与 `GET /admin` 返回 `text/html`，含标题 **“SgLink 管理台 — 占位”**；`GET /health` 为 JSON（`service: "sglink-admin"`）。其余路径 404。
- 9589：`GET /` 与 `GET /app` 返回 `text/html`，含标题 **“SgLink Web 客户端 — 占位”**；`GET /health` 为 JSON（`service: "sglink-web"`）。其余路径 404。
- 两页均为单文件内联 CSS，无外部资源；后续接账号 / 设备 / 会话管理与浏览器原生 WebRTC（WP9）。

## 7. 与 v7 端口方案的对应

| v7 项 | 本 crate 状态 |
|---|---|
| **9585/TCP 信令 WSS `/ws`** | ✅ 明文 WS `/ws`（TLS 由 nginx 终止），设备注册 / 查找 / 信号转发 / 断开清理 |
| **9585/TCP 自研 TCP 中继 `/relay`（L3）** | ✅ 同端口 `/relay`，短时一次性 token 配对，双向转发二进制帧 |
| **9588/TCP 管理台** | 🟡 占位 HTML + `/health`（后续 SQLite 账号/设备/会话/审计） |
| **9589/TCP Web 客户端** | 🟡 占位 HTML + `/health`（WP9 接入） |
| 9585/UDP STUN + TURN 控制 | ❌ 不在本 crate（后续 coturn 配置，`--no-tcp` 避免占 9585/TCP） |
| 9586/UDP TURN 中继（multiplex-peer 补丁） | ❌ 不在本 crate（后续 coturn 补丁 + 实测） |
| 50000–60000/UDP 按需标准 TURN 池 | ❌ 默认不开 |
| 9587/TCP+UDP 被控端局域网直连（L1） | ❌ 客户端侧，不在服务端 |
| 账号 / 设备档案 / 会话审批 / WebRTC 候选交换 | ⏳ 后续 Sprint；当前 `signal.data` 原样转发，可先承载 SDP/ICE |

### 7.1 TLS：nginx 反代（示意，未在本轮实测）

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

9588 / 9589 同理（各自 `listen 9588 ssl` / `listen 9589 ssl` 并反代到对应后端端口）。上线前需实测 nginx 对 `/ws`、`/relay` 的 Upgrade 转发与超时。

## 8. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p sglink-server
cargo clippy -p sglink-server --all-targets -- -D warnings
cargo fmt -p sglink-server -- --check
```

- `tests/config.rs`（6 个，纯单测）：默认值 = v7 端口 9585/9588/9589；环境变量 < CLI 优先级；两种参数写法；`relay` 角色别名；空环境变量忽略；非法参数/环境值拒绝。
- `tests/server.rs`（9 个，`#[tokio::test]` 集成测试，真实 TCP listener 绑 `127.0.0.1:0`）：
  - health 200（三个 listener）、admin/web 占位 HTML 200 与文案、404；
  - 角色只绑定自己的 listener；指定端口生效；
  - `/ws`：register / lookup / signal 转发（含嵌套 `data` 原样）/ unregister / 断开清理；多连接 fan-out 与 `delivered`；所有错误码；
  - `/relay`：token 发放 → 两客户端配对 → 256 字节全值双向转发 + 128 KiB 大帧 + 文本帧；一方关闭 → 另一方关闭；token 一次性；TTL 过期 / 配对超时 / 非法 token / 缺 token；token API 校验与方法限制。
- WS 客户端用 `tokio-tungstenite 0.29`（已在 `Cargo.lock` / 离线缓存中，经 axum 的 `ws` feature 引入）；HTTP 请求用测试内的小型原始 `TcpStream` 客户端，不引入额外 HTTP 客户端依赖。
- `rand`（工作区已有依赖）用于生成 128-bit 随机 token。

## 9. 安全提示 / 已知限制

这是 WP4 **骨架**，不是可直接暴露公网的生产服务：

- `/ws` 的 `register` **没有设备身份校验**（无 Ed25519 challenge-response、无 access key）；任何人可注册任意 `device_id` 并收/发 `signal`。
- `POST /api/relay-token` **无鉴权、无限流**；任何能访问 9585 的调用者都能签发 token 占用中继。上线前应加 access_key / 速率限制 / nginx 级访问控制。
- 无持久化（SQLite）、无账号、无审计、无封禁、无 TURN 凭据发放。
- 无 CORS 头；9589 Web 客户端后续调用 9585 API 时需补 CORS 或同源反代。
- WS 消息上限沿用 axum 默认（单帧 16 MiB / 单消息 64 MiB）；大帧请自行分片。
- token/设备表都在内存；重启后清空。等待中的 token 在 handler 超时/取消时清理，无后台清理任务（未 claim 的过期 token 在下一次 `issue_token` 时顺带清理）。
- 未做 UDP STUN/TURN（9585/UDP、9586/UDP）与 coturn 补丁；未在真实 TLS/nginx 下实测。

## 10. 文件结构

```text
crates/sglink-server/
├── Cargo.toml
├── README.md
├── src/
│   ├── main.rs      # 二进制：解析参数 → RunningServer::start → 等 Ctrl+C → shutdown
│   ├── lib.rs       # 对外导出 ServerConfig / Role / RunningServer / ServerError；health_json
│   ├── config.rs    # 环境变量 + CLI 解析、默认值、校验
│   ├── server.rs    # 绑定 listener、角色选择、优雅退出
│   ├── signal.rs    # /ws 信令、/api/relay-token、/relay WS、/health、/ 路由表
│   ├── relay.rs     # token 表与配对状态（一次性 token、TTL、pair timeout）
│   └── pages.rs     # 9588 管理台 / 9589 Web 占位 HTML + /health
└── tests/
    ├── config.rs    # 配置纯测试
    └── server.rs    # 端到端集成测试（tokio::test + tokio-tungstenite）
```

## 11. 后续（本次未做）

1. 账号（邮箱+用户名）、设备档案/9 位 ID 绑定、可信设备、连接码 challenge-response（配合 WP2）。
2. SQLite 持久化 + 管理台 API（在线设备 / 用户 / 会话 / 审计 / 导出 / 封禁 / 公告 / 准入密钥）。
3. 9589 Web 客户端（浏览器原生 WebRTC，WP9）与 9588 管理台前端。
4. TURN 凭据发放 + coturn（9585/UDP STUN/TURN 控制、9586/UDP multiplex-peer 补丁）。
5. WebSocket 鉴权、限流、CORS、结构化日志/指标；L3 复用 `sglink-interconnect` 的 Media/Input/Chat 帧格式对接（当前转发裸字节，帧语义由客户端约定）。
