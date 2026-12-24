# coturn 部署（SgLink v7 9585/9586）

> 依据：`docs/连接与端口方案-v7-四级回落.md`、`docs/端口规划-v6-9585-简化方案.md` §9–§11。
> 本目录给 **v7** 的 coturn 模板：**9585/UDP = STUN + TURN 控制**，**9586/UDP（+9587） = TURN 中继**（multiplex-peer）。
> ⚠️ 2026-12-25 真实联调修订（见 [调研-真实STUN-TURN-联调.md](../../docs/调研-真实STUN-TURN-联调.md)）：
> ① TURN 客户端 URL 要写 **9585**（控制端口），不是 9586；
> ② **multiplex-peer 单端口下两端 relay-only 会冲突**（relay 候选相同 → coturn 400）；`relay-threads=2` 只是概率性（线程按 hash 分配，非轮询）。
> → **模板默认改为标准 TURN 端口池（`min-port=50000 max-port=60000`，不开 multiplex-peer）**，已实测两 relay-only 通过；multiplex-peer 仅作节省端口的备选（见 docs §10）。
> 同号补丁：[`coturn-multiplex-peer-same-port.patch`](coturn-multiplex-peer-same-port.patch)（**已实测**，见下「实测（2026-12-25）」）；
> 完整过程/证据：[`docs/调研-coturn-multiplex-peer-实测.md`](../../docs/调研-coturn-multiplex-peer-实测.md)。

## 端口（v7）

| 端口 | 协议 | 用途 | 备注 |
|---|---|---|---|
| 9585 | UDP | STUN + TURN 控制 | `--listening-port=9585`；**加 `--no-tcp`**（9585/TCP 是 sglink-server 信令） |
| 9586 | UDP | TURN 中继（multiplex-peer） | 每 relay 线程 1 端口；IPv4+IPv6 同号需补丁（已实测） |
| 9587 | UDP | TURN 中继（线程 1） | 仅 `relay-threads=2` 时；同号 v4+v6 |
| 50000–60000 | UDP | 按需：标准 TURN 端口池 | 只有关掉 `--multiplex-peer` 才生效 |

## 关键点

1. **必须 `--no-tcp`**：coturn 默认同时监听 TCP 9585 → 和 `sglink-server` 的 9585/TCP 冲突。
2. **multiplex-peer**（coturn ≥ 4.19；4.19.2 有该功能，但**仅 Linux 生效**）：把「每会话一个中继端口」压成「每线程一个端口」：
   - 只配 IPv4 `relay-ip` → 只 bind **9586/UDP 一个**（`relay-threads=1`）；
   - 同时配 IPv6 → stock 会占 9586（v4）+ 9587（v6）；
   - **C 方案（v4+v6 同号 9586）**：打 [`coturn-multiplex-peer-same-port.patch`](coturn-multiplex-peer-same-port.patch) 后，`relay-threads=1` 时 IPv4 与 IPv6 **共用 9586/UDP**（两个 socket、一个端口号）；已实测通过，见下。
3. **TURN 鉴权**与 `sglink-server` 一致：`use-auth-secret` + `static-auth-secret=$SGLINK_TURN_SECRET`；
   `POST /api/turn-credentials` 返回 `username=<expiry>:<name>`、`password=base64(HMAC-SHA1(secret, username))`。
4. **IPv6-only / 双栈**：v7 默认 A = 只开 IPv4 中继（9586/UDP 一个）；IPv6 客户端走 IPv4 也能用。要 IPv4+IPv6 同号（C 方案）→ 打补丁并加 IPv6 `relay-ip`（`relay-threads=1`）。
5. **验证**：
   ```bash
   ss -ulnp | grep -E '9585|9586'                     # 期望 9585/UDP + 9586/UDP
   python3 - <<'PY'                                   # STUN binding（9585/UDP）
   import socket,os
   s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.settimeout(2)
   s.sendto(b'\x00\x01\x00\x00\x21\x12\xa4\x42'+os.urandom(12),('sglink.jdouzi.net',9585))
   print(len(s.recvfrom(512)[0]))
   PY
   ```
   TURN 实测：用 `POST https://<host>:9585/api/turn-credentials` 取凭据 → 浏览器/webrtc-rs 以 `iceTransportPolicy=relay` 连接 → 看 `tcpdump -ni any udp port 9586`。
   > ⚠️ **TURN 客户端 URL 必须写控制端口 9585**（`turn:<host>:9585?transport=udp`）；9586 只是 coturn 在 `XOR-RELAYED-ADDRESS` 里通告的中继地址，**不能**当 TURN URL（实测指 9586 时拿不到任何 relay 候选）。见下「真实 WebRTC 联调」。
6. **4.19.2 配置选项注意**（实测发现，示例配置已修正）：
   - **没有 `no-dtls`**：写了会 `WARNING Bad configuration format: no-dtls`；DTLS 默认就是关闭的（只有 `--dtls` 才开）→ 删掉该行。
   - `no-cli` 已弃用（会打 `ERROR no-cli option is deprecated, see --cli`）→ 用 **`cli=no`**（实测无报错）。

## 实测（2026-12-25）：multiplex-peer IPv4+IPv6 同号 9586/UDP（C 方案）

> 结论：**Linux 上通过**（本机回环、临时端口 19585/19586）。补丁可对 coturn **4.19.2**（commit `32d62f3`）干净 apply。
> 原始日志/完整命令见 [`docs/调研-coturn-multiplex-peer-实测.md`](../../docs/调研-coturn-multiplex-peer-实测.md)。
> 未在生产公网服务器/浏览器 WebRTC 上验证（见「限制」）。

### 环境与前提

- coturn **4.19.2**（tag `4.19.2`，commit `32d62f3be6180bd9e870e5d5bb4c047075b4627c`）。
- 宿主 macOS 12.6.9 x86_64；**4.19.2 的 multiplex-peer 初始化是 Linux-only**（`src/apps/relay/netengine.c` 的 `#if defined(__linux__)`）→ macOS 本机构建上 `--multiplex-peer` 不生效（静默走标准端口池）；**实测在 Docker `debian:bookworm-slim`（Linux 6.10）里做**。
- 构建依赖（容器内）：`cmake 3.25.1`、`gcc 12.2`、`libevent-dev 2.1.12`、`libssl-dev 3.0.22`、`libmicrohttpd-dev 0.9.75`、`libsqlite3-dev 3.40.1`。
  - 4.19.2 **需要 OpenSSL 3**（`openssl/decoder.h`；Debian bullseye 的 OpenSSL 1.1.1 编不过）；
  - 非 FUZZER 构建**强制需要 libmicrohttpd**（Prometheus 模块；即使运行时不启用）。
- 测试端口：TURN 控制 `19585/UDP`、中继 `19586/UDP`（高位临时端口；**未触碰**本机既有 turnserver 3480 与 9585/9586，也未改 `/tmp/turnserver-sglink.conf`）。

### 构建与补丁 apply

```bash
git clone --depth 1 --branch 4.19.2 https://github.com/coturn/coturn /tmp/coturn-src
cd /tmp/coturn-src
git apply /path/to/sglink/deploy/coturn/coturn-multiplex-peer-same-port.patch   # 4.19.2 干净 apply（git apply --check OK）

# 需先装好 libevent / OpenSSL 3 / libmicrohttpd / sqlite 开发包（见上）
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF
cmake --build build -j
# 产物：build/bin/turnserver、build/bin/turnutils_uclient、build/bin/turnutils_peer、build/bin/turnadmin ...
```

补丁内容（4 个文件，`+95/−38`）：
- `src/apps/relay/ns_ioalib_engine_impl.c`
  - 端口公式：`port_v4_calc = base_port + thread_id`，`port_v6_calc = port_v4_calc`（同号）；
  - `mp_open_socket()` 对 `AF_INET6` 显式 `setsockopt(IPV6_V6ONLY=1)`，并用 `mp_bind_socket()` 直接 `bind()`（绕过 `addr_bind()`，因为后者对所有 v6 socket 强制 `IPV6_V6ONLY=0`）；
- `src/apps/relay/netengine.c`：端口范围校验/日志改成每线程 1 个端口（`base .. base+threads-1`）；
- `src/apps/relay/mainrelay.c`：`--help` 文本同步；
- `docs/multiplex-peer.md`：端口公式/表格/防火墙端口数同步。

### 验证记录（临时端口 19585/19586）

测试配置（`relay-ip` 按用例增减；其余相同）：

```ini
listening-ip=127.0.0.1
listening-port=19585
no-tcp
no-tls
fingerprint
relay-ip=127.0.0.1
relay-ip=::1
multiplex-peer
multiplex-peer-port=19586
relay-threads=1
lt-cred-mech
allow-loopback-peers
userdb=/test/turndb
realm=sglink
verbose
```

（`allow-loopback-peers` 仅回环测试需要，生产不要开；`lt-cred-mech` 必填，否则默认匿名放行。）

| # | 构建 | `relay-ip` | 期望 | 实测 `ss -ulnp` | 结果 |
|---|---|---|---|---|---|
| 1 | **stock**（未打补丁） | 127.0.0.1 + ::1 | 19586(v4) + 19587(v6) | `127.0.0.1:19586` + `[::1]:19587` | ✅ 对照 |
| 2 | 补丁 | 127.0.0.1 | 只 1 个 v4 中继端口 | `127.0.0.1:19586`（无 v6） | ✅ |
| 3 | 补丁 | 127.0.0.1 + ::1 | **同端口 v4+v6** | `127.0.0.1:19586` + `[::1]:19586` | ✅ **核心** |
| 4 | 补丁 | 0.0.0.0 + :: | 通配同端口 v4+v6 | `0.0.0.0:19586` + `[::]:19586` | ✅ |
| 5 | 补丁，`relay-threads=2` | 127.0.0.1 + ::1 | 19586、19587 各 v4+v6 | 19586/19587 各 v4+v6 | ✅ |
| 6 | 仅改公式、未加 V6ONLY | 0.0.0.0 + :: | （预期冲突） | v4 绑定后 v6 `bind()` errno=98 | ✅ 证明 V6ONLY 必要 |
| 7 | 补丁 | 127.0.0.1 + ::1 | TURN v4 分配/中继 | relay `127.0.0.1:19586`；5/5；0 丢包 | ✅ |
| 8 | 补丁（+`listening-ip=::1`） | 127.0.0.1 + ::1 | TURN v6 分配/中继 | relay `::1:19586`；5/5；0 丢包 | ✅ |

关键日志（用例 3，补丁后 v4+v6）：

```text
multiplex-peer: 1 thread(s), port range 19586-19586 (IPv4+IPv6 share each port)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19586
```

stock 对照（用例 1）：

```text
multiplex-peer: 1 thread(s), port range 19586-19587 (IPv4+IPv6 per thread)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19587
```

`ss -ulnp`（用例 3）：

```text
UNCONN 0  0  127.0.0.1:19585  0.0.0.0:*  users:(("turnserver",pid=2294,fd=14))
UNCONN 0  0  127.0.0.1:19586  0.0.0.0:*  users:(("turnserver",pid=2294,fd=12))
UNCONN 0  0  [::1]:19586      [::]:*     users:(("turnserver",pid=2294,fd=13))
```

TURN 分配 + 中继（补丁后，`relay-ip=127.0.0.1 + ::1`）：

```bash
# IPv4：控制走 127.0.0.1:19585；对端 127.0.0.1:19999
turnutils_peer -L 127.0.0.1 -p 19999 -v
turnutils_uclient -u testuser -w testpass -p 19585 -n 5 -m 1 -c --no-even-port \
  -e 127.0.0.1 -r 19999 -v 127.0.0.1
#   → IPv4. Received relay addr: 127.0.0.1:19586
#   → start_mclient: tot_send_msgs=5, tot_recv_msgs=5
#   → Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
```

```bash
# IPv6：控制走 ::1:19585，-x 请求 IPv6 relay；对端 ::1:19999
turnutils_peer -L ::1 -p 19999 -v
turnutils_uclient -x -u testuser -w testpass -p 19585 -n 5 -m 1 -c --no-even-port \
  -e ::1 -r 19999 -v ::1
#   → IPv6. Connected to: ::1:19585
#   → IPv6. Received relay addr: ::1:19586
#   → start_mclient: tot_send_msgs=5, tot_recv_msgs=5
#   → Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
```

- 服务端日志确认鉴权与绑定：`realm <sglink> user <testuser>: incoming packet ALLOCATE processed, success`、`CHANNEL_BIND processed, success`。
- `--no-even-port` 必须加：`turnutils_uclient -c` 默认可能带 EVEN-PORT，`multiplex-peer` 不支持 EVEN-PORT（会拒绝）。
- 同一个 uclient 进程里出现 2 个 allocation 都拿到 `127.0.0.1:19586`（共享端口可同时服务多个 allocation）。

### 结论 / 限制

- ✅ **C 方案成立**：补丁后 1 个 relay 线程只用 **1 个端口号**，IPv4 与 IPv6 同时绑定该端口（`127.0.0.1:19586` + `[::1]:19586`）；v4/v6 的 TURN Allocate 都返回同号 relay 地址，5/5 包往返、0 丢包。
- ✅ 只配 IPv4 `relay-ip` → 只 bind 1 个 v4 中继 socket（不会多开 v6）。
- ✅ 多线程：每线程 1 个端口号（`--relay-threads=N` → 9586..9586+N−1，每个端口 v4+v6 两个 socket）；**默认仍用 `--relay-threads=1`**（只占 9586）。
- ⚠️ **V6ONLY 不能省**：4.19.2 的 `addr_bind()` 会给 v6 socket 强制 `IPV6_V6ONLY=0`；`relay-ip=0.0.0.0` + `::` 通配时，v6 `bind()` 会 `EADDRINUSE`（errno=98）。配具体公网 IP 时可能碰巧不冲突，但补丁仍显式设 v6-only。
- ⚠️ **4.19.2 的 multiplex-peer 只在 Linux 启用**（macOS 本机构建/Homebrew 二进制上 `--multiplex-peer` 会被 `#if defined(__linux__)` 编译掉，静默走标准端口池）。生产是 Linux 没问题；别在 macOS 上验收该特性。
- ⚠️ 4.19.2 配置兼容：`no-dtls` 不是合法选项（`Bad configuration format`；DTLS 默认关）；`no-cli` 已弃用（用 `cli=no`）。示例配置已同步修正。
- 未验证：公网/云安全组放行、真实浏览器 WebRTC（relay-only）、多会话并发/压测、长期稳定性、`use-auth-secret` 路径、coturn 升级后的补丁 rebase。
- 上游 `multiplex-peer` 是非标准扩展；本补丁是**本地 fork 改动**，升级 coturn 需重新 apply（版本锁 4.19.2）。

## 真实 WebRTC 联调（2026-12-25，WP7o）

用真实补丁版 coturn 4.19.2（Docker，临时端口 19585/19586 + 第二实例 19595/19596，REST 鉴权）实测 webrtc-rs 0.21.5 / FlowClient：

- ✅ **L2 真 STUN**：`RtcConfig::l2_url("stun:127.0.0.1:19585")` → offer/answer 各 2 条 `typ srflx`；DataChannel 双向文本/二进制 OK。
- ✅ **L4 真 TURN（两端 relay-only，各连一台 coturn）**：A=19585/19586、B=19595/19596 → SDP 只有 `typ relay`（19586/19596），`ALLOCATE`/`CREATE_PERMISSION`/`CHANNEL_BIND` success，DataChannel 双向 OK；pcap 显示 19586 ↔ 19596 各 36 包。
- ✅ **FlowClient 端到端**：in-process `RunningServer` + `/api/turn-credentials`（`username=<expires>:alice/bob`）→ `Level::Turn` / `"TURN 中继"`，收发 OK。
- ❌ **同一台 multiplex-peer（`relay-threads=1`）上两个 relay-only peer 建连失败**：双方 relay 候选都是同一个 `127.0.0.1:19586`（生产即同一 `<公网IP>:9586`），coturn 第二个 allocation 注册同 peer 被拒 `400 Peer address already used by another multiplex-peer allocation`。**v7 默认「单实例单端口 multiplex-peer」与 L4「两端都走 TURN」存在结构性冲突**（需改用标准 TURN 端口池/多线程/多实例等，待 lead 决策；本轮未改部署默认值）。
- **F2 后续实验（task-24）**：同一实例 `relay-threads=2`（19586/19587，每端口 v4+v6 同号）下两个 relay-only peer **可建连**（relay 候选 19586/19587 不同；pcap 19586=36、19587=36），但只在两端恰好落到不同 relay 线程时成立（容量≈线程数，需放行端口段，非通用解）；`relay-threads=1` + **仅 offerer 有 TURN 凭据**（answerer host+srflx）也**可建连**（pcap 19586=114）。详见 `docs/调研-真实STUN-TURN-联调.md` §9 与 `scripts/interop-stun-turn/run.sh rt2|onesided`。
- ❌ **TURN URL 指 9586（中继端口）→ 0 relay 候选、无 ALLOCATE**；必须指 9585 控制端口（见上「关键点」5 的 ⚠️）。当前 `RtcConfig::l4` / `FlowConfig` 默认 / `SGLINK_TURN_URLS` 默认仍写 9586，需按实测修正（未在本次写范围）。
- ⚠️ Docker 测试环境用 `external-ip=127.0.0.1/<容器IP>` public/private 形式（单 IP 形式会 `403 Forbidden IP`）；STUN `srflx` 是 Docker 网关地址（NAT 改写源端口），ICE 实际用 host 候选。

复现：`scripts/interop-stun-turn/run.sh all`（起容器 → 生成凭据 → 跑 STUN/单实例对照/双实例 TURN/Flow L2+L4 → 抓包 → 清理）。完整环境/配置/日志/SDP/结论/未决见 [`docs/调研-真实STUN-TURN-联调.md`](../../docs/调研-真实STUN-TURN-联调.md)。

## 现状

- ✅ **本地 Linux 容器实测通过**（2026-12-25）：同号补丁 + `relay-ip` v4+v6 → `9586/UDP` 同号绑定；`turnutils_uclient` v4/v6 分配/中继均成功（测试用 19585/19586）。
- ⬜ **未在生产服务器实测**（公网 IP/`external-ip`/安全组/浏览器 WebRTC）；部署时按上面方式打补丁，或先用 IPv4-only（A 方案）。
- 之前的旧方案（443/3480/50000–60000 段）见 `deploy/README.md`（旧，已被 v7 取代）。
