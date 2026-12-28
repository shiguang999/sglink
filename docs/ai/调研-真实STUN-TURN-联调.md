# 调研：真实 coturn STUN 9585 / TURN 9586 ↔ webrtc-rs 联调实测（WP7o / task-23）

> 任务：**WP7o / task-23**。日期：**2026-12-25**（实测日志 UTC `2026-12-24T17:07:20–17:07:59` = CST `2026-12-25 01:07`）。
> 相关：[连接与端口方案-v7-四级回落.md](../deploy/连接与端口方案-v7-四级回落.md) · [端口规划-v6-9585-简化方案.md](../deploy/端口规划-v6-9585-简化方案.md) §9–§11 · [调研-coturn-multiplex-peer-实测.md](调研-coturn-multiplex-peer-实测.md) · [deploy/coturn/README.md](../../deploy/coturn/README.md) · [packages/core/sglink-rtc/README.md](../../packages/core/sglink-rtc/README.md) · [packages/core/sglink-flow/README.md](../../packages/core/sglink-flow/README.md)
> 产出：本文件 · [`scripts/interop-stun-turn/`](../../scripts/interop-stun-turn) · [`packages/core/sglink-flow/examples/interop_stun_turn.rs`](../../packages/core/sglink-flow/examples/interop_stun_turn.rs) · [`packages/core/sglink-flow/examples/interop_flow.rs`](../../packages/core/sglink-flow/examples/interop_flow.rs) · `deploy/coturn/README.md` 追加「真实联调」小段。

## 0. 结论（先看）

**webrtc-rs 0.21.5 的 STUN 客户端与 TURN 客户端都能与真实（补丁版）coturn 4.19.2 正常互通**，但实测暴露了 **两个必须由 lead 决策/修复的问题**（都不是 webrtc-rs 的 bug）：

| 项 | 结果 | 证据 |
|---|---|---|
| **L2 真 STUN**（`RtcConfig::l2_url("stun:127.0.0.1:19585")`） | ✅ 通过 | offer/answer 各出现 **2 条 `typ srflx`**（+2 host）；ICE/DTLS/SCTP 建连；DataChannel 双向文本 + 二进制 OK；pcap 19585 上 2 个 STUN 请求 + 2 个应答（20B/40B） |
| **L4 真 TURN，两端 relay-only，各连一台 coturn**（A: 19585/19586；B: 19595/19596，同 secret） | ✅ 通过 | offer 仅 2 条 `typ relay` `127.0.0.1:19586`、answer 仅 2 条 `typ relay` `127.0.0.1:19596`；`ALLOCATE`/`CREATE_PERMISSION`/`CHANNEL_BIND` 全 success；DataChannel 双向文本+二进制 OK；pcap：**19586 36 包、19596 36 包**（中继互发） |
| **L4 真 TURN，两端 relay-only，连同一台 multiplex-peer 实例**（v7 默认 `relay-threads=1` 单端口） | ❌ **失败（预期对照）** | 双方 relay 候选都是 `127.0.0.1:19586`；coturn 日志 `CREATE_PERMISSION ... error 400: Peer address already used by another multiplex-peer allocation`；等待 ChannelOpen 超时 |
| **FlowClient 端到端**（in-process `RunningServer` + `/api/turn-credentials` + 真 STUN / 真 TURN） | ✅ 通过 | L2：`final_level=Some(P2p)`；L4：`final_level=Some(Turn)` + `transport_label="TURN 中继"`，`username=…:alice/bob`，收发 OK |
| **错误 TURN URL 对照**：把 `turn:127.0.0.1:19586?transport=udp`（中继端口）当控制端口 | ❌ 0 relay 候选 | SDP 无任何候选；coturn 无 ALLOCATE；证明 **TURN URL 必须指向 9585 控制端口** |
| **F2 后续实验（task-24）**：单实例 `relay-threads=2`（19586/19587，每端口 v4+v6 同号），两端 relay-only | ✅ 通过 | 两 peer 拿到**不同** relay 候选 `127.0.0.1:19586` / `127.0.0.1:19587`；DataChannel 双向 OK；pcap 19586=36、19587=36；见 §9.1 |
| **F2 后续实验（task-24）**：单实例 `relay-threads=1`，仅 offerer 有 TURN 凭据（answerer host+srflx） | ✅ 通过 | offer 仅 relay（19586）、answer host=8 srflx=6 relay=0；双向 OK；pcap 19586=114；见 §9.2 |
| **标准 TURN 端口池**（task-27）：单实例、无 multiplex-peer、`min-port=19586 max-port=19599`，两端 relay-only | ✅ 通过 | offer relay `127.0.0.1:19596`、answer relay `127.0.0.1:19590`（**不同端口**）；双向 OK；pcap 19590=36、19596=36；见 §10.1 |
| **`relay-threads=2` + 3 个 relay-only 客户端**（task-27 可选） | ❌ 第 3 个同线程冲突 | 3 客户端 `A=19587 B=19586 C=19587`（或三者全 19587）；同端口 pair 被 coturn `400 Peer address already used...` 拒绝、ICE 超时；见 §10.2 |

### 0.1 两个关键发现（必须处理）

**发现 F1（配置/代码 bug）：TURN URL 应指向 9585（STUN + TURN 控制），不是 9586（multiplex-peer 中继）。**
v7 端口表与 `deploy/coturn/turnserver.conf.example` 都写：`9585/UDP = STUN + TURN 控制`，`9586/UDP = TURN 中继`。TURN 客户端（webrtc-rs）的 `turn:` URL 连的是**控制**端口；中继地址由 `XOR-RELAYED-ADDRESS` 下发。本轮实测：

- `turn:127.0.0.1:19585?transport=udp` → Allocate 成功，relay 候选 `127.0.0.1:19586` ✅
- `turn:127.0.0.1:19586?transport=udp` → 没有任何 relay 候选，coturn 日志无 ALLOCATE ❌

但当前代码/默认值仍按「9586 是 TURN URL」写：

- `packages/core/sglink-rtc/src/config.rs`：`IceServer::turn(host)` → `turn:{host}:9586?transport=udp`；`RtcConfig::l4(host, …)` 同；
- `packages/core/sglink-flow/src/config.rs`：`DEFAULT_TURN_PORT = 9586`，`FlowConfig` 默认/回退 `turn:<turn_host>:9586?transport=udp`；
- `packages/domain/sglink-server/src/config.rs`：`DEFAULT_TURN_URL = "turn:9586?transport=udp"`（`SGLINK_TURN_URLS` 默认）；
- `deploy/coturn/README.md` 验证段与 `docs/deploy/连接与端口方案-v7-四级回落.md` 里「TURN 9586」的表述（L4 层级叫 TURN 9586 没问题，但 **URL 端口**要写 9585）。

> 影响：按当前默认值部署（`RtcConfig::l4(host, …)`、`SGLINK_TURN_URLS` 默认、FlowConfig 回退），**L4 在真实 coturn 上会拿到 0 个 relay 候选而失败**。本轮用 `l4_url("turn:127.0.0.1:19585?transport=udp", …)` / `SGLINK_TURN_URLS=turn:127.0.0.1:19585?transport=udp` 绕开。
> 建议修法（本轮未改源码，超出写范围）：`IceServer::turn` / `DEFAULT_TURN_PORT` / `DEFAULT_TURN_URL` 改 9585（或明确「TURN URL 指向控制端口 9585，9586 仅是中继端口」并同步全部文档/README/Web 端）；`RtcConfig::l4` 的名字/文档也需同步。另 `RtcConfig::l2(host)` 硬编码 `:9585`，而 `l4(host)` 硬编码 `:9586`，两者不对称，容易踩坑。

**发现 F2（multiplex-peer 架构限制）：同一台 `relay-threads=1` 的 multiplex-peer coturn 上，两个 relay-only peer 无法互相中继。**
`--multiplex-peer` 让同一 relay 线程的所有 allocation **共用一个中继 IP:port**（v7 默认 `relay-threads=1` → 9586）。两个 relay-only 客户端拿到的 relay 候选完全相同（`<公网IP>:9586`；本机测试是 `127.0.0.1:19586`），而 coturn 的 demux 表以「peer IP:port → allocation」为键，要求一个 peer 端点只属于一个 allocation（`docs/multiplex-peer.md` 明说）。于是第二个 allocation 注册同一个 peer 时被拒：

```text
incoming packet CREATE_PERMISSION processed, error 400: Peer address already used by another multiplex-peer allocation
```

→ 双方 ICE 只有 relay 候选时建连超时（本轮 12s 超时，失败）。**这不是 webrtc-rs 的问题**：把 A、B 分别连到两台 coturn 实例（relay 端口 19586 / 19596，各自 relay 候选不同）后，完全相同的 webrtc-rs 代码即成功。

> 影响：v7 默认部署是**一台 coturn、`relay-threads=1`、multiplex-peer 单端口 9586**，而 L4 的典型场景正是「两端都只能走 TURN」。按实测，该拓扑下 L4 不可用。
> 可选方向（均未在真实公网验证，需 lead 决策）：
> 1. **L4 改回标准 TURN 端口池**（关 `--multiplex-peer`，`min-port=50000 max-port=60000`）→ 每个 allocation 拿到唯一 relay 端口，两端 relay-only 可互发；代价是放开 50000–60000/UDP（v7 已预留「按需」）。
> 2. 多 relay 线程（`relay-threads=N` → N 个端口，客户端按连接轮询分线程）：**task-24 后续实验已实测 `relay-threads=2` 可行**（两个 relay-only peer 落到不同线程 → relay 候选 `127.0.0.1:19586` / `19587`，建连成功，见 §9.1）。但只在两端恰好落到**不同线程**时成立；同一线程上的两个 relay-only 客户端仍冲突；容量受线程数限制、需放行端口段（9586..9586+N−1），**不是通用解**。
> 3. 给 coturn 的 multiplex-peer 打补丁，按 allocation 分配不同 relay 地址/端口（破坏「每线程 1 端口」的初衷，工作量大）。
> 4. 只在「一端 relay-only、另一端 host/srflx」时用 multiplex-peer：**task-24 后续实验已实测单实例 `relay-threads=1` 下可行**（A relay-only、B host+srflx；见 §9.2）。真实弱网两端都需中继时不够。
> 5. L4 场景不用 multiplex-peer，其它场景保留——即方案 1。
>
> 结论：**multiplex-peer 单端口（`relay-threads=1`）与「两端 relay-only」的 L4 目标存在结构性冲突**；`docs/ai/调研-coturn-multiplex-peer-实测.md` 当时只测了 uclient 单侧中继，未覆盖本场景。**task-24 后续实验（§9）**证明 `relay-threads=2` 与「单边 TURN」都能绕过该冲突，但各有前提（见 §9.3）。

**发现 F3（仅本机 Docker 测试环境）：`external-ip=127.0.0.1` 单 IP 形式会导致 `403 Forbidden IP`。**
Docker 端口映射下 coturn 看到的 peer 是「通告出去的 relay 地址」。用 `-X 127.0.0.1` 单 IP 形式时，coturn 会把任何 peer `127.0.0.1` 经 `map_addr_from_public_to_private` 映射回私有 relay 地址 `0.0.0.0`，`good_peer_addr` 判为 `ioa_addr_is_zero` → 403。必须用 `external-ip=127.0.0.1/<容器IP>` 的 public/private 形式（详见 §2–§3）。生产公网服务器 `relay-ip=<公网IP>`、无 NAT 映射时不受影响（未在公网验证）。

**未决/未验证**：公网 IP / `external-ip`、云安全组、浏览器 WebRTC、IPv6 端到端、多会话并发/压测、长期稳定性、`relay-threads≥2` 的并发容量、真实手机/多 NAT 场景。详见 §6。

---

## 1. 背景与目标

`docs/ai/计划-v8-实施计划.md` §17（S6）WP7o：用**真实（打补丁的）coturn**验证 SgLink WebRTC 栈与 v7 端口（9585/UDP STUN+TURN 控制、9586/UDP 同号中继）。此前：

- `packages/core/sglink-rtc` 只有本机回环（无 STUN）与仓库内 **mock TURN** 测试（`tests/mock_turn.rs`）；
- `packages/core/sglink-flow` 的 L4 端到端测试用的是 `tests/support/mock_turn.rs`；
- 两个 README 都明确写「真实 coturn 9586/UDP（multiplex-peer 补丁）未验证」。

本轮回答：

1. webrtc-rs 的 ICE/STUN 客户端能否从真实 coturn 拿到 `srflx` 并建连？
2. webrtc-rs 的 TURN 客户端（`Relay` 策略、REST 临时凭据）能否与真实 coturn 完成 Allocate / Permission / ChannelBind 并经 19586 中继收发 DataChannel？
3. `FlowClient` + `RunningServer` 的 `/api/turn-credentials` → L4 全链路是否通？
4. 遇到什么限制/坑？

---

## 2. 环境

| 项 | 值 |
|---|---|
| 宿主 | macOS 12.6.9 (21G726)，x86_64（Intel Mac Pro）；Docker Desktop 28.1.1；容器内 `Linux 6.10.14-linuxkit` |
| coturn | 4.19.2（commit `32d62f3`）+ `deploy/coturn/coturn-multiplex-peer-same-port.patch`；二进制复用上一轮 Linux 构建 `/tmp/coturn-src/build-linux/bin/turnserver`（`--version` = `4.19.2`） |
| 容器 | `debian:bookworm-slim`（Debian 12.15）；运行时依赖：`libmicrohttpd12 libssl3 libevent-2.1-7 libevent-core-2.1-7 libevent-extra-2.1-7 libevent-openssl-2.1-7 libevent-pthreads-2.1-7 libsqlite3-0 iproute2 tcpdump procps ca-certificates`（apt 装完后 `docker commit` 成 `sglink-coturn-interop:4.19.2-runtime` 缓存） |
| 容器镜像 | `sglink-coturn-interop:4.19.2-runtime`（由 `scripts/interop-stun-turn/run.sh` 首次运行时自动构建；仅测试用，不进仓库） |
| 测试端口 | `19585/UDP` 控制+STUN（实例 A）、`19586/UDP` 中继（A）、`19595/UDP` 控制+STUN（实例 B）、`19596/UDP` 中继（B） |
| 端口映射 | `docker run -p 127.0.0.1:19585:19585/udp -p 127.0.0.1:19586:19586/udp -p 127.0.0.1:19595:19595/udp -p 127.0.0.1:19596:19596/udp`（仅 UDP；`--no-tcp`） |
| 容器内 IP | `172.17.0.8`（`docker inspect`；脚本每次读取） |
| Rust | cargo 1.100.1 / rustc 1.100.1；`CARGO_HOME=/tmp/cargo-home`；webrtc-rs `webrtc 0.21.5` |
| 未触碰 | 本机既有 `turnserver`（PID 43364，TCP/UDP 3480）；9585/9586 服务；`/tmp/turnserver-sglink.conf` |

### 2.1 Docker Desktop 的 NAT 细节（影响 STUN 候选与 coturn 配置）

宿主 → 容器发布端口经 Docker Desktop 的 userland proxy / NAT：

- 宿主发往 `127.0.0.1:19585` 的包，在容器 `eth0` 上以「源 `172.17.0.1:<NAT 后的端口>` → 目的 `172.17.0.8:19585`」出现；
- **源端口会被改写**：例如 webrtc-rs 本地 socket 端口 `63966`，STUN 应答里的 `XOR-MAPPED-ADDRESS` 是 `172.17.0.1:56800`；
- 因此 **srflx 候选地址是 Docker 网关 `172.17.0.1:<NAT端口>`**，不是 `127.0.0.1`，宿主无法直接回连它；ICE 实际用 `typ host`（`127.0.0.1:<本地端口>`）建连。**`typ srflx` 出现 + pcap 里 STUN 请求/应答** 足以证明 STUN 生效；真实公网部署时 srflx 应为公网 `IP:port`（未在公网验证）。
- 为了让宿主经发布端口能到 coturn 的中继 socket，容器内必须 `listening-ip=0.0.0.0`、`relay-ip=<容器IP>`，并用 `external-ip=127.0.0.1/<容器IP>` 把 `XOR-RELAYED-ADDRESS` 映射成宿主可达的 `127.0.0.1:<relay端口>`。

---

## 3. coturn 配置与启动

`scripts/interop-stun-turn/run.sh` 生成两份配置（`/tmp/coturn-interop/turnserver-a.conf` / `-b.conf`；`turnserver.conf` 是 A 的副本）：

```ini
# 实例 A（实例 B 把 19585/19586 换成 19595/19596，日志/pid 名不同）
listening-ip=0.0.0.0
listening-port=19585
no-tcp
no-tls
fingerprint
relay-ip=172.17.0.8                 # 容器 eth0 IP（脚本读取 docker inspect）
external-ip=127.0.0.1/172.17.0.8    # public/private 形式；通告 127.0.0.1:19586
multiplex-peer
multiplex-peer-port=19586
relay-threads=1
use-auth-secret
static-auth-secret=<每次运行随机 32 字节 hex，600 权限>
allow-loopback-peers                # 仅本机测试；生产不要开
realm=sglink
cli=no
simple-log
log-file=/interop/turnserver-a.log
verbose
```

启动（容器内）：

```bash
docker exec -d sglink-coturn-interop /coturn-bin/turnserver -c /interop/turnserver-a.conf
docker exec -d sglink-coturn-interop /coturn-bin/turnserver -c /interop/turnserver-b.conf
```

启动日志（`/tmp/coturn-interop/turnserver-a.log`）：

```text
INFO Whitelisting external-ip private part: 172.17.0.8
INFO multiplex-peer: 1 thread(s), port range 19586-19586 (IPv4+IPv6 share each port)
INFO multiplex-peer: thread 0 IPv4 socket bound to 172.17.0.8:19586
INFO IPv4. UDP listener opened on: 0.0.0.0:19585
```

`ss -ulnp`（容器内，脚本保存到 `ss.txt`）：

```text
UNCONN 0  0       0.0.0.0:19585  0.0.0.0:*  users:(("turnserver",pid=7,fd=13))
UNCONN 0  0    172.17.0.8:19586  0.0.0.0:*  users:(("turnserver",pid=7,fd=12))
UNCONN 0  0       0.0.0.0:19595  0.0.0.0:*  users:(("turnserver",pid=13,fd=13))
UNCONN 0  0    172.17.0.8:19596  0.0.0.0:*  users:(("turnserver",pid=13,fd=12))
```

### 3.1 REST 凭据

`use-auth-secret` + `static-auth-secret=<secret>`；按 coturn REST 约定（与 `sglink-server::turn_password` 相同）：

```bash
expires=$(( $(date +%s) + 900 )); user="$expires:interop"
pass=$(printf '%s' "$user" | openssl dgst -sha1 -hmac "$secret" -binary | base64 | tr -d '\n')
# RtcConfig::l4_url("turn:127.0.0.1:19585?transport=udp", user, pass)
```

FlowClient 用例则由服务端 `POST /api/turn-credentials` 签发（`username=<expires>:alice` / `:bob`，`urls` 来自 `ServerOptions.turn_urls`），客户端拿到后 `RtcConfig::l4_url(...)`。

### 3.2 踩坑记录：`external-ip` 单 IP 形式 → 403 Forbidden IP

最初按「`-X <ip>` 单 IP 形式会通告该 IP」配了 `external-ip=127.0.0.1`，结果所有 `CREATE_PERMISSION` 都失败：

```text
realm <sglink> user <…>: incoming packet CREATE_PERMISSION processed, error 403: Forbidden IP (session …0001)
```

原因（读 `ns_turn_msg.c` / `ns_turn_server.c`）：`stun_attr_get_addr_str` 会用 `map_addr_from_public_to_private` 把 peer 地址 `127.0.0.1` 映射回私有 relay 地址 `0.0.0.0`，`good_peer_addr` 的 `ioa_addr_is_zero` 判定为非法 → 403。**改用 `external-ip=127.0.0.1/<容器IP>`** 后 peer `127.0.0.1` 被映射为容器 IP `172.17.0.8`（合法、且在 coturn 的 whitelist 里），中继正常。

> 对照实验：`listening-ip=127.0.0.1 + relay-ip=127.0.0.1`（上一轮风格，容器内 uclient 3/3 成功）→ 证明 `allow-loopback-peers` 与 REST 鉴权本身没问题；把 `relay-ip` 改 `0.0.0.0` 仍成功；只有 `external-ip=127.0.0.1` 单 IP 形式会 403。

---

## 4. 实测结果

所有用例（含 §9 的 F2 后续实验）由 `scripts/interop-stun-turn/run.sh all` 一次跑完；最近一次完整控制台输出在 `/tmp/interop-run-all-2.log`（首次在 `/tmp/interop-run-all.log`），关键日志在 `/tmp/coturn-interop/`（见 §7.3）。

### 4.1 L2 真 STUN（`interop_stun_turn stun`）

命令（脚本内部）：

```bash
cargo run -p sglink-flow --example interop_stun_turn -- \
  stun --stun 127.0.0.1:19585 --timeout 20 --sdp-out /tmp/coturn-interop/sdp
```

配置：`RtcConfig::l2_url("stun:127.0.0.1:19585").with_udp_addrs(["127.0.0.1:0"])`（`RTCIceTransportPolicy::All`、无 TURN 凭据）。
> 注意：`RtcConfig::l2(host)` 硬编码 `stun:<host>:9585`，所以非默认端口必须用 `l2_url`；任务文字里的 `RtcConfig::l2("127.0.0.1:19585")` 会生成 `stun:127.0.0.1:19585:9585`（非法），本轮没有这样用。

SDP 候选（`/tmp/coturn-interop/sdp/offer-a.sdp`，answer 同构）：

```text
[interop] offer(A): 4 ICE candidate(s):
  a=candidate:2693830880 1 udp 2130706431 127.0.0.1 63966 typ host
  a=candidate:2693830880 2 udp 2130706431 127.0.0.1 63966 typ host
  a=candidate:2159298505 1 udp 1694498815 172.17.0.1 56800 typ srflx raddr 127.0.0.1 rport 63966
  a=candidate:2159298505 2 udp 1694498815 172.17.0.1 56800 typ srflx raddr 127.0.0.1 rport 63966
[interop] answer(B): 4 ICE candidate(s):
  a=candidate:2693830880 1 udp 2130706431 127.0.0.1 54804 typ host
  a=candidate:2693830880 2 udp 2130706431 127.0.0.1 54804 typ host
  a=candidate:2159298505 1 udp 1694498815 172.17.0.1 57054 typ srflx raddr 127.0.0.1 rport 54804
  a=candidate:2159298505 2 udp 1694498815 172.17.0.1 57054 typ srflx raddr 127.0.0.1 rport 54804
[interop] candidates: offer host=2 srflx=2 relay=0; answer host=2 srflx=2 relay=0
```

> `typ srflx` 的 `172.17.0.1:<NAT端口>` 是 Docker 网关（见 §2.1）；`raddr/rport` 是本地 host 候选。
> 候选出现 2 条（component 1/2）：webrtc-rs 在单个 m-line（BUNDLE）下也会给出 RTCP 组件候选，属正常。

事件（完整见 `stun-run.log`）：

```text
[event] A: IceGatheringState(Complete)
[event] B: IceState(Checking)
[event] A: IceState(Connected)
[event] A: ConnectionState(Connected)
[event] B: Connected
[event] B: ChannelOpen { label: "sglink" }
[event] A: ChannelOpen { label: "sglink" }
[interop] channels open: A label="sglink", B label="sglink"
[interop] A->B text ok
[interop] B->A text ok
[interop] A->B binary ok
[interop] B->A binary ok
[interop] RESULT mode=L2-STUN ok=true offer_srflx=2 answer_srflx=2 offer_relay=0 answer_relay=0 text_roundtrip=true binary_roundtrip=true
```

抓包（`stun.pcap`，容器内 `tcpdump -ni any`）：

```text
--- stun.pcap (packet counts per UDP port) ---
  total packets: 4
  udp port 19585: 4      # 2× STUN Binding request(20B) + 2× response(40B)
  udp port 19586: 0
  udp port 19595: 0
  udp port 19596: 0
```

```text
17:07:25.909042 eth0 In  IP 172.17.0.1.56800 > 172.17.0.8.19585: UDP, length 20
17:07:25.909807 eth0 Out IP 172.17.0.8.19585 > 172.17.0.1.56800: UDP, length 40
17:07:25.925552 eth0 In  IP 172.17.0.1.57054 > 172.17.0.8.19585: UDP, length 20
17:07:25.925853 eth0 Out IP 172.17.0.8.19585 > 172.17.0.1.57054: UDP, length 40
```

**结论**：STUN 请求确实到达 coturn 并得到应答（2 个 peer 各一次），offer/answer 都含 `typ srflx`；ICE/DTLS/SCTP 建连、DataChannel 双向文本/二进制成功。ICE 实际选中 host 候选（因 Docker NAT 下 srflx 不可达；不影响「STUN 生效」的结论）。

### 4.2 L4 真 TURN —— 单实例（v7 默认拓扑，**预期失败对照**）

命令：

```bash
cargo run -p sglink-flow --example interop_stun_turn -- turn \
  --turn-a 'turn:127.0.0.1:19585?transport=udp' \
  --user '<expires>:interop' --pass '<hmac>' --timeout 12 --sdp-out /tmp/coturn-interop/sdp-single
```

（`--turn-b` 未给 → 与 A 同 URL，即 A、B 都连实例 A。）

SDP 候选（`sdp-single/offer-a.sdp` / `answer-b.sdp`）：

```text
[interop] offer(A): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
[interop] answer(B): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
```

→ 双方 relay 候选**相同**（`127.0.0.1:19586`）。随后：

```text
[event] A: IceGatheringState(Complete)
[event] B: ConnectionState(Connecting)
[event] B: IceState(Checking)
[event] A: IceState(Checking)
[interop] FAIL: A: timed out after 12s waiting for ChannelOpen
```

coturn 日志（`turnserver-a.log`）：

```text
INFO realm <sglink> user <1798132943:interop>: incoming packet ALLOCATE processed, success (session 000000000000000001)
INFO realm <sglink> user <1798132943:interop>: incoming packet ALLOCATE processed, success (session 000000000000000002)
INFO realm <sglink> user <1798132943:interop>: incoming packet CREATE_PERMISSION processed, success (session 000000000000000002)
INFO realm <sglink> user <1798132943:interop>: incoming packet CREATE_PERMISSION processed, error 400: Peer address already used by another multiplex-peer allocation (session 000000000000000001)
INFO realm <sglink> user <1798132943:interop>: incoming packet CHANNEL_BIND processed, success (session 000000000000000002)
INFO realm <sglink> user <1798132943:interop>: incoming packet CREATE_PERMISSION processed, error 400: Peer address already used by another multiplex-peer allocation (session 000000000000000001)
...（session …0001 持续重试 CREATE_PERMISSION，均 400）
```

抓包：`turn-single.pcap` 共 52 包（19585:44、19586:8）——控制面在重试，中继面只有少量包，没有建立数据通路。

**结论**：失败原因明确是 **multiplex-peer 共用中继端口 → 两个 allocation 的 peer 端点冲突**（发现 F2），不是鉴权/webrtc-rs 的问题。单实例对照保留在脚本中（预期非零退出，不算失败）。

### 4.3 L4 真 TURN —— 双实例（**成功**）

命令：

```bash
cargo run -p sglink-flow --example interop_stun_turn -- turn \
  --turn-a 'turn:127.0.0.1:19585?transport=udp' \
  --turn-b 'turn:127.0.0.1:19595?transport=udp' \
  --user '<expires>:interop' --pass '<hmac>' --timeout 25 --sdp-out /tmp/coturn-interop/sdp
```

（A → 实例 A：19585/19586；B → 实例 B：19595/19596；两实例同 `static-auth-secret`。）

SDP（`/tmp/coturn-interop/sdp/offer-a.sdp` / `answer-b.sdp`，节选）：

```text
# offer-a.sdp
a=candidate:2763025403 1 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
a=candidate:2763025403 2 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9

# answer-b.sdp
a=candidate:2763025403 1 udp 16777215 127.0.0.1 19596 typ relay raddr 0.0.0.0 rport 9
a=candidate:2763025403 2 udp 16777215 127.0.0.1 19596 typ relay raddr 0.0.0.0 rport 9
```

```text
[interop] candidates: offer host=0 srflx=0 relay=2; answer host=0 srflx=0 relay=2
```

→ offer/answer **只有 `typ relay`**（host=0、srflx=0），符合 `RTCIceTransportPolicy::Relay`。

事件 / 收发：

```text
[event] A: IceState(Connected)
[event] A: ConnectionState(Connected)
[event] B: IceState(Connected)
[event] B: ConnectionState(Connected)
[event] B: ChannelOpen { label: "sglink" }
[event] A: ChannelOpen { label: "sglink" }
[interop] channels open: A label="sglink", B label="sglink"
[interop] A->B text ok
[interop] B->A text ok
[interop] A->B binary ok
[interop] B->A binary ok
[interop] RESULT mode=L4-TURN ok=true offer_srflx=0 answer_srflx=0 offer_relay=2 answer_relay=2 text_roundtrip=true binary_roundtrip=true
```

coturn 日志（A、B 各一个 allocation）：

```text
# turnserver-a.log（19585/19586）
INFO realm <sglink> user <1798132943:interop>: incoming packet ALLOCATE processed, success (session 000000000000000003)
INFO realm <sglink> user <1798132943:interop>: incoming packet CREATE_PERMISSION processed, success (session 000000000000000003)
INFO realm <sglink> user <1798132943:interop>: incoming packet CHANNEL_BIND processed, success (session 000000000000000003)
# turnserver-b.log（19595/19596）
INFO realm <sglink> user <1798132943:interop>: incoming packet ALLOCATE processed, success (session 000000000000000001)
INFO realm <sglink> user <1798132943:interop>: incoming packet CREATE_PERMISSION processed, success (session 000000000000000001)
INFO realm <sglink> user <1798132943:interop>: incoming packet CHANNEL_BIND processed, success (session 000000000000000001)
```

**中继流量证据**（`turn-two.pcap`，容器内 `tcpdump -ni any`）：

```text
--- turn-two.pcap (packet counts per UDP port) ---
  total packets: 128
  udp port 19585: 46     # A 控制（TURN 消息）
  udp port 19586: 36     # A 中继 socket ←→ B 中继 socket
  udp port 19595: 46     # B 控制
  udp port 19596: 36     # B 中继 socket ←→ A 中继 socket
```

```text
17:03:30.708467 lo In IP 172.17.0.8.19596 > 172.17.0.8.19586: UDP, length 112
17:03:30.711948 lo In IP 172.17.0.8.19586 > 172.17.0.8.19596: UDP, length 112
17:03:30.712066 lo In IP 172.17.0.8.19586 > 172.17.0.8.19596: UDP, length 64
17:03:30.712080 lo In IP 172.17.0.8.19586 > 172.17.0.8.19596: UDP, length 112
...
```

> 这里容器内两实例的 relay socket 都绑在 `172.17.0.8` 上（`external-ip=127.0.0.1/172.17.0.8` 映射），所以 relay→relay 在容器 loopback 上直接互发：A 的 relay socket 向 peer（B 的 relay 候选经映射 = `172.17.0.8:19596`）发送，命中 B 的共享中继 socket；`src = 172.17.0.8:19586` 命中 B 的 peer 表；反向同理。DataChannel 的 DTLS/SCTP 流量也在其中（112/64 字节等）。
> `raddr 0.0.0.0 rport 9` 是 webrtc-rs 对 relay 候选的 `related_address` 占位（TURN 候选没有 base 地址），不影响 ICE。

**结论**：两个 relay-only peer 经真实 coturn 的 Allocate → CreatePermission → ChannelBind → 共享中继 socket 完成 ICE/DTLS/SCTP 建连与 DataChannel 双向收发；**webrtc-rs TURN 客户端与 coturn 4.19.2（补丁版）互通成立**。前提是两端 relay 候选不同（双实例/不同端口）。

### 4.4 FlowClient 端到端（`interop_flow`）

示例在进程内起 `RunningServer`（`Role::Signal`，`127.0.0.1:0`，`:memory:` DB），配置 `turn_secret = <同 coturn secret>`、`turn_urls = ["turn:127.0.0.1:19585?transport=udp"]`；两端 `Endpoint` 注册后并发 `connect_peer`。

#### L2（`interop_flow l2 --stun 127.0.0.1:19585`）

`FlowConfig::with_connect_config(ConnectConfig::new().force(Level::P2p))` + `with_l2_rtc(RtcConfig::l2_url("stun:127.0.0.1:19585").with_udp_addrs(["127.0.0.1:0"]))`。

```text
[interop-flow] mode=FLOW-L2-STUN timeout=20s
[interop-flow] in-process RunningServer on 127.0.0.1:65014
[interop-flow] alice: level=P2p transport_label="P2P 直连" is_rtc=true is_relay=false
[interop-flow] bob: level=P2p transport_label="P2P 直连" is_rtc=true is_relay=false
[interop-flow] alice: final_level=Some(P2p) attempts=1 elapsed_ms=75 report={"attempts":[{"level":"p2p","outcome":"succeeded","elapsed_ms":75}],"final_level":"p2p","elapsed_ms":75}
[interop-flow] bob: final_level=Some(P2p) attempts=1 elapsed_ms=143 report=...
[interop-flow] alice -> bob text ok
[interop-flow] bob -> alice text ok
[interop-flow] binary both ways ok
[interop-flow] RESULT mode=FLOW-L2-STUN ok=true level=P2p text_roundtrip=true binary_roundtrip=true
```

抓包：`flow-l2.pcap` 4 包（19585:4）→ STUN 生效。`final_level=p2p`，`"P2P 直连"`。

#### L4（`interop_flow l4 --turn-url-a turn:127.0.0.1:19585?... --turn-url-b turn:127.0.0.1:19595?... --turn-secret <secret>`）

`FlowConfig` 禁用 P2p / TcpRelay（只剩 LanDirect（未实现，快速失败）+ Turn）；**alice 不设 `turn_url`** → 用 `/api/turn-credentials` 返回的 `urls[0]`；**bob 设 `with_turn_url(19595)`**（因为 F2 需要不同 relay 端口）。

```text
[interop-flow] mode=FLOW-L4-TURN timeout=25s
[interop-flow] in-process RunningServer on 127.0.0.1:65041
[interop-flow] alice: level=Turn transport_label="TURN 中继" is_rtc=true is_relay=false
[interop-flow] bob: level=Turn transport_label="TURN 中继" is_rtc=true is_relay=false
[interop-flow] alice: final_level=Some(Turn) attempts=2 elapsed_ms=2183 report={"attempts":[{"level":"lan_direct","outcome":"failed","elapsed_ms":0,"detail":"level `局域网直连` is not implemented yet"},{"level":"turn","outcome":"succeeded","elapsed_ms":2183}],"final_level":"turn","elapsed_ms":2183}
[interop-flow] bob: final_level=Some(Turn) attempts=2 elapsed_ms=2183 report=...
[interop-flow] alice: /api/turn-credentials username=1798132675:alice password_len=28 urls=["turn:127.0.0.1:19585?transport=udp"] ttl=Some(600)
[interop-flow] bob: /api/turn-credentials username=1798132675:bob password_len=28 urls=["turn:127.0.0.1:19585?transport=udp"] ttl=Some(600)
[interop-flow] alice -> bob text ok
[interop-flow] bob -> alice text ok
[interop-flow] binary both ways ok
[interop-flow] RESULT mode=FLOW-L4-TURN ok=true level=Turn text_roundtrip=true binary_roundtrip=true
```

抓包：`flow-l4.pcap` 128 包（19585:46、19586:36、19595:46、19596:36），与直接 RTC 用例一致。

coturn 日志（服务端签发凭据 → 客户端 Allocate）：

```text
# turnserver-a.log
INFO realm <sglink> user <1798132675:alice>: incoming packet ALLOCATE processed, success (session 000000000000000004)
INFO realm <sglink> user <1798132675:alice>: incoming packet CREATE_PERMISSION processed, success (session 000000000000000004)
INFO realm <sglink> user <1798132675:alice>: incoming packet CHANNEL_BIND processed, success (session 000000000000000004)
# turnserver-b.log
INFO realm <sglink> user <1798132675:bob>: incoming packet ALLOCATE processed, success (session 000000000000000002)
INFO realm <sglink> user <1798132675:bob>: incoming packet CREATE_PERMISSION processed, success (session 000000000000000002)
INFO realm <sglink> user <1798132675:bob>: incoming packet CHANNEL_BIND processed, success (session 000000000000000002)
```

**结论**：`RunningServer`（`SGLINK_TURN_SECRET`/`ServerOptions.turn_secret`）→ `POST /api/turn-credentials`（`username=<expires>:alice`、`password` HMAC-SHA1）→ `FlowClient` 用 `RtcConfig::l4_url` + `Relay` → 真 coturn → DataChannel 全链路通过；`last_turn_credentials()` 与 `last_report()` 可观测。
> 注意：FlowConfig 默认回退 URL 是 `turn:<host>:9586`（F1）；本例显式给 `--turn-url-a/-b`（或 `SGLINK_TURN_URLS` 配 19585）才通。

### 4.5 对照：TURN URL 指到中继端口 19586（证明 F1）

命令：`interop_stun_turn turn --turn-a 'turn:127.0.0.1:19586?transport=udp' --timeout 12`（`/tmp/coturn-interop/turn-wrong-control-port.log`）：

```text
[interop] mode=L4-TURN udp_bind=127.0.0.1:0 timeout=12s
[interop] A ice_servers=[turn:127.0.0.1:19586?transport=udp] policy=Relay user=1798133040:interop-wrongport
[interop] offer(A): 0 ICE candidate(s):
[interop] answer(B): 0 ICE candidate(s):
[interop] candidates: offer host=0 srflx=0 relay=0; answer host=0 srflx=0 relay=0
[interop] FAIL: TURN relay-only SDP has no relay candidates (offer relay=0, answer relay=0)
```

coturn 日志（`turnserver-a-wrong-port.log`）**没有任何 ALLOCATE**：`multiplex-peer` 的中继 socket 只按 peer 表转发数据，不处理 TURN 控制消息，所以 Allocate 无应答。**TURN URL 必须是 `turn:<host>:9585?transport=udp`（控制端口）**；9586 仅出现在 `XOR-RELAYED-ADDRESS`（由 coturn 自动下发），客户端不配置。

---

## 5. 发现汇总与建议

| # | 发现 | 影响 | 建议 |
|---|---|---|---|
| F1 | TURN URL 应为 9585（控制），代码/默认值写的是 9586 | 真实部署 L4 拿不到 relay 候选 → L4 失败 | 改 `IceServer::turn` / `RtcConfig::l4` 文档与 URL、`FlowConfig` `DEFAULT_TURN_PORT`/回退、`sglink-server` `DEFAULT_TURN_URL`、Web 端与部署文档/示例；或至少把 `SGLINK_TURN_URLS` 明确设为 `turn:<host>:9585?transport=udp` 并修默认值。**需 lead 决定端口语义并同步全部位置。** |
| F2 | multiplex-peer 单实例（`relay-threads=1`）下，两个 relay-only peer 的 relay 候选相同，coturn 400 拒绝 | v7 默认单实例单端口拓扑下 L4「两端都走 TURN」不可用 | **task-27（§10）已实测：标准 TURN 端口池（无 multiplex-peer，`min-port=19586 max-port=19599`）2 relay-only peer 成功，各拿不同 relay 端口（19596/19590）→ 推荐**；`relay-threads=2` 概率性（3 客户端第 3 个同线程 400）；单边 TURN（§9.2）与双实例（§4.3）可行但有限制。需 lead 决策并同步端口表/防火墙/文档。**本轮不修改部署默认值。** |
| F3 | Docker 测试环境：`external-ip=127.0.0.1` 单 IP 形式 → 403 Forbidden IP | 仅本机 Docker 联调配置 | 用 `external-ip=127.0.0.1/<容器IP>` public/private 形式（脚本已处理）；生产公网不受影响（未验证） |
| F4 | `RtcConfig::l2(host)` 硬编码 `:9585`；`l4(host)` 硬编码 `:9586`；非默认端口要用 `l2_url`/`l4_url` | 测试/自定义端口易踩坑 | 文档已注明；长期可考虑让 `l2`/`l4` 接受 host:port 或提供 `*_url` 为主 |
| F5 | Docker NAT 改写源端口 → STUN `srflx` 为 `172.17.0.1:<NAT端口>`，非宿主可达 | 仅本机联调；ICE 实际用 host 候选 | 文档说明；真实公网部署应得公网 srflx（未验证） |

**关于 F1 的补充判断**：`docs/deploy/连接与端口方案-v7-四级回落.md` §0.2 与 `deploy/coturn/turnserver.conf.example` 都明确 `9585/UDP = STUN + TURN 控制`、`9586/UDP = TURN 中继`。因此正确的 TURN URL 是 `turn:<host>:9585?transport=udp`；「TURN 9586」是层级/中继端口叫法，不应直接当 URL 端口。`RtcConfig::l4` 的注释（`turn:<host>:9586?transport=udp`）与 `IceServer::turn` 的注释也需同步。

---

## 6. 未验证 / 未决

- **公网部署**：真实公网 IPv4（`relay-ip=<公网IP>`、无 `external-ip`）、云安全组放行 9585/9586（或 50000–60000）UDP、`tcpdump` 公网抓包；本轮全是本机回环 + Docker NAT。
- **F2 的解法**：标准 TURN 端口池已实测（§10.1：`min-port=19586 max-port=19599`，2 relay-only peer 成功、relay 端口不同）；`relay-threads=2` 概率性（§9.1；§10.2：3 客户端第 3 个同线程 → 400）；单边 TURN 已实测（§9.2）；补丁方案未做。**公网/云安全组、50000–60000 端口段未验证。**
- **浏览器 WebRTC**（Chrome `iceTransportPolicy=relay`）与 `apps/web-v7` 的 L4 实测；本轮只测 webrtc-rs。
- **IPv6**：本轮只 `relay-ip` IPv4（`127.0.0.1`/容器 IP）；同号补丁的 IPv6 中继上一轮 uclient 已验证，本轮未用 webrtc-rs 测 IPv6。
- **`srflx` 作为唯一候选的建连**：本轮 ICE 用 host 建连（srflx 是 Docker NAT 地址，不可达）；未验证「仅 srflx 无 host」的真实 P2P 打洞（需要跨 NAT 环境）。
- **多会话并发/压测、长时间稳定性**：本轮每用例 1 个连接（2 个 allocation）。
- **FlowClient 的 `accept_incoming` 路径**：本轮用两端 `connect_peer`（与 l4_mock_turn 一致）；`accept_incoming` 是另一 WP（task-21）范围。
- **`SGLINK_TURN_URLS` 默认值 / `RtcConfig::l4` 默认 URL**：未修改（写范围限制）；需 lead 按 F1 决策统一修。
- **`RtcConfig::l2("127.0.0.1:19585")`**：任务文字的写法会生成非法 URL，本轮改用 `l2_url`（见 §4.1）。

---

## 7. 复现

### 7.1 一键脚本（推荐）

```bash
# 前置：Docker 可用；补丁版 Linux 二进制在 /tmp/coturn-src/build-linux/bin；
#       首次运行需网络（apt 装 coturn 运行时依赖并缓存为镜像）
scripts/interop-stun-turn/run.sh all          # 全部：STUN + 单实例对照 + 双实例 TURN + Flow L2/L4 + rt2 + onesided + pool + turn3
scripts/interop-stun-turn/run.sh rt2          # F2 后续(1)：单实例 relay-threads=2，两 relay-only peer（19586/19587；自动重试同线程冲突）
scripts/interop-stun-turn/run.sh onesided     # F2 后续(2)：单实例 relay-threads=1，仅 offerer TURN、answerer host+srflx
scripts/interop-stun-turn/run.sh pool         # task-27：标准 TURN 端口池（min-port=19586 max-port=19599，无 multiplex-peer）
scripts/interop-stun-turn/run.sh turn3        # task-27 可选：relay-threads=2 + 3 个 relay-only 客户端（第 3 个同线程 400）
scripts/interop-stun-turn/run.sh stun         # 只跑 STUN
KEEP=1 scripts/interop-stun-turn/run.sh turn  # 保留容器调试
scripts/interop-stun-turn/stop.sh             # 清理 + 校验端口
```

脚本流程：预检端口（19585–19599）→ 复用/构建运行时镜像 → 起容器（发布 UDP `19585` + 池段 `19586-19599`，覆盖 19586/19587/19595/19596 与池内任意端口）→ 生成随机 secret → 写 A/B 配置 → 起两个 turnserver → `ss`/日志快照 → 按场景 `tcpdump` 抓包 + `cargo run` 示例 → 汇总 pcap 计数 → 删容器并校验端口。`all` 在双实例/Flow 用例之后会重启为单实例跑 `rt2`、`onesided`、`pool`、`turn3`，并把各阶段 coturn 日志归档为 `turnserver-a-two-instance.log` / `turnserver-a-rt2.log` / `turnserver-a-one-sided.log` / `turnserver-a-turn3.log`（pool 用独立 `turnserver-pool.log`）。`rt2` 与 `turn3` 因线程分配是 hash（非轮询）会**重启实例重试**（rt2 最多 5 次，turn3 最多 4 次）直到拿到预期结果。详见 [`scripts/interop-stun-turn/README.md`](../../scripts/interop-stun-turn/README.md)。

### 7.2 手工命令（核心）

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
# 1) 容器 + 依赖（首次）
docker run -d --name sglink-coturn-interop \
  -p 127.0.0.1:19585:19585/udp -p 127.0.0.1:19586:19586/udp \
  -p 127.0.0.1:19595:19595/udp -p 127.0.0.1:19596:19596/udp \
  -v /tmp/coturn-src/build-linux/bin:/coturn-bin:ro -v /tmp/coturn-interop:/interop \
  debian:bookworm-slim sleep infinity
docker exec sglink-coturn-interop sh -c 'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends libmicrohttpd12 libssl3 libevent-2.1-7 libevent-core-2.1-7 libevent-extra-2.1-7 libevent-openssl-2.1-7 libevent-pthreads-2.1-7 libsqlite3-0 iproute2 tcpdump procps ca-certificates'
# 2) 配置（见 §3；CIP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' sglink-coturn-interop)）
#    /tmp/coturn-interop/turnserver-a.conf / -b.conf
docker exec -d sglink-coturn-interop /coturn-bin/turnserver -c /interop/turnserver-a.conf
docker exec -d sglink-coturn-interop /coturn-bin/turnserver -c /interop/turnserver-b.conf
docker exec sglink-coturn-interop sh -c 'ss -ulnp | grep -E ":(19585|19586|19595|19596) "'
# 3) 凭据
secret=$(cat /tmp/coturn-interop/turn-secret.txt); expires=$(( $(date +%s)+900 )); user="$expires:interop"
pass=$(printf '%s' "$user" | openssl dgst -sha1 -hmac "$secret" -binary | base64 | tr -d '\n')
# 4) 跑示例
cargo run -p sglink-flow --example interop_stun_turn -- stun --stun 127.0.0.1:19585 --timeout 20
cargo run -p sglink-flow --example interop_stun_turn -- turn \
  --turn-a 'turn:127.0.0.1:19585?transport=udp' --turn-b 'turn:127.0.0.1:19595?transport=udp' \
  --user "$user" --pass "$pass" --timeout 25
cargo run -p sglink-flow --example interop_flow -- l2 --stun 127.0.0.1:19585 --timeout 20
cargo run -p sglink-flow --example interop_flow -- l4 \
  --turn-url-a 'turn:127.0.0.1:19585?transport=udp' --turn-url-b 'turn:127.0.0.1:19595?transport=udp' \
  --turn-secret "$secret" --timeout 25
# 5) 清理
scripts/interop-stun-turn/stop.sh
```

### 7.3 产物 / 证据文件

仓库内：

| 路径 | 内容 |
|---|---|
| `docs/ai/调研-真实STUN-TURN-联调.md` | 本文件 |
| `scripts/interop-stun-turn/run.sh` | 一键起 coturn 容器 + 生成凭据 + 跑全部用例 + 抓包 + 清理 |
| `scripts/interop-stun-turn/stop.sh` | 清理容器并校验端口 |
| `scripts/interop-stun-turn/README.md` | 脚本说明/端口/输出/踩坑 |
| `packages/core/sglink-flow/examples/interop_stun_turn.rs` | RTC 级 L2 STUN / L4 TURN（relay-only）示例（两个 RtcPeer，SDP 候选断言） |
| `packages/core/sglink-flow/examples/interop_flow.rs` | FlowClient + in-process RunningServer + `/api/turn-credentials` 的 L2/L4 端到端示例 |
| `deploy/coturn/README.md` | 追加「真实联调」小段（F1/F2 提示 + 指针） |

测试机 `/tmp`（非仓库）：

| 路径 | 内容 |
|---|---|
| `/tmp/coturn-interop/turnserver-a.conf` / `-b.conf` | 最终配置（含随机 secret，600） |
| `/tmp/coturn-interop/turnserver-a.log` / `-b.log` | 全量运行日志（含 ALLOCATE/CREATE_PERMISSION/CHANNEL_BIND、400 对照） |
| `/tmp/coturn-interop/turnserver-a-wrong-port.log` | 错误端口对照日志（无 ALLOCATE） |
| `/tmp/coturn-interop/stun-run.log` | L2 STUN 完整输出（候选/事件/收发） |
| `/tmp/coturn-interop/turn-single-instance.log` | 单实例预期失败输出 |
| `/tmp/coturn-interop/turn-two-instance.log` | 双实例成功输出 |
| `/tmp/coturn-interop/turn-wrong-control-port.log` | 错误 TURN URL 对照输出 |
| `/tmp/coturn-interop/flow-l2.log` / `flow-l4.log` | FlowClient 端到端输出 |
| `/tmp/coturn-interop/sdp/offer-a.sdp`、`answer-b.sdp` | STUN 与双实例 TURN 的 SDP（含候选） |
| `/tmp/coturn-interop/sdp-single/`、`sdp-wrong-port/` | 单实例对照 / 错误端口对照 SDP |
| `/tmp/coturn-interop/turn-rt2.log`、`sdp-rt2/`、`turn-rt2.pcap` | F2 后续(1)：`relay-threads=2` 输出 / SDP / 抓包 |
| `/tmp/coturn-interop/turn-one-sided.log`、`sdp-one-sided/`、`turn-one-sided.pcap` | F2 后续(2)：单边 TURN（B host+srflx）输出 / SDP / 抓包 |
| `/tmp/coturn-interop/turn-one-sided-host.log` | 单边 TURN 的 B 仅 host 手工对照（`--b-mode host`） |
| `/tmp/coturn-interop/turnserver-a-two-instance.log`、`turnserver-b-two-instance.log` | 双实例阶段（STUN/TURN/Flow）归档日志 |
| `/tmp/coturn-interop/turnserver-a-rt2.log`、`turnserver-a-one-sided.log` | F2 后续(1)/(2) 的 coturn 日志（含 2 线程绑定、session 线程前缀） |
| `/tmp/coturn-interop/turn-pool.log`、`sdp-pool/`、`turn-pool.pcap`、`turnserver-pool.log`、`turnserver-a-pool.log` | task-27 标准 TURN 端口池：输出/SDP/抓包/coturn 日志（`Local relay addr` 两条不同端口） |
| `/tmp/coturn-interop/turn3.log`、`turn3b.log`、`sdp-turn3/`、`sdp-turn3b/`、`turn3.pcap`、`turnserver-a-turn3.log` | task-27 可选：3 relay-only 客户端（C 答 A / 答 B）；同端口 pair 400 证据 |
| `/tmp/coturn-interop/rt2-attempt1-same-thread.log` | rt2 第 1 次尝试：两 peer 同落 19586 → 400 超时（证明线程分配是 hash/概率性） |
| `/tmp/coturn-interop/*.pcap` + `pcap-summary.txt` | 抓包与按端口计数（含 `turn-rt2.pcap`、`turn-one-sided.pcap`） |
| `/tmp/coturn-interop/ss.txt`、`turnserver-startup.txt`、`ports-after.txt` | 绑定/启动/清理证据（`ss.txt` 为最近一次 `onesided` 快照；`rt2` 的 ss 见 `/tmp/interop-run-all-2.log`） |
| `/tmp/interop-run-all.log` | 首次 `run.sh all`（不含 rt2/onesided）的完整控制台输出 |
| `/tmp/interop-run-all-2.log` | 第 2 次 `run.sh all`（含 rt2/onesided）的完整控制台输出 |
| `/tmp/interop-run-all-4.log` | 最近一次 `run.sh all`（含 rt2/onesided/pool/turn3，rt2 重试）的完整控制台输出 |
| `/tmp/coturn-interop-all/` | 首次全量运行目录的快照（防后续覆盖） |

---

## 8. 清理与未触碰声明

- 测试容器 `sglink-coturn-interop` 已 `docker rm -f`；`scripts/interop-stun-turn/stop.sh` 校验：
  `ports 19585 19586 19587 19588 19589 19590 19591 19592 19593 19594 19595 19596 19597 19598 19599 are free`（`/tmp/coturn-interop/ports-after.txt`；task-27 起容器发布 19585 + 池段 19586–19599）。
- 本机既有 `turnserver`（PID 43364，3480）未被停止或改配置；9585/9586 未被占用/修改；`/tmp/turnserver-sglink.conf` 未改。
- 未修改任何 crate 的 `src/`；新增只有 `packages/core/sglink-flow/examples/interop_stun_turn.rs`、`packages/core/sglink-flow/examples/interop_flow.rs`、`scripts/interop-stun-turn/**`、本文件与 `deploy/coturn/README.md` 的追加段落。
- 未 commit / 未 push（由 lead 统一提交）。
- 缓存镜像 `sglink-coturn-interop:4.19.2-runtime`（116MB）留在本机 Docker，供 `run.sh` 复用；可 `docker rmi sglink-coturn-interop:4.19.2-runtime` 删除。
- `/tmp/coturn-src`（补丁源码 + build-linux）与 `/tmp/coturn-test`（上一轮）保留未动。

---

## 9. F2 后续实验（task-24，2026-12-25）

> 承接 §0.1 F2。环境/镜像/脚本同上（同一 `sglink-coturn-interop:4.19.2-runtime` 镜像、同一脚本；临时端口 19585 控制 + 19586/19587 中继）。
> 实测日志 UTC `2026-12-24T17:22:42–17:23:14` = CST `2026-12-25 01:22–01:23`（`/tmp/interop-run-all-2.log`）。
> 脚本新增场景：`rt2`、`onesided`（`run.sh all` 也会跑）；`interop_stun_turn` 新增 `--b-mode <turn|stun|host>`、`--b-udp-bind <ADDR:PORT>`（`--b-mode stun` 时 `--stun` 必填）。

### 9.1 实验 (1)：multiplex-peer + `relay-threads=2`（同一实例，两 relay-only peer）→ ✅ 成功

**配置**（单实例 A）：`relay-ip=172.17.0.8` + `relay-ip=::1`、`multiplex-peer`、`multiplex-peer-port=19586`、`relay-threads=2`、`external-ip=127.0.0.1/172.17.0.8`。`relay-ip=::1` 用来验证 C 补丁「每线程端口 v4+v6 同号」。

**启动绑定**（`ss -ulnp`，见 `/tmp/interop-run-all-2.log` 与 `turnserver-a-rt2.log`）：

```text
UNCONN 0 0       0.0.0.0:19585   ... users:(("turnserver",pid=292,fd=21))
UNCONN 0 0       0.0.0.0:19585   ... users:(("turnserver",pid=292,fd=20))   # 2 个 listener（每 relay 线程一个）
UNCONN 0 0    172.17.0.8:19586   ... fd=12
UNCONN 0 0    172.17.0.8:19587   ... fd=18
UNCONN 0 0        [::1]:19586    ... fd=17
UNCONN 0 0        [::1]:19587    ... fd=19
```

```text
INFO multiplex-peer: 2 thread(s), port range 19586-19587 (IPv4+IPv6 share each port)
INFO multiplex-peer: thread 0 IPv4 socket bound to 172.17.0.8:19586
INFO multiplex-peer: thread 0 IPv6 socket bound to ::1:19586
INFO multiplex-peer: thread 1 IPv4 socket bound to 172.17.0.8:19587
INFO multiplex-peer: thread 1 IPv6 socket bound to ::1:19587
```

→ **19586/19587 两个端口号，每个端口上 IPv4（容器 IP `172.17.0.8`）与 IPv6（`::1`）同号绑定**（C 补丁行为；本轮 v6 仅验证绑定，实际流量走 v4）。

**运行**：`interop_stun_turn turn --turn-a 'turn:127.0.0.1:19585?transport=udp' --turn-b <同一个 URL> --user … --pass …`（两端都 relay-only、同一个 URL、同一个实例）。

**SDP 候选**（`/tmp/coturn-interop/sdp-rt2/`，脚本本次运行）：

```text
[interop] offer(A): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19587 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19587 typ relay raddr 0.0.0.0 rport 9
[interop] answer(B): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
[interop] candidates: offer host=0 srflx=0 relay=2; answer host=0 srflx=0 relay=2
```

> **A/B 谁落 19586、谁落 19587 不固定，而且不是轮询**：coturn 在 `netengine.c send_socket_to_general_relay` 里按 `hash_int32(客户端 UDP 源端口) % relay_threads` 选 relay 线程 → 两个客户端有约 **1/2 概率**落同一线程（同一 relay 端口）。实测：17:17 A=19586/B=19587，17:22 A=19587/B=19586，**17:42 一次 A、B 都是 19587 → 400 超时**（`/tmp/coturn-interop/rt2-attempt1-same-thread.log`）。脚本 `rt2` 因此会重启实例重试（最多 5 次）直到拿到不同端口；本次 `all` 第 1 次同端口失败、第 2 次成功。→ `relay-threads=2` 是**概率性**缓解，不是可靠修复。

**结果**：

```text
[event] A: IceState(Connected)
[event] B: IceState(Connected)
[event] A: ChannelOpen { label: "sglink" }
[event] B: ChannelOpen { label: "sglink" }
[interop] A->B text ok / B->A text ok / A->B binary ok / B->A binary ok
[interop] RESULT mode=L4-TURN b_mode=turn ok=true offer_srflx=0 answer_srflx=0 offer_relay=2 answer_relay=2 text_roundtrip=true binary_roundtrip=true
```

**coturn 日志**（`/tmp/coturn-interop/turnserver-a-rt2.log`）：

```text
INFO incoming packet ALLOCATE processed, success (session 001000000000000001)          # thread 1
INFO incoming packet ALLOCATE processed, success (session 000000000000000001)          # thread 0
INFO incoming packet CREATE_PERMISSION processed, success (session 000000000000000001)
INFO incoming packet CREATE_PERMISSION processed, success (session 001000000000000001)
INFO incoming packet CHANNEL_BIND processed, success (session 000000000000000001)
INFO incoming packet CHANNEL_BIND processed, success (session 001000000000000001)
```

（session id 高位 `001…` 是 coturn 的 turnserver/线程前缀；两个 allocation 分别落在 thread 0 / thread 1。）

**抓包**（`turn-rt2.pcap`，容器内 `tcpdump -ni any`）：

```text
--- turn-rt2.pcap (packet counts per UDP port) ---
  total packets: 128
  udp port 19585: 92      # 控制（两个 listener socket）
  udp port 19586: 36      # thread 0 中继 socket
  udp port 19587: 36      # thread 1 中继 socket
  udp port 19595: 0
  udp port 19596: 0
```

中继流量是容器内 `172.17.0.8:19586 ↔ 172.17.0.8:19587`（`tcpdump -nn -r /interop/turn-rt2.pcap 'udp port 19586 or udp port 19587'` 可见 112/64 字节的 DTLS/SCTP 包）。

**结论**：`relay-threads=2` **可以**让同一实例上的两个 relay-only peer 建连（各拿到不同 relay 端口 19586/19587，中继互通）——F2 的一个可用缓解手段。**但**：

- 只有两端恰好被分配到**不同 relay 线程**时才成立；同一线程上的两个 relay-only 客户端仍会撞 `400 Peer address already used by another multiplex-peer allocation`（`relay-threads=1` 必然撞，见 §4.2）。线程分配是 `hash_int32(客户端 UDP 源端口) % relay_threads`（非轮询）→ 2 线程时两个客户端同线程概率约 1/2；3 客户端时第 3 个必然与某个先到者同线程（§10.2）。**不是可扩展的通用解**。
- 端口数从 1 变 N（`relay-threads=N` → 9586..9586+N−1，每个端口 v4+v6 同号）；与 v7「9586 单端口」的初衷/防火墙放行清单不一致（要放行 9586..9586+N−1）。
- 生产若采用：需把 `relay-threads` 设为预期并发上限、放行对应端口段，并接受线程数容量限制；或改用标准 TURN 端口池（§9.3 首选）。**未在公网/多客户端并发下验证。**

### 9.2 实验 (2，可选)：`relay-threads=1` 单实例 + 仅 offerer 有 TURN 凭据（answerer host+srflx）→ ✅ 成功

**配置**：单实例 A，`relay-threads=1`（19586 单中继端口）。A（offerer）用 `RtcConfig::l4_url("turn:127.0.0.1:19585?transport=udp", user, pass)`（`Relay`）；B（answerer）**无 TURN 凭据**：`RtcConfig::l2_url("stun:127.0.0.1:19585")` + `udp_addrs=["0.0.0.0:0"]`（`All`，host+srflx）。

```bash
cargo run -p sglink-flow --example interop_stun_turn -- turn \
  --turn-a 'turn:127.0.0.1:19585?transport=udp' --user … --pass … \
  --b-mode stun --stun 127.0.0.1:19585 --b-udp-bind 0.0.0.0:0 --timeout 20
```

**候选**（`/tmp/coturn-interop/sdp-one-sided/`）：

```text
[interop] offer(A): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19586 typ relay raddr 0.0.0.0 rport 9
[interop] answer(B): 14 ICE candidate(s):
  a=candidate:... 10.211.55.2 59806 typ host   (×2 组件)
  a=candidate:... 10.37.129.2 65481 typ host   (×2)
  a=candidate:... 192.168.1.238 54069 typ host (×2)
  a=candidate:... 198.18.0.1 57530 typ host    (×2)
  a=candidate:... 172.17.0.1 56452 typ srflx raddr 10.37.129.2 rport 65481     (×2)
  a=candidate:... 172.17.0.1 57871 typ srflx raddr 192.168.1.238 rport 54069   (×2)
  a=candidate:... 172.17.0.1 61653 typ srflx raddr 10.211.55.2 rport 59806     (×2)
[interop] candidates: offer host=0 srflx=0 relay=2; answer host=8 srflx=6 relay=0
```

**结果**：

```text
[event] A: IceState(Connected) / B: IceState(Connected)
[event] B: ChannelOpen { label: "sglink" } / A: ChannelOpen { label: "sglink" }
[interop] A->B text ok / B->A text ok / A->B binary ok / B->A binary ok
[interop] RESULT mode=L4-TURN b_mode=stun ok=true offer_srflx=0 answer_srflx=6 offer_relay=2 answer_relay=0 text_roundtrip=true binary_roundtrip=true
```

**coturn 日志**（`turnserver-a-one-sided.log`）：`ALLOCATE processed, success` 1 个（只有 A）；`CREATE_PERMISSION` / `CHANNEL_BIND` 多次 success（对 B 的多个 host/srflx 候选；coturn 的 peer 记录出现 `198.18.0.1`、`10.37.129.2`、`10.211.55.2`、`192.168.1.238`、`172.17.0.1` 等）。

**抓包**（`turn-one-sided.pcap`）：`19585: 134`、`19586: 114`、`19587: 0`、`19595/19596: 0` —— A 的 relay socket（`172.17.0.8:19586`）与 B 的 host/srflx 候选（经 Docker NAT 从 `172.17.0.1:<端口>` 到达）之间往返。

另测 `--b-mode host`（B 仅 host、无 STUN）：也成功（`turn-one-sided-host.log`，19585=52、19586=64）。

**结论**：单边 TURN（A relay-only、B host/srflx）在 `relay-threads=1` 单实例下**可以**建连——因为 B 的候选不是共享的 relay 地址，multiplex-peer 表里只有 A 一个 allocation 的 peer 端点，不冲突。这是 F2 的另一个可行方向（仅当一端能直连/打洞成功时）。
**限制**：真实弱网「两端都只能走 TURN」时单边 TURN 不适用；本机 Docker 环境里 B 的 host/srflx 候选可达，是因为容器能经 Docker NAT 访问宿主 LAN/网关地址（`192.168.1.238` 等）；换机器/防火墙可能不同（脚本 `onesided` 场景依赖此条件，未在其他环境验证）。

### 9.3 对 F2 的建议更新

1. **首选（仍未实测）**：L4 改用标准 TURN 端口池（关 `--multiplex-peer`、`min-port/max-port=50000–60000`）——每个 allocation 唯一 relay 端口，彻底避免共享地址冲突。
2. **已实测的临时缓解（概率性）**：`relay-threads=2`（或 N）→ 两个 relay-only 客户端**恰好不同线程**时可通（§9.1：2 线程、2 客户端成功，端口 19586/19587，v4+v6 同号）；线程 = `hash(src port) % N`，2 线程时约 1/2 概率撞同线程；3 客户端时第 3 个同线程 → 400（§10.2）。需放行端口段，容量/分配受限，**非通用解**。
3. **已实测的单边方案**：一端 relay-only、另一端 host/srflx 时，单实例 `relay-threads=1` 可通（§9.2）；仅适用于能打洞的一端。
4. 多实例（§4.3 已实测）仍可作为测试/特定拓扑方案（中继节点分片）。

**仍未验证**：`relay-threads=2` 下 3+ 个 relay-only 客户端/并发、同线程冲突复现（推断与 §4.2 的 `relay-threads=1` 等价）、标准 TURN 端口池、公网/云安全组、浏览器。

---

## 10. 标准 TURN 端口池与 3 客户端并发（task-27，2026-12-25）

> 承接 §9 / F2。环境同上（同一镜像/脚本）；实测 UTC `2026-12-24T17:52:02–17:52:14` 左右（`/tmp/interop-run-all-4.log`）。脚本新增场景 `pool`、`turn3`（`all` 也会跑）；`stop.sh`/端口检查覆盖 19585–19599。

### 10.1 标准 TURN 端口池（`min-port=19586 max-port=19599`，无 multiplex-peer）→ ✅ 成功

**配置**（`/tmp/coturn-interop/turnserver-pool.conf`，脚本 `write_pool_config`）：

```ini
listening-ip=0.0.0.0
listening-port=19585
no-tcp
no-tls
fingerprint
relay-ip=172.17.0.8
external-ip=127.0.0.1/172.17.0.8
min-port=19586
max-port=19599
relay-threads=1
use-auth-secret
static-auth-secret=<同 secret>
allow-loopback-peers
realm=sglink
cli=no
simple-log
log-file=/interop/turnserver-pool.log
verbose
```

> **`--no-multiplex-peer` 说明**：coturn 4.19.2 **没有这个选项**（`mainrelay.c` 只有 `--multiplex-peer` / `--multiplex-peer-port` / `--multiplex-peer-max-peers`，默认关闭）。「关掉 multiplex-peer」= 配置里**不写** `multiplex-peer` 行；脚本就是这么做的。
> Docker 端口映射改为 `-p 127.0.0.1:19585:19585/udp -p 127.0.0.1:19586-19599:19586-19599/udp`（池内任意端口都要能从宿主到达；19595/19596 也落在该段内）。

**启动**：`Total relay threads: 1`；池模式下 relay socket 是**按 allocation 创建**的——启动时只有 `19585` 监听，不再有固定的 19586/19587 multiplex-peer socket（`ss` 启动快照见 `/tmp/coturn-interop/ss-pool-startup.txt`）。

**运行**：`interop_stun_turn turn --turn-a 'turn:127.0.0.1:19585?transport=udp' --turn-b <同> --user … --pass … --timeout 25`（两端 relay-only、同一个 URL、同一个实例）。

**SDP 候选**（`/tmp/coturn-interop/sdp-pool/`）：

```text
[interop] offer(A): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19596 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19596 typ relay raddr 0.0.0.0 rport 9
[interop] answer(B): 2 ICE candidate(s):
  a=candidate:2763025403 1 udp 16777215 127.0.0.1 19590 typ relay raddr 0.0.0.0 rport 9
  a=candidate:2763025403 2 udp 16777215 127.0.0.1 19590 typ relay raddr 0.0.0.0 rport 9
[interop] candidates: offer host=0 srflx=0 relay=2; answer host=0 srflx=0 relay=2
```

→ 两个 peer **各自拿到不同 relay 端口**（本次 `19596` / `19590`，均在 19586–19599 池内；具体端口由池分配，不固定）。

**coturn 日志**（`turnserver-pool.log`）：

```text
INFO IPv4. Local relay addr: 172.17.0.8:19596
INFO incoming packet ALLOCATE processed, success (session 000000000000000001)
INFO IPv4. Local relay addr: 172.17.0.8:19590
INFO incoming packet ALLOCATE processed, success (session 000000000000000002)
INFO incoming packet CREATE_PERMISSION processed, success (session 000000000000000002)
INFO incoming packet CREATE_PERMISSION processed, success (session 000000000000000001)
INFO incoming packet CHANNEL_BIND processed, success (session 000000000000000002)
INFO incoming packet CHANNEL_BIND processed, success (session 000000000000000001)
```

**结果**：`ChannelOpen` + 双向文本/二进制 OK；`RESULT mode=L4-TURN b_mode=turn ok=true … offer_relay=2 answer_relay=2 text_roundtrip=true binary_roundtrip=true`。

**抓包**（`turn-pool.pcap`）：

```text
udp port 19585: 92     # 控制
udp port 19590: 36     # B 的 relay socket
udp port 19596: 36     # A 的 relay socket
（19586–19589、19591–19595、19597–19599 均为 0）
```

中继流量为 `172.17.0.8:19590 ↔ 172.17.0.8:19596`（`tcpdump -nn -r /interop/turn-pool.pcap 'udp port 19590 or udp port 19596'`）。

**结论**：**标准 TURN 端口池（无 multiplex-peer，`min-port=19586 max-port=19599`）下，同一实例上的两个 relay-only peer 成功建连**——各拿不同 relay 端口、无共享 peer 冲突。这是 F2 的**可靠解法**（每个 allocation 独立 relay 端口）；代价是放开端口段（v7 已预留 50000–60000/UDP；本轮用 19586–19599 作临时测试端口）。**未在公网/云安全组验证**。

### 10.2 可选：`relay-threads=2` + 3 个 relay-only 客户端 → 第 3 个同线程冲突（400）

在 §9.1 的 multiplex-peer `relay-threads=2`（19586/19587）单实例上，用 `interop_stun_turn turn3` 创建 3 个 relay-only peer：A、B 先 `create_offer` 各分配一个 relay；C（第 3 个客户端）再 `accept_offer` 分配第 3 个。

**本次运行（`turn3.log`，C 答 A 的 offer）**：

```text
[interop] turn3 relay ports: A=Some(19587) B=Some(19586) C=Some(19587)
[interop] turn3 pair=A<->C same_relay_port=true (C is the 3rd client)
[interop] turn3 EXPECTED FAILURE for same-relay-port pair A<->C: A: timed out after 10s waiting for ChannelOpen
[interop] RESULT mode=TURN3 same_relay_port=true ok=true (A<->C failed as expected) port_a=Some(19587) port_b=Some(19586) port_c=Some(19587)
```

**第二次（`turn3b.log`，C 答 B 的 offer；重启实例后的新分配）三者全落同一线程**：

```text
[interop] turn3 relay ports: A=Some(19587) B=Some(19587) C=Some(19587)
[interop] turn3 pair=B<->C same_relay_port=true (C is the 3rd client)
[interop] turn3 EXPECTED FAILURE for same-relay-port pair B<->C: B: timed out after 10s waiting for ChannelOpen
```

coturn 日志（`turnserver-a-turn3.log`）对同端口 pair 的 `CREATE_PERMISSION` 反复报（共 32 次）：

```text
incoming packet CREATE_PERMISSION processed, error 400: Peer address already used by another multiplex-peer allocation
```

**结论**：`relay-threads=2` 下 3 个 relay-only 客户端时，**第 3 个客户端与先前的某个客户端同 relay 线程/同 relay 端口**（线程 = `hash_int32(客户端 UDP 源端口) % relay_threads`，非轮询；实测出现「C 与 A 同端口」和「三者全同端口」两种）；同端口的一对互相建连被 coturn `400 Peer address already used by another multiplex-peer allocation` 拒绝、ICE 超时。**`relay-threads=2` 最多可靠支持 2 个 relay-only 客户端（每线程 1 个），且能否成对成功还是概率性的**：本次 `all` 的 `rt2` 第 1 次尝试两客户端同为 19586 → 400 超时（`rt2-attempt1-same-thread.log`），第 2 次才分落 19586/19587 成功。因此它不是可扩展的 F2 解法。

### 10.3 F2 方案对比（更新）

| 方案 | 实测结果 | 可靠性 |
|---|---|---|
| **标准 TURN 端口池**（无 multiplex-peer，`min-port..max-port`） | ✅ 2 relay-only peer 成功，各拿不同 relay 端口（19596/19590） | **可靠**（每 allocation 独立端口）；需放开端口段 |
| `relay-threads=2` multiplex-peer | ⚠️ 2 客户端可成功（不同线程时）；3 客户端第 3 个同线程 → 400；本次 `all` 首次尝试同线程失败 | **概率性**（线程 = hash(src port) % N）；容量≈线程数；非通用解 |
| 单边 TURN（`relay-threads=1`，仅一端 relay） | ✅ 成功（§9.2） | 仅适用能打洞的一端 |
| 双实例（§4.3） | ✅ 成功 | 特定拓扑/测试 |

→ **建议 L4 采用标准 TURN 端口池**（`min-port/max-port` 如 50000–60000/UDP，或按需收窄），与 v7「50000–60000 按需」一致；`multiplex-peer` 保留给单边/非 L4 场景或作为兼容选项。需 lead 决策并同步端口表/防火墙/文档（`turnserver.conf.example` 等，lead 管）。
