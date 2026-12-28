# SgLink 部署目录

> 本文以 **v8 服务端（`packages/domain/sglink-server`，端口 9585/9588/9589）** 为主。
> 旧版 443/9090/19090 relay 方案保留在 [§6 历史](#6-历史旧版-443909019090-勿用)（容器 `sglink_relay` 仍在跑，本文不动它）。
> 端口总表：[docs/deploy/端口映射清单.md](../docs/deploy/端口映射清单.md) · 端口方案：[docs/deploy/连接与端口方案-v7-四级回落.md](../docs/deploy/连接与端口方案-v7-四级回落.md) · 服务端细节：[packages/domain/sglink-server/README.md](../packages/domain/sglink-server/README.md)

## 0. 这个目录里有什么

| 文件 | 用途 | 状态 |
|---|---|---|
| **`Dockerfile.server`** | v8 服务端镜像（multi-stage：rust:1-bookworm 构建 → **coturn/coturn:4.19.2（Debian 13 trixie）运行基底**；v0.6.0 起镜像内置 coturn 4.19.2） | ✅ 当前 |
| **`compose.server.yaml`** | v8 服务端 compose（容器名 `sglink-v8-server`） | ✅ 当前 |
| **`docker-entrypoint.server.sh`** | 入口脚本：`/data` 属主、admin token 生成/持久化、**内置 coturn 启停/信号转发**、降权到 uid 10001 | ✅ 当前 |
| `compose.remote.yaml` / `.env.remote` | 远端 192.168.1.100 部署（`sglink-server` 含内置 coturn + `sglink-web`）；`.env.remote` 是本地文件（不入库） | ✅ 当前 |
| **`.env.server.example`** | compose 环境变量示例（复制成 `deploy/.env`） | ✅ 当前 |
| **`smoke-signaling.mjs`** | 冒烟：`/health` + `/ws` 注册/查找/转发 + `/relay` 配对 + 9588 health（Node ≥22） | ✅ 当前 |
| `nginx-sglink-tls.conf` | nginx TLS 终结反代（443 → 9585，8443 → 9589） | ✅ 当前（v7 实测见 [调研-nginx-TLS-反代实测.md](../docs/ai/调研-nginx-TLS-反代实测.md)） |
| `coturn/` | coturn 模板（**独立部署/参考**；v0.6.0 起 coturn 已并入 `sglink-server` 容器，通常不再单独起） | ✅ 当前（仅参考） |
| `Dockerfile.server.dockerignore` | BuildKit 的 Dockerfile 专属 ignore（排除 target/、.git/、docs/ 等） | ✅ 当前 |
| `Dockerfile.relay` / `compose.relay.yaml` | **旧版** relay 中继（19090/TCP，容器 `sglink_relay`） | 🕘 历史，勿动 |
| `nginx-sglink.conf` / `nginx-sglink-http.conf` / `sglink-relay.service` / `端口说明.md` | 旧版 443/9090/19090 部署 | 🕘 历史，勿动 |

---

## 1. v8 服务端 Docker 部署（推荐）

### 1.1 它是什么

`packages/domain/sglink-server` 一个二进制、三个 listener（默认 `--role all`）：

| 端口 | 协议 | 内容 | 对外 |
|---|---|---|---|
| **9585** | TCP | 信令 `GET /ws`、**自研 TCP 中继（原生 mxpyrd 帧，同端口按首字节 `0x00` 分流）**、旧 WS `GET /relay?token=…`（`--legacy-relay off` 可关）、`/api/auth/*`、`/api/devices*`、`/api/relay-token`、`/api/turn-credentials`、`/health`、`/`（路由表） | ✅ **必须** |
| **9589** | TCP | Web 客户端页面（`/`、`/app`、`/app.js`、`/app.css`、`/favicon.svg`、`/health`） | 🟡 建议（或只经 nginx 443） |
| **9588** | TCP | 管理台 `/`、`/admin` + `/api/admin/{stats,users,devices}` + `/health` | ❌ 仅内网/本机 |

- **明文 HTTP/WS**，TLS 由 nginx 终止（[`nginx-sglink-tls.conf`](nginx-sglink-tls.conf)）。
- **SQLite 持久化**（`users`/`sessions`/`devices`）；在线设备表、relay token、TURN 限速计数在内存，重启即清。
- **v0.6.0 起内置 STUN/TURN（coturn 4.19.2）**：同一个容器、同一个镜像里，entrypoint 在
  `SGLINK_TURN_SECRET` 与 `SGLINK_TURN_EXTERNAL_IP` **都非空**时后台拉起 coturn
  （`9585/UDP` STUN+TURN 控制、`9586/UDP` TURN 中继，`--multiplex-peer`），
  `sglink-server` 进程只**签发** TURN 临时凭据（`/api/turn-credentials`）。两个 env 任一为空 →
  不启动 coturn（行为同 v0.5.0）。详见 [§1.10](#110-内置-coturnstunturnv060-起)。
  不再需要单独起 `sglink-coturn-multiplex` 容器；旧模板 [`coturn/README.md`](coturn/README.md) 仅保留独立部署/参考。
- **9586/TCP 不用开**：服务端不在 9586 上监听（mxpyrd 已并入 9585/TCP）。
- **STUN/TURN 自检**：`SGLINK_HOST=<host> SGLINK_PORT=9585 python3 scripts/check-turn-alloc.py`——做一次 TURN Allocate，
  成功会打印 `relayed=<host>:9586`（2026-12-27 在远端 192.168.1.100 从局域网实测通过，可见 9585/UDP + 9586/UDP 可用）。

### 1.2 构建

在**仓库根目录**执行（构建上下文必须是仓库根，Dockerfile 在 `deploy/` 下）：

```bash
# 直接用 compose（推荐）
docker compose -f deploy/compose.server.yaml build

# 或手动 build
docker build -f deploy/Dockerfile.server -t sglink/server:v8 .
```

要点：

- 只构建 `-p sglink-server` 一个包，**不需要** CI 里那套图形/音视频依赖（libpipewire/libX11/nasm/clang 是 `sglink-media`/`sglink-ui` 用的）；只需要 `build-essential`（rusqlite 是 `bundled`，要 C 编译器）。
- `rust-toolchain.toml` 钉 **1.100.1**；`rust:1-bookworm` 里 rustup 会按该文件装上同一工具链（首次构建会多下载一次工具链）。
- `apps/web-v7/` 的 4 个文件由 `include_str!` 编进二进制 —— 运行镜像**不需要**这些文件。
- `deploy/Dockerfile.server.dockerignore` 排除了宿主的 `target/`（几 GB）、`.git/`、`docs/`、`apps/android/rust/target/`（5 GB），否则构建上下文传输会非常慢。
- 依赖下载与编译都用 BuildKit cache mount：**第二次构建**基本只重编 `sglink-server` 自己。首次端到端 **8–20 分钟**（本机实测 8 分钟：拉基础镜像 ~3 分钟 + 依赖/编译 5m49s），之后改一行 `pages.rs` 重新构建约 1 分钟。
- ⚠️ 改动 `packages/**` 任意文件都会让 `COPY packages` 层失效 → 触发重新编译（工作区在改代码时不要在高峰期重建）。
- 升级 Rust/依赖后如出现「cache 里是旧依赖」，`docker builder prune` 或 `docker compose build --no-cache`。
- **运行时基底**（v0.6.0 起）：`coturn/coturn:4.19.2`（Debian 13 trixie）+ `apt-get install curl tini passwd util-linux ca-certificates`。
  不用 `apt-get install coturn` 是因为 **Debian bookworm 仓库的 coturn 是 4.6.1，没有 `--multiplex-peer`**（4.19 才有）；
  直接复用官方镜像的 `/usr/bin/turnserver`（与 v0.5.0 时代单独容器同一二进制）。`sglink-server` 仍是 bookworm 编译（glibc 向后兼容）。
  镜像从 102 MB 涨到 **142 MB**（2026-12-28 实测）。

### 1.3 启动

```bash
cd /path/to/sglink
cp deploy/.env.server.example deploy/.env     # 可选：自定义 admin token / TURN / 端口
docker compose -f deploy/compose.server.yaml up -d --build
docker compose -f deploy/compose.server.yaml ps
```

- 容器名固定 **`sglink-v8-server`**（compose project `sglink-v8`），**不会**和宿主机上已有的旧容器 `sglink-server`（9090）、`sglink_relay`（19090）、`sglink-web`（8080）、`turnserver` 冲突。
- v0.6.0 起**内置 coturn**：compose 已发布 `9585/UDP` + `9586/UDP`；`.env` 里同时填
  `SGLINK_TURN_SECRET` + `SGLINK_TURN_EXTERNAL_IP` 才会启动（见 [§1.10](#110-内置-coturnstunturnv060-起)）。
  不要同时再起独立的 coturn 容器（会抢 9585/9586 UDP）。
- 端口占用时用环境变量换**宿主机**端口（容器内不变）：

```bash
SGLINK_SIGNAL_PORT=19585 SGLINK_WEB_PORT=19589 SGLINK_ADMIN_PORT=19588 \
  docker compose -f deploy/compose.server.yaml up -d
# 之后所有命令把 9585/9589 换成 19585/19589
```

- 用 `docker compose -f … down` 停止；**`down -v` 不要加**（虽然数据在 bind mount 里，但 `-v` 会删匿名卷）。
- `stop_signal: SIGINT`：程序只处理 Ctrl+C 做优雅退出，SIGTERM 会直接杀；compose 已改成发 SIGINT + 15s 宽限。
  entrypoint 在前台当 supervisor，把停止信号同时转给内置 coturn 与 sglink-server（见 §1.10）。

### 1.4 验证（宿主机执行）

```bash
# 1) 主 listener 健康（9585）
curl -s http://127.0.0.1:9585/health
# → {"ok":true,"service":"sglink-server","version":"0.1.0","time":…,"uptime_secs":…,"role":"all","online_devices":0}

# 2) Web 客户端页面（9589）
curl -sI http://127.0.0.1:9589/ | head -3
# → HTTP/1.1 200 OK + content-type: text/html; charset=utf-8
curl -s http://127.0.0.1:9589/ | grep -o '<title>[^<]*</title>'
# → <title>SgLink · Web 客户端</title>

# 3) 管理台（9588，只绑 127.0.0.1）
curl -sI http://127.0.0.1:9588/ | head -1        # → HTTP/1.1 200 OK

# 4) /ws WebSocket 握手（期望 101，读到 101 就 Ctrl+C/超时）
curl -i -N --max-time 3 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
  http://127.0.0.1:9585/ws
# → HTTP/1.1 101 Switching Protocols

# 5) /relay 不带 token（期望 400，不是 500）
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:9585/relay
# → 400
#   注意：body 是 axum 的 "Connection header did not include 'upgrade'"，因为
#   WebSocketUpgrade 提取器先于 handler 校验 token（裸 GET 没带 Upgrade 头）。
#   带 Upgrade 头但不带 token → 才是 {"error":"missing_token",...}。

# 6) 完整冒烟（信令转发 + 中继配对 + 9588；需要 Node ≥22）
node deploy/smoke-signaling.mjs 127.0.0.1:9585
# 可选：带 admin token 一并验证 /api/admin/stats
node deploy/smoke-signaling.mjs 127.0.0.1:9585 --admin-token "$(docker exec sglink-v8-server cat /data/admin-token)"
```

### 1.5 管理台 token

- `deploy/.env` 里设 `SGLINK_ADMIN_TOKEN=<openssl rand -hex 32>` → 用它登录 `http://127.0.0.1:9588/`。
- **留空** → 入口脚本生成随机 token，**持久化到 `deploy/data/admin-token`**（重启不变），并在容器日志里打印一行：

```bash
docker logs sglink-v8-server 2>&1 | grep 'SGLINK_ADMIN_TOKEN='
```

- token 只在环境变量里（无 CLI 参数、不落库）。**远程管理请走 SSH 隧道**，不要把 9588 暴露到公网：

```bash
ssh -L 9588:127.0.0.1:9588 user@server      # 然后本机浏览器开 http://127.0.0.1:9588/
```

### 1.6 日志

```bash
docker compose -f deploy/compose.server.yaml logs -f --tail=200 sglink-v8-server
# 启动日志示例：
#   [sglink-server] role all
#   [sglink-server] sqlite database: /data/sglink.db
#   [sglink-server] signal + relay listening on 0.0.0.0:9585 (…)
#   [sglink-server] admin console + API listening on 0.0.0.0:9588 (…)
#   [sglink-server] web client listening on 0.0.0.0:9589 (…)
# v0.6.0+ 启用内置 coturn 时还会多出（同一路 docker logs）：
#   [sglink-entrypoint] 启动 coturn：9585/UDP 控制 + 9586/UDP 中继（multiplex-peer），external-ip=… realm=sglink relay-threads=1
#   INFO Coturn Version Coturn-4.19.2 'Gorst'
#   INFO multiplex-peer: thread 0 IPv4 socket bound to …:9586
#   [sglink-entrypoint] coturn 已启动（pid …），日志与 sglink-server 一起输出到 docker logs
```

- 只看 coturn：`docker logs sglink-server 2>&1 | grep -i coturn`；`Cannot find config file: turnserver.conf`、
  `Certificate file not found` 是 `--no-tls` + 无配置文件的预期 WARNING，无害。
- json-file driver，`max-size=20m` / `max-file=3`（最多 60 MB）。
- **当前版本没有 tracing 订阅者**，只有启动行 + stderr 错误；`RUST_LOG` **不生效**（为将来接入保留）。没有请求日志，也没有访问日志 —— 要审计请在 nginx 层开 `access_log`（注意 `/relay?token=…` 的 query 会进日志）。

### 1.7 升级 / 回滚

```bash
git pull
docker compose -f deploy/compose.server.yaml build sglink-v8-server     # 只用 cache 重编 server
docker compose -f deploy/compose.server.yaml up -d --force-recreate sglink-v8-server
```

- 镜像标签固定 `sglink/server:v8`；要保留旧镜像回滚就先 `docker tag sglink/server:v8 sglink/server:v8-$(date +%F)` 再重建。
- **数据库没有 schema 版本/迁移框架**（只有 `CREATE TABLE IF NOT EXISTS`）。跨版本升级前先备份；若将来加列，需要手工迁移。
- 回滚 = 用旧镜像 `docker run`/改 compose `image:` 再 `up -d`；SQLite 文件向后兼容（同 schema 前提下）。

### 1.8 数据备份 / 恢复

```bash
# 备份（SQLite 在 WAL 模式，wal/shm 一起拷；最稳是停下来再拷）
docker compose -f deploy/compose.server.yaml stop sglink-v8-server
tar czf sglink-backup-$(date +%F).tar.gz -C deploy data
docker compose -f deploy/compose.server.yaml start sglink-v8-server

# 在线热备（不保证一致，测试/低写入场景可用）
docker exec sglink-v8-server sh -c 'sqlite3 /data/sglink.db ".backup /data/backup.db"' 2>/dev/null \
  || cp deploy/data/sglink.db* /backup/    # 容器里没装 sqlite3 CLI

# 恢复
docker compose -f deploy/compose.server.yaml stop sglink-v8-server
tar xzf sglink-backup-2026-12-27.tar.gz -C deploy
docker compose -f deploy/compose.server.yaml start sglink-v8-server
```

- `deploy/data/` 里：`sglink.db`（+ `-wal`/`-shm`）、`admin-token`（自动生成的 token）。
- 属主是 `10001:10001`（容器内 `sglink` 用户）。手工还原后要 `sudo chown -R 10001:10001 deploy/data`，否则启动报 `failed to open the SQLite database`（退出码 1）。
- 库**未加密**，含邮箱/用户名/Argon2id 哈希/设备/会话哈希 → 备份文件按敏感数据保管。

### 1.9 资源

- 镜像 **142 MB**（v0.6.0 实测：`coturn/coturn:4.19.2` 基底 120 MB + apt(含 curl/tini) + 二进制 5.8 MB + 入口脚本；
  v0.5.0 是 102 MB）。空载内存约 10–20 MB（sglink-server；v0.6.0 未重测），启用内置 coturn 时多一个 `turnserver` 进程。
- 编译阶段吃满 CPU（cargo 并行），**首次构建不要在业务高峰做**。

---

### 1.10 内置 coturn（STUN/TURN，v0.6.0 起）

v0.6.0 起**不再单独起 `sglink-coturn-multiplex`**：`Dockerfile.server` 的运行层直接基于
`coturn/coturn:4.19.2`（Debian 13 trixie），镜像里带 `/usr/bin/turnserver` + `turnutils_stunclient`；
`docker-entrypoint.server.sh` 在同一个容器里后台拉起 coturn，和 `sglink-server` 一起由 tini 管。

**为什么不用 `apt-get install coturn`**：Debian 12 bookworm 仓库的 coturn 是 **4.6.1**，没有
`--multiplex-peer`（4.19 才有）。所以运行时基底换成官方 `coturn/coturn:4.19.2` 镜像（与 v0.5.0 时代
单独容器用的同一个镜像/二进制）；`sglink-server` 仍是 bookworm 编译，跑在 trixie 上兼容。
代价：镜像从 102 MB 涨到 **142 MB**。

#### 启停条件与环境变量

| 变量 | 默认 | 作用 |
|---|---|---|
| `SGLINK_TURN_SECRET` | 空 | 为空 → **不启动 coturn**，`/api/turn-credentials` 仍 503；非空 → `--use-auth-secret --static-auth-secret=…` |
| `SGLINK_TURN_EXTERNAL_IP` | 空 | `--external-ip`；**与 SECRET 都非空才启动 coturn**；只设 SECRET 会 WARN 并跳过。远端是 `192.168.1.100`；公网需换成公网 IP 或 `<public>/<local>` 两段式 |
| `SGLINK_TURN_URLS` | 代码默认 | 下发给客户端的 ICE URLs（`stun:…:9585,turn:…:9585?transport=udp`），只被 sglink-server 用 |
| `SGLINK_TURN_REALM` | `sglink` | coturn `--realm` |
| `SGLINK_TURN_RELAY_THREADS` | `1` | coturn `--relay-threads`；>1 会多占 9587+，需自行多发布 UDP 端口 |

启动命令（与旧 `deploy/coturn/compose.coturn.yaml` 的 `multiplex` profile 逐项一致）：

```text
turnserver --log-file=stdout --cli=no --no-multicast-peers --fingerprint \
  --no-tls --no-tcp --use-auth-secret --static-auth-secret=$SGLINK_TURN_SECRET \
  --realm=sglink --external-ip=$SGLINK_TURN_EXTERNAL_IP \
  --listening-port=9585 --multiplex-peer --multiplex-peer-port=9586 \
  --relay-threads=1 --pidfile=/tmp/turnserver.pid
```

- coturn 以 uid 10001（`sglink`）运行；`--log-file=stdout` → 日志和 sglink-server 一起进 `docker logs`。
- `--no-tcp`：9585/UDP 与 sglink-server 的 9585/TCP 同号不冲突。
- 不加 `--no-dtls`：4.19.2 没有这个选项（`Bad configuration format`），DTLS 默认就是关的。

**端口**：`9585/UDP` STUN+TURN 控制、`9586/UDP` TURN 中继。`compose.server.yaml` 与
`compose.remote.yaml` 都已发布这两个 UDP 端口。stock 4.19.2 的 multiplex-peer 在 IPv4+IPv6
双栈下会用 9586(v4)+9587(v6)；本部署只发布到 9586 → **IPv4 relay 正常，IPv6 relay 不可达**
（与 v0.5.0 时单独容器时一致）。要 v4/v6 同号 9586 需用
[`coturn/coturn-multiplex-peer-same-port.patch`](coturn/coturn-multiplex-peer-same-port.patch) 自行构建
（本轮镜像用官方 stock 二进制，未打补丁）。

**日志 / 健康检查 / 信号**：

- 启动日志（都在 `docker logs sglink-server`）：`[sglink-entrypoint] 启动 coturn：9585/UDP 控制 + 9586/UDP 中继（multiplex-peer）…`、
  `INFO Coturn Version Coturn-4.19.2 'Gorst'`、`multiplex-peer: thread 0 IPv4 socket bound to …:9586`。
- 健康检查：`/health`（9585/TCP）通过 + entrypoint 写出的 `/tmp/sglink-coturn.started` 存在时，
  再执行 `turnutils_stunclient -p 9585 127.0.0.1`；任一失败 → unhealthy。
- **信号/退出**：entrypoint 不 `exec`，而是留在前台当 supervisor（tini 是 PID 1）；compose 的
  `stop_signal: SIGINT` → trap → 同时 `kill -TERM` coturn、`kill -INT` sglink-server。
  **任一子进程意外退出** → 停掉另一个并以非 0 退出，`restart: unless-stopped` 重启整个容器。
  实测：`docker stop` 1–5 s 内两者都停、退出码 0；`kill -9` 掉 coturn → 容器退出码 1（sglink-server 也停）。
- 启动失败（缺 `/usr/bin/turnserver`、参数错、端口被占、1 秒内退出）→ 打 `ERROR: coturn 启动失败…` 并
  **exit 1**（不静默降级），由 restart 策略重试。

**已知限制（沿旧 multiplex profile）**：`--relay-threads=1` + `--multiplex-peer` 下，同一实例两个
relay-only peer 的 relay 候选相同（都是 `<external-ip>:9586`），coturn 会 400
`Peer address already used by another multiplex-peer allocation` → **只适合单边 TURN**；双端都给
TURN 凭据时需改用标准端口池（例如单独部署 `deploy/coturn/compose.coturn.yaml --profile v7`）或
`relay-threads>1`（概率性，需多发布端口）。详见 [`coturn/README.md`](coturn/README.md) 与
[`docs/ai/调研-真实STUN-TURN-联调.md`](../docs/ai/调研-真实STUN-TURN-联调.md)。

#### 远端部署（`compose.remote.yaml`，2026-12-28 实测）

```bash
export DOCKER_HOST=tcp://192.168.1.100:2375
# 旧单独 coturn 容器先释放 9585/9586 UDP（只需一次；之后不再单独起 coturn）
docker stop sglink-coturn-multiplex && docker rm sglink-coturn-multiplex
docker compose -f deploy/compose.remote.yaml --env-file deploy/.env.remote up -d
# 预期：只有 sglink-server（9585/TCP + 9585-9586/UDP + 127.0.0.1:9588/TCP）与 sglink-web（9589/TCP）等
```

`.env.remote`（gitignored）需要：`SGLINK_IMAGE=dockerpush.jdouzi.net/sglink/server:v0.6.0`、
`SGLINK_ADMIN_TOKEN`、`SGLINK_TURN_SECRET`、`SGLINK_TURN_URLS`、`SGLINK_TURN_EXTERNAL_IP`。

实测（2026-12-28，从局域网 macOS 发到 192.168.1.100）：

- `docker ps`：`sglink-server healthy`（`9585/tcp`、`9585-9586/udp`、`127.0.0.1:9588/tcp`）、`sglink-web healthy`（`9589/tcp`）；
  `sglink-coturn-multiplex` 已停并删除（`docker ps -a | grep -i coturn` 无）。
- `docker logs sglink-server | grep -i coturn`：`启动 coturn…` + `Coturn-4.19.2 'Gorst'` + `IPv4 socket bound to 172.23.0.3:9586`。
- `docker exec sglink-server`：`tini`(pid 1, root) / `docker-entrypoint`(sh, root) / `turnserver`(uid 10001) / `sglink-server`(uid 10001)。
- `curl http://api.sglink.jdouzi.net:9585/health`、`curl http://192.168.1.100:9585/health` → `{"ok":true,…}`。
- STUN Binding（node UDP 到 192.168.1.100:9585）→ `type=0x0101 len=40`。
- `SGLINK_HOST=192.168.1.100 SGLINK_PORT=9585 python3 scripts/check-turn-alloc.py`
  → `[0] credentials …` / `[1] err=401 realm='sglink'` / `[2] Allocate OK type=0x0103 relayed=192.168.1.100:9586 lifetime=600s`。
- 镜像：`dockerpush.jdouzi.net/sglink/server:v0.6.0`，digest
  `sha256:aeedb186a3609952aac0909b11dfe5495fcce39ac6073233e994f272bb2bb2a4`（142 MB，linux/amd64）。

**本地 `compose.server.yaml`**：v0.6.0 镜像同样内置 coturn，并已发布 9585/9586 UDP、透传
`SGLINK_TURN_EXTERNAL_IP` / `SGLINK_TURN_SECRET`；要启用就在 `.env` 里同时填
`SGLINK_TURN_SECRET` 与 `SGLINK_TURN_EXTERNAL_IP`。两者不都填 → 行为同旧版（只跑 sglink-server，不监听 UDP）。
独立 coturn 模板 [`coturn/compose.coturn.yaml`](coturn/compose.coturn.yaml)（v7 / multiplex / crossdesk
三 profile）**保留作独立部署/参考**，不要与内置 coturn 同时起（会抢 9585/9586 UDP）。

---

## 2. 端口清单（必须放开哪些）

> 「必须」= 不放开，客户端就连不上；「建议」= 想让浏览器直连才需要；「仅内网」= 不要暴露。
> 详细矩阵见 [docs/deploy/端口映射清单.md](../docs/deploy/端口映射清单.md)。

| 端口 | 协议 | 谁在监听 | 暴露 | 说明 |
|---|---|---|---|---|
| **9585** | **TCP** | `sglink-v8-server` | ✅ **必须对外** | 信令 `/ws` + 自研 TCP 中继 `/relay`（L3）+ `/api/*`。**只开这一个 TCP 端口就能跑完整 App 连接链（L3 及以下）** |
| **9589** | TCP | `sglink-v8-server` | 🟡 建议对外 | Web 客户端静态页；不想多开端口就只走 nginx 443/8443 反代 |
| **9588** | TCP | `sglink-v8-server` | ❌ **仅本机** | 管理台 + 管理 API；compose 已绑 `127.0.0.1`。远程用 SSH 隧道或 nginx + TLS + IP 白名单 |
| 9585 | **UDP** | **`sglink-server` 容器内 coturn**（v0.6.0+，可选） | ⏳ 需要 L2/STUN 才开 | STUN 与 TURN 控制（`--no-tcp`，与 9585/TCP 同号不冲突）；**由 `SGLINK_TURN_SECRET`+`SGLINK_TURN_EXTERNAL_IP` 启用** |
| 9586 | **UDP** | **`sglink-server` 容器内 coturn**（v0.6.0+，可选） | ⏳ 需要 L4/TURN 才开 | TURN 中继（`--multiplex-peer`，`relay-threads=1`）；stock 4.19.2 的 IPv6 relay 还会占 9587（本部署未发布）；要端口池用独立 coturn 模板（互斥） |
| 50000–60000 | UDP | coturn（**独立部署/参考**） | ⏳ 按需 | 标准 TURN 端口池；与内置 9586 单端口模式二选一 |
| 443 | TCP | nginx | ✅ TLS 方案 | 对外唯一入口：`/ws`、`/relay`、`/api/*` 全在这里，9585 只监听内网 |
| 8443 | TCP | nginx | 🟡 可选 | Web 客户端页面（9589）的 TLS 入口；也可与 443 同域按路径分流 |
| 9587 | TCP+UDP | **客户端**（被控端） | — | L1 局域网直连，**不是服务器端口**；用直连才在本机防火墙放行 |

**一句话结论**：

- **最小可用（App 端，L1/L2/L3）**：放开 **9585/TCP**（+ 防火墙/安全组）。TURN 不做也能连（L3 兜底）。
- **加 Web 浏览器**：再放开 **9589/TCP**（或只开 443 走 nginx）。
- **要 WebRTC P2P + TURN 兜底**：额外 **9585/UDP**（STUN/TURN 控制）+ **9586/UDP**（中继）—— v0.6.0 起这两个 UDP 端口也由 **`sglink-server` 容器内的 coturn** 监听（同一个 compose service / 同一个镜像），**不放开就只剩 L3 TCP 中继**。
- **管理台永远不要对公网开 9588**。

> **代码事实（别被文档带偏）**：
> * 数据库环境变量名是 **`SGLINK_DB_PATH`**（`packages/domain/sglink-server/src/config.rs`），**不是** `SGLINK_DB`。写成 `SGLINK_DB` 会被忽略并静默落回容器工作目录的 `sglink.db`（`/data` 卷里看不到数据 → 看起来像「重启丢库」）。
> * TURN 默认 URL 在代码里是 `turn:9585?transport=udp`（`config.rs` 的 `DEFAULT_TURN_URL`），`packages/domain/sglink-server/README.md` §2.1 表格里写的是 9586 —— 以代码为准；**但生产必须显式设 `SGLINK_TURN_URLS=turn:<你的域名>:9585?transport=udp`**，默认值没有主机名，客户端用不了。
> * v8 服务端**进程**只签发 TURN 凭据（HMAC-SHA1，coturn REST 约定），**不发 STUN 响应、不转发 TURN 数据**；
>   STUN/TURN 由**同容器内的 coturn 4.19.2** 提供（v0.6.0 起内置，见 §1.10）。

---

## 3. TLS：nginx 443（推荐生产形态）

```nginx
# 见 deploy/nginx-sglink-tls.conf（含 /ws、/relay、/api/、/health 四段 + 8443 页面）
# 把 server_name / 证书路径换成自己的即可
```

- 对外只开 **443/TCP**（+ 可选 8443），9585/9589 **只监听 127.0.0.1 或内网**。compose 里把 `ports:` 改成 `"127.0.0.1:9585:9585"` / `"127.0.0.1:9589:9589"`。
- WebSocket 必须带：`proxy_http_version 1.1`、`Upgrade`/`Connection`、`proxy_read_timeout 1h`；`/relay` 还要 `proxy_buffering off`（二进制帧低延迟）。
- 反代后 **TURN 限速按 nginx 的 IP 计算**（30 次/分钟全站共享）→ 在该层做 `real_ip`/限速，或直接让客户端打 9585 原生端口。
- 页面用 `?server=https://<host>:443` 指定 API 源（见 `apps/web-v7/app.js` 的 `detectEndpoints()`）。

### 3.1 域名分工（2026-12-28 起）

| 域名 | 端口 | 用途 |
|---|---|---|
| `api.sglink.jdouzi.net` | **9585/TCP** ｜ 9585/UDP ｜ 9586/UDP | 接口：信令 `/ws` + 自研中继（mxpyrd 裸 TCP 与 `/mxpyrd` WS 同端口）+ `/api/*`；STUN + TURN 控制（9585/UDP）与 TURN 中继（9586/UDP） |
| `sglink.jdouzi.net` | 443 → 9589（HTTPS 反代） | **Web 客户端**页面（`https://sglink.jdouzi.net/`） |

- 桌面端「设置 → 网络 → 服务器」默认 `api.sglink.jdouzi.net:9585`；要 TLS 就写 `wss://api.sglink.jdouzi.net:9585`（或 `https://…`）。
- Web 端（`apps/web-v7/app.js`）在 `*.sglink.jdouzi.net` 页面下默认把接口主机映射成 `api.sglink.jdouzi.net:9585`；`?server=host:port` 可覆盖。
- **ws / wss 判定**：Rust 端看 endpoint scheme（`wss://`/`https://` ⇒ TLS，裸 `host:port`/`ws://` ⇒ 明文）；Web 端 `secure` = 页面是否 `https:`（或有 `?server=` 的 scheme）。
  ⚠️ **WS 也一律走 api 域名**：`ws://api.sglink.jdouzi.net:9585/ws`（明文，http 页面 / 桌面裸 `host:port`）或 `wss://api.sglink.jdouzi.net:9585/ws`（TLS）。
  HTTPS 页面（`https://sglink.jdouzi.net`）会被浏览器禁止连明文 `ws://` → 给 Web 用的话，`api.sglink.jdouzi.net:9585` 需要有 TLS 终结
  （nginx 443 反代到 9585）；或 Web 先用 http 页面（`http://sglink.jdouzi.net:9589/`）自动走 `ws://api.sglink.jdouzi.net:9585/ws`。**不要**把 ws 指到 `sglink.jdouzi.net`（那是 Web 页面域名）。
- TURN 凭据下发的 `ice_servers` 也走 api 域名：`stun:api.sglink.jdouzi.net:9585`、`turn:api.sglink.jdouzi.net:9585?transport=udp`（2026-12-28 起，`SGLINK_TURN_URLS` 已改）。


---

## 4. 与旧 relay（19090）的区别

| 维度 | 旧版 `sglink_relay`（19090） | v8 `sglink-v8-server`（9585/9588/9589） |
|---|---|---|
| 镜像 | `sglink/relay:latest`（`Dockerfile.relay`） | `sglink/server:v8`（`Dockerfile.server`） |
| 容器名 | `sglink_relay` | `sglink-v8-server` |
| 端口 | 19090/TCP（只绑 127.0.0.1，靠 nginx stream 分流） | **9585/TCP**（信令+中继+API 同端口按路径分流）+ 9589/TCP + 9588/TCP(本机) |
| 协议 | 裸 TCP 首字节 `SGLINK-SIGNAL/SGLINK-LOOKUP` | 标准 **WebSocket**：`/ws`（JSON 信令）、`/relay?token=…`（二进制中继） |
| 配对 | `SGLINK-SIGNAL TAKE <a> <b>` | `POST /api/relay-token` → 双方带同一 token 连 `/relay` → 服务器配对 |
| 抖音/浏览器可达 | ❌（裸 TCP，浏览器不可能） | ✅（WebSocket，过任何 CDN/反代） |
| 是否还在跑 | ✅ 是（勿动） | 新增，与旧容器并存 |
| 何时用 | 旧客户端 / 旧部署 | **新部署一律用它** |

> 旧 relay 的验证方式（`printf 'SGLINK-SIGNAL TAKE test box\n' | nc -q1 127.0.0.1 19090` → `SGLINK-NONE`）在 v8 下**不再适用**；v8 用上面的 `curl`/`smoke-signaling.mjs`。

---

## 5. 排错

| 症状 | 原因 / 处理 |
|---|---|
| `docker compose ps` 一直 `starting` / `unhealthy` | `docker logs sglink-v8-server`；容器内 `curl -fsS http://127.0.0.1:9585/health`。常见：`/data` 不可写（属主不是 10001）、端口被占 |
| `failed to bind the signal listener on 0.0.0.0:9585`，退出码 1 | 宿主/容器内 9585 被占。宿主：`lsof -nP -iTCP:9585 -sTCP:LISTEN`；容器内同理。改 `SGLINK_SIGNAL_PORT` 或改 `--bind-signal`（传参给容器：`… up -d` 前加 `command: ["--bind-signal","0.0.0.0:19585"]` 并同步改 ports） |
| `failed to open the SQLite database at /data/sglink.db` | `deploy/data` 属主不对（bind mount 由 Docker 以 root 建）→ `sudo chown -R 10001:10001 deploy/data`；或卷只读 |
| 管理台能开但 `/api/admin/*` 全 503 `admin_disabled` | 没配 `SGLINK_ADMIN_TOKEN` 且入口脚本没生成成功（`/data` 不可写）→ 看日志有没有 `SGLINK_ADMIN_TOKEN=` |
| `/api/turn-credentials` 503 `turn_disabled` | 没配 `SGLINK_TURN_SECRET`（**这是预期行为**，不是故障）。要 L4 才需要配，且必须与 coturn 的 `static-auth-secret` 一致 |
| `docker logs sglink-server` 里看不到 coturn / `9585/UDP` STUN 超时 | ① 先看有没有 `[sglink-entrypoint] 启动 coturn：…` 这一行：没有 → `SGLINK_TURN_SECRET` 或 `SGLINK_TURN_EXTERNAL_IP` 为空（compose.remote 必须带 `--env-file deploy/.env.remote`，且 `.env.remote` 里两个变量都非空）；只设 SECRET 会打 `WARN: … SGLINK_TURN_EXTERNAL_IP 为空 → 不启动 coturn`。② 有该行但仍不通：容器内 `turnutils_stunclient -p 9585 127.0.0.1` 验证本机 STUN 是否返回；再查宿主防火墙/UDP 端口映射 |
| `[sglink-entrypoint] ERROR: coturn 启动失败…`，容器 Restarting | 看上方 turnserver 日志：多为 9585/9586 UDP 被占（宿主机还留着旧的 `sglink-coturn-multiplex` → `docker stop … && docker rm …`）或参数/环境变量写错 |
| 容器 `unhealthy` 但 `curl /health` 正常 | v0.6.0 的 healthcheck 在 coturn 已启动时还会做 `turnutils_stunclient -p 9585 127.0.0.1`（9585/UDP）。容器内手动跑该命令看能否返回 `UDP reflexive addr`；不通就查 coturn 日志 / UDP 占用。未启用 coturn（无 `/tmp/sglink-coturn.started`）时只检查 TCP `/health` |
| 日志里 `Cannot find config file: turnserver.conf` / `Certificate file not found: /data/turn_server_cert.pem` | 预期：coturn 只用命令行参数、`--no-tls` 不加载证书；无害 WARNING |
| `/relay` 返回 400 | 正常：没带 `?token=`。带 token 但过期/已用 → WS 101 后收到 `relay_token_expired`/`relay_token_invalid` 文本帧。裸 `curl /relay`（无 Upgrade 头）拿到的 body 是 `Connection header did not include 'upgrade'` —— 这是 axum 提取器先拒，**状态码仍是 400**，不是故障 |
| 数据「重启就丢」 | 90% 是环境变量拼成 `SGLINK_DB`（应为 `SGLINK_DB_PATH`）→ DB 落到容器工作目录，`/data` 里没有 |
| 浏览器打不开 9589 或页面连不上 API | 9589 页面本身 200 但 API 走 9585：确认页面用 `?server=http://<host>:9585`（https 页面用 `?server=https://…`）；跨源 CORS 已开（`/api/*` 返回 `ACAO: *`） |
| `docker compose up` 报容器名冲突 | 说明宿主机已有同名容器；本文件用的是 `sglink-v8-server`，若仍冲突：`docker ps -a --filter name=sglink-v8-server` 找残留并 `docker rm` |
| **SELinux**（RHEL/CentOS/Fedora）容器读不到 bind mount | `:z`/`:Z` 重挂：`- ./data:/data:z`；或 `setsebool -P container_manage_cgroup on` 类策略；也可改用 named volume（`sglink-v8-data:/data`）避开 SELinux 标签问题 |
| macOS/Windows Docker Desktop 上「宿主机 curl 127.0.0.1:9585 不通」 | 端口没映射或映射到了别的接口；`docker port sglink-v8-server` 核对 |
| 中文/时区不对 | 镜像没装 tzdata，`TZ` 只影响 libc 的一部分；日志时间是容器内 UTC 决定不了 → 以 `docker logs -t` 的宿主时间为准 |
| 构建时 `failed to load manifest for workspace member` | 构建上下文缺成员目录；本 Dockerfile 只 COPY 了 `packages/`、`apps/android/rust/{Cargo.toml,build.rs,src}`、`apps/web-v7/{4 files}`。新增 workspace 成员时要同步 COPY |
| 构建很慢 / 上下文几个 GB | 没走 BuildKit 的 `.dockerignore`：确认 `DOCKER_BUILDKIT=1`（Docker 23+ 默认）、且用 `-f deploy/Dockerfile.server`（配套 `deploy/Dockerfile.server.dockerignore`） |

---

## 6. 历史：旧版 443/9090/19090（勿用）

> ⚠️ 以下为 **v1 时代**部署（CrossDesk 血统 `services/server` + 独立 `sglink_relay`），已被 v8 取代。
> `services/server` 与旧脚本已于 2026-12-27（WP19h）删除，以下命令仅历史记录、**不可直接执行**。
> 宿主机上这些容器**仍在运行**（`sglink-server` 9090、`sglink_relay` 19090、`sglink-web` 8080），本文档的操作**不要**作用到它们。

旧版端口规划：

| 端口 | 服务 | 对外 |
|---|---|---|
| 443 | nginx 反代 | ✅ 唯一对外 |
| 9090 | `sglink-server`（旧信令，自带 TLS） | ❌ 仅本机 |
| 19090 | `sglink_relay`（跨网中继，裸 TCP） | ❌ 仅 127.0.0.1（nginx stream 分流） |
| 8080 | `sglink-web` | ❌ 仅本机 |

旧版启停与验证（仅备查；`services/server` 已删除，命令不可执行）：

```bash
cd services/server && docker compose up -d --build
docker compose ps && ss -ltnp | grep 19090        # 期望 127.0.0.1:19090
printf 'SGLINK-SIGNAL TAKE test box\n' | nc -q1 127.0.0.1 19090   # 期望 SGLINK-NONE
printf 'SGLINK-LOOKUP 621359144\n' | nc -q1 127.0.0.1 19090
```

旧版 443 stream 分流（`ssl_preread`：非 TLS → 中继，TLS → 信令）见 [`端口说明.md`](端口说明.md) 与 [`nginx-sglink.conf`](nginx-sglink.conf)。

---

## 7. 实测记录（2026-12-27，Docker Desktop for macOS）

> 环境：macOS 12.6.9 x86_64 / Docker 28.1.1 / Docker Compose v2.35.1-desktop.1 / 镜像 `sglink/server:v8`（102 MB）。
> 宿主既有容器（`sglink_relay` 19090、`sglink-server` 9090、`sglink-web` 8080、`sglink-host` 5901、`dpanel`、`n8n` …）**全程未动**；9585/9588/9589 在部署前均空闲（`lsof` 无输出）。

### 7.1 构建

```text
# docker compose -f deploy/compose.server.yaml build --progress=plain | tail
#6  [build 1/9] FROM docker.io/library/rust:1-bookworm@sha256:ee8a3230f035…   # 拉取 ~3 分钟
#17 [build 9/9] RUN cargo build --release --locked -p sglink-server
#17 1.667 info: syncing channel updates for 1.100.1-x86_64-unknown-linux-gnu
#17 3.000 info: latest update on 2026-11-27 for version 1.100.1 (20ddd0171 2026-11-25)
#17 348.7    Compiling rusqlite v0.44.0
#17 350.4    Compiling sglink-server v0.1.0 (/src/packages/domain/sglink-server)
#17 359.3     Finished `release` profile [optimized] target(s) in 5m 49s
#17 359.6 sglink-server 0.1.0
#22 [sglink-v8-server] exporting to image
 sglink-v8-server  Built
```

→ 首次构建端到端约 **8 分钟**（含拉基础镜像 ~3 分钟；Rust 编译 5m49s）。
镜像层：`debian:bookworm-slim` 74.9 MB + apt(15.2) + 二进制(5.8) + 入口脚本 ≈ **102 MB**。

### 7.2 启动

```text
$ docker compose -f deploy/compose.server.yaml up -d
 Container sglink-v8-server  Started

$ docker compose -f deploy/compose.server.yaml ps
NAME               IMAGE              COMMAND                  SERVICE            STATUS                    PORTS
sglink-v8-server   sglink/server:v8   "/usr/bin/tini -- /u…"   sglink-v8-server   Up 15 seconds (healthy)   0.0.0.0:9585->9585/tcp, 0.0.0.0:9589->9589/tcp, 127.0.0.1:9588->9588/tcp

$ docker logs sglink-v8-server
[sglink-entrypoint] 已生成随机 admin token 并写入 /data/admin-token
[sglink-entrypoint] SGLINK_ADMIN_TOKEN=065a655a…8e56
[sglink-entrypoint] SGLINK_TURN_SECRET 未设置 → /api/turn-credentials 将返回 503 turn_disabled（L4 TURN 不可用）
[sglink-server] role all
[sglink-server] sqlite database: /data/sglink.db
[sglink-server] signal + relay listening on 0.0.0.0:9585 (ws: /ws, relay: /relay?token=..., auth: /api/auth/*, devices: /api/devices*, turn: /api/turn-credentials [disabled: set SGLINK_TURN_SECRET], health: /health)
[sglink-server] admin console + API listening on 0.0.0.0:9588 (/, /admin, /api/admin/*, /health)
[sglink-server] web client listening on 0.0.0.0:9589 (/, /app, /app.js, /app.css, /favicon.svg, /health)
```

### 7.3 端口映射（docker inspect）

```text
$ docker inspect sglink-v8-server --format '{{json .NetworkSettings.Ports}}'
{
  "9585/tcp": [{"HostIp": "0.0.0.0",   "HostPort": "9585"}],
  "9588/tcp": [{"HostIp": "127.0.0.1", "HostPort": "9588"}],
  "9589/tcp": [{"HostIp": "0.0.0.0",   "HostPort": "9589"}]
}

$ lsof -nP -iTCP:9585 -iTCP:9588 -iTCP:9589 -sTCP:LISTEN
COMMAND    PID    NAME
com.docke  71889  *:9585
com.docke  71889  127.0.0.1:9588     ← 管理台只在回环
com.docke  71889  *:9589

$ docker inspect sglink-v8-server --format 'RestartPolicy={{.HostConfig.RestartPolicy.Name}} StopSignal={{.Config.StopSignal}} Log=…'
RestartPolicy=unless-stopped StopSignal=SIGINT Log=json-file map[max-file:3 max-size:20m]
```

> `lsof` 里看到的是 Docker Desktop 的端口代理进程（`com.docker.backend`），不是容器内进程 —— Linux 宿主上会显示 `docker-proxy`/容器进程。

### 7.4 端点验证（宿主机）

```text
$ curl -s http://127.0.0.1:9585/health
{"ok":true,"online_devices":0,"role":"all","service":"sglink-server","time":1798335066,"uptime_secs":18,"version":"0.1.0"}   HTTP 200

$ curl -sI http://127.0.0.1:9589/ | head -6
HTTP/1.1 200 OK
content-type: text/html; charset=utf-8
cache-control: no-store
content-security-policy: default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' http: https: ws: wss:; …
x-content-type-options: nosniff
referrer-policy: no-referrer
$ curl -s http://127.0.0.1:9589/ | grep -o '<title>[^<]*</title>'
<title>SgLink · Web 客户端</title>

$ curl -sI http://127.0.0.1:9588/ | head -2
HTTP/1.1 200 OK
content-type: text/html; charset=utf-8
$ curl -s http://127.0.0.1:9588/admin | grep -o '<title>[^<]*</title>'
<title>SgLink 管理台</title>

$ curl -s -i -N --max-time 3 -H "Connection: Upgrade" -H "Upgrade: websocket" \
    -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
    http://127.0.0.1:9585/ws | head -4
HTTP/1.1 101 Switching Protocols
connection: upgrade
upgrade: websocket
sec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=

$ curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:9585/relay
400
$ curl -s -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:9585/api/turn-credentials
503      # {"error":"turn_disabled",...} —— 未配 SGLINK_TURN_SECRET 的预期行为

$ curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:9588/api/admin/stats        # 无 token
401      # 已配 token → 401；未配 → 503 admin_disabled
```

### 7.5 信令 + 自研中继 + 管理 API 冒烟（`node deploy/smoke-signaling.mjs`）

```text
# SgLink v8 冒烟：127.0.0.1:9585
PASS  GET /health 200 + ok:true — {"ok":true,"online_devices":0,"role":"all","service":"sglink-server",…}
PASS  /ws register smoke-a — {"connections":1,"device_id":"smoke-a","op":"register","type":"ack"}
PASS  /ws register smoke-b — {"connections":1,"device_id":"smoke-b","op":"register","type":"ack"}
PASS  /ws lookup 看得到对端在线 — {"connections":1,"device_id":"smoke-b","online":true,"type":"lookup_result"}
PASS  /ws signal 投递成功 — ack={"delivered":1,"op":"signal","to":"smoke-b","type":"ack"} rx={"data":{"hello":"sglink"},"from":"smoke-a","to":"smoke-b","type":"signal"}
PASS  POST /api/relay-token — {"device_id":"smoke-a","expires_in_secs":30,"ok":true,"pair_timeout_secs":15,"relay_path":"/relay?token=1714…","token":"1714…"}
PASS  /relay 无 token → 400 — status=400
PASS  /relay 两端配对并双向转发二进制帧 — sent=02010203deadbeef recv=02010203deadbeef
PASS  GET 9588 /health 200 — {"ok":true,"role":"all","service":"sglink-admin",…}
PASS  GET 9588 /api/admin/stats（带 token） — {"active_sessions":0,"admin_configured":true,"devices":0,"ok":true,"online_devices":0,"turn_configured":false,"users":0,…}
# 全部通过
```

非法 token 的 `/relay`（WS 升级成功后由服务端发错误帧再关闭）：

```text
$ node -e 'const ws=new WebSocket("ws://127.0.0.1:9585/relay?token=deadbeef"); …'
frame: {"code":"relay_token_invalid","message":"relay token is unknown, already used, or was cancelled","type":"error"}
closed: 1005
```

### 7.6 Rust 客户端端到端（`sglink-flow` 示例 → 容器内服务端）

```text
$ ./target/debug/examples/web_host_stream --l3-only --device-id RUSTHOST1 --server 127.0.0.1:9585 --accept-timeout-secs 15
[web_host_stream] server=127.0.0.1:9585 local_device_id=RUSTHOST1 rtc=Lan l2=false l3=true video=320x240@15fps frames=30 input_grace_ms=5000
[web_host_stream] REGISTERED local_device_id=RUSTHOST1
[web_host_stream] READY peer_id=<browser> role=answerer l2=false l3=true
[web_host_stream] ACCEPT_TIMEOUT after 15s
[web_host_stream] DONE connections=0

$ curl -s http://127.0.0.1:9585/health
{"ok":true,"online_devices":1,…}          ← Rust 客户端经容器内服务端 /ws 上线

$ node -e '…lookup RUSTHOST1…'
lookup_result: {"connections":1,"device_id":"RUSTHOST1","online":true,"type":"lookup_result"}
```

（浏览器侧 `?l3=1` 才能走 L3；这里只验证了 Rust 客户端的注册/在线状态与协议互通，未跑浏览器 DataChannel。）

### 7.7 SQLite 持久化（重启后仍在）

```text
$ curl -X POST /api/auth/register  {"email":"docker@example.com","username":"dockercheck",…}
{"expires_at":1800927123,"expires_in_secs":2592000,"ok":true,"token":"cbd5f527…","token_type":"Bearer","user":{"email":"docker@example.com","id":1,"username":"dockercheck"}}
$ curl -X POST /api/devices  (Bearer)   {"device_id":"docker-host-1","name":"Docker 宿主","platform":"linux"}
{"created":true,"device":{…},"ok":true}

$ docker compose -f deploy/compose.server.yaml restart sglink-v8-server
$ curl -s /api/auth/me   -H "authorization: Bearer cbd5f527…"
{"ok":true,"user":{"created_at":1798335123,"email":"docker@example.com","id":1,"username":"dockercheck"}}
$ curl -s /api/devices   -H "authorization: Bearer cbd5f527…"
{"devices":[{"created_at":1798335124,"device_id":"docker-host-1","name":"Docker 宿主","platform":"linux",…}],"ok":true}
$ docker logs sglink-v8-server | grep 'admin token 来自'
[sglink-entrypoint] admin token 来自 /data/admin-token（持久化，重启不变）
```

### 7.8 运行身份（非 root）

```text
$ docker exec sglink-v8-server sh -c 'for p in /proc/[0-9]*; do grep -H "^Name" $p/status; grep -H "^Uid" $p/status; done'
/proc/1/status:Name:	tini
/proc/1/status:Uid:	0	0	0	0
/proc/7/status:Name:	sglink-server
/proc/7/status:Uid:	10001	10001	10001	10001
$ grep Cap /proc/7/status
CapInh/CapPrm/CapEff: 0000000000000000        ← 无任何 capability
```

> macOS 上 `deploy/data` 里文件的 uid 在容器内显示为 `0:0`（Docker Desktop 的 virtiofs 共享会虚拟化属主），
> 但**写入者是 uid 10001**、目录属主是 `10001:10001`，功能正常。Linux 宿主上文件属主会是 `10001:10001`。
> `admin-token` 由入口脚本以 root 创建（`0600`），只在下次启动时被 root 读取，不影响安全边界。

### 7.9 遗留 / 未验证

- **未跑浏览器**：9589 页面只验证了 HTML/资源/安全头与 Rust 客户端互通；Chrome + DataChannel 的完整链路见 `docs/ai/调研-nginx-TLS-反代实测.md`（那是 nginx 拓扑，不是本 compose）。
- **未配 coturn**（2026-12-27 当时的本机 compose 实测）：`9585/UDP`、`9586/UDP` 未在本机实测（本机已有旧 `turnserver 3480`，为不动既有服务未启动 coturn）。TURN 凭据端点只验证了「未配 secret → 503」。**2026-12-28 更新**：v0.6.0 已内置 coturn，本机（镜像 `v0.6.0-test` 映射 19585/19586）与远端 192.168.1.100 实测 STUN Binding + TURN Allocate 均通过，见 §1.10。
- **nginx 443 未在本 compose 上实测**（模板与实测见 `docs/ai/调研-nginx-TLS-反代实测.md`，那是 high-port 映射的等价拓扑）。
- 未测长时间运行、并发压力、SIGINT 优雅退出的实际耗时（只确认 `stop_signal: SIGINT` 已配置）。
- 构建缓存 9 GB（`docker builder prune` 可回收）。
