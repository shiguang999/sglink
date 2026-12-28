# 真实 STUN/TURN 联调脚本（WP7o / task-23 + task-24/27 后续实验）

用**已打补丁的 coturn**（`deploy/coturn/coturn-multiplex-peer-same-port.patch`，4.19.2）
在 Docker 里实测 SgLink WebRTC 栈（webrtc-rs 0.21.5）的 **L2 真 STUN** 与 **L4 真 TURN
（relay-only）**，并验证 `FlowClient` + `RunningServer` 的 `/api/turn-credentials` 全链路。

> 实测过程、日志片段、SDP 候选、结论与未决见
> [`docs/ai/调研-真实STUN-TURN-联调.md`](../../docs/ai/调研-真实STUN-TURN-联调.md)。

## 端口（临时高位端口，不碰 3480 / 9585 / 9586）

| 端口 | 用途 | 对应实例 |
|---|---|---|
| `19585/UDP` | STUN + TURN 控制（`listening-port`） | coturn A |
| `19586/UDP` | multiplex-peer 中继（`--multiplex-peer-port`；`relay-threads=1` 时唯一中继端口，`=2` 时为 thread 0） | coturn A |
| `19587/UDP` | multiplex-peer 中继（仅 `relay-threads=2` 时：thread 1，`rt2` 场景） | coturn A |
| `19595/UDP` | STUN + TURN 控制 | coturn B（第二实例，见下） |
| `19596/UDP` | multiplex-peer 中继 | coturn B |
| `19586–19599/UDP` | **标准 TURN 端口池**（`min-port=19586 max-port=19599`，`pool` 场景；按 allocation 分配） | coturn A（pool 模式） |

容器把 UDP `19585` 与池段 `19586–19599` 发布到宿主 `127.0.0.1`（`-p 127.0.0.1:19585:19585/udp -p 127.0.0.1:19586-19599:19586-19599/udp`，覆盖 19586/19587/19595/19596 及池内任意端口）；容器内 `listening-ip=0.0.0.0`、
`relay-ip=<容器 eth0 IP>`、`external-ip=127.0.0.1/<容器 eth0 IP>`，所以：

- 宿主连 `127.0.0.1:19585` 的 TURN 控制 / STUN 经 docker-proxy 到容器；
- TURN `XOR-RELAYED-ADDRESS` 通告为 `127.0.0.1:19586`（宿主可经发布端口到达）；
- coturn 内部把 `127.0.0.1` 映射回容器 IP（`172.17.x.x`）作为 peer 地址。

> ⚠️ 不能用 `external-ip=127.0.0.1` 的**单 IP 形式**：那会让 coturn 把任何 peer
> `127.0.0.1` 映射成 `0.0.0.0`，`CREATE_PERMISSION` 报 `403 Forbidden IP`。
> 必须写成 `external-ip=127.0.0.1/<容器IP>`（public/private）。

## 为什么起两个 coturn 实例

`--multiplex-peer` 下同一 relay 线程的**所有 allocation 共用一个中继 IP:port**。
两个 relay-only peer 都连**同一个**实例时，双方通告的 relay 候选都是
`127.0.0.1:19586`；第二个 allocation 对该 peer 注册时被 coturn 拒绝：

```text
CREATE_PERMISSION processed, error 400: Peer address already used by another multiplex-peer allocation
```

→ 单实例 relay-only ↔ relay-only **建连失败**（脚本里作为「预期失败」对照保留）。
所以成功用例让 A 用实例 A（`19585/19586`）、B 用实例 B（`19595/19596`），
两个 relay 候选不同（`127.0.0.1:19586` vs `127.0.0.1:19596`），
coturn 的共享中继 socket 在容器内 `172.17.0.8:19586 ↔ 172.17.0.8:19596` 互相转发。

> 生产部署若两侧都只能走同一台 coturn 的 multiplex-peer 单端口，会撞上这个限制；
> 这是本轮实测发现的**架构未决项**，详见调研文档 §结论/未决。

### F2 后续实验（task-24）：`rt2` 与 `onesided` 场景

| 场景 | 做法 | 实测结果（2026-12-25） |
|---|---|---|
| `rt2` | **单实例** A，`relay-threads=2`（`relay-ip=<容器IP>` + `relay-ip=::1`）→ 19586/19587，每端口 v4+v6 同号；两 relay-only peer 用**同一个** TURN URL | ✅ **成功**：两 peer 拿到不同 relay 候选 `127.0.0.1:19586` / `127.0.0.1:19587`；DataChannel 双向 OK；pcap 19586=36、19587=36；coturn 两个 allocation 分落 thread 0/1（session 前缀 `000…`/`001…`）。**但**仅当两端恰好落到不同 relay 线程时才成立（容量 ≈ 线程数，需放行端口段），不是通用解 |
| `onesided` | **单实例** A，`relay-threads=1`；A（offerer）有 TURN 凭据（`Relay`），B（answerer）**无 TURN**：`--b-mode stun --stun 127.0.0.1:19585 --b-udp-bind 0.0.0.0:0`（host+srflx） | ✅ **成功**：offer 仅 relay（19586）；answer host=8 srflx=6 relay=0；双向 OK；pcap 19586=114。依赖容器能访问 B 的 host/srflx 候选（本机 Docker Desktop 可行；换环境/防火墙可能不同）。另测 `--b-mode host`（B 仅 host）也成功 |
| `pool`（task-27） | **单实例、无 multiplex-peer**：`min-port=19586 max-port=19599`、`relay-threads=1`、`relay-ip=<容器IP>` + `external-ip=127.0.0.1/<容器IP>`；两 relay-only peer 同一 URL | ✅ **成功**：各拿**不同** relay 端口（本次 19596 / 19590，池内）；双向 OK；pcap 19596=36、19590=36。**F2 的可靠解法** |
| `turn3`（task-27 可选） | 单实例 `relay-threads=2`（multiplex-peer，19586/19587）；`interop_stun_turn turn3` 创建 3 个 relay-only peer（A、B 先 offer，C 再答 A 或 B 的 offer；`--turn3-answer a|b`） | 3 客户端 `A=19587 B=19586 C=19587`（或三者全 19587）→ 同端口 pair 被 coturn `400 Peer address already used...` 拒绝、ICE 超时（**预期**，脚本断言 `same_relay_port=true` + 400） |

> **线程分配不是轮询**：coturn `netengine.c send_socket_to_general_relay` 用 `hash_int32(客户端 UDP 源端口) % relay_threads` 选 relay 线程。`relay-threads=2` 时两个客户端约 1/2 概率同线程 → 同 relay 端口 → 400。`rt2`/`turn3` 场景因此会**重启实例重试**（rt2 最多 5 次、turn3 最多 4 次）直到出现预期结果（`rt2` 需不同端口；`turn3` 需同端口 pair + 400）。`rt2` 第 1 次尝试同线程失败（`rt2-attempt1-same-thread.log`）、第 2 次成功，已在本次 `all` 中观察到。
>
> 调研文档 §9（task-24）与 §10（task-27）有完整日志/SDP/pcap 证据与限制说明。**结论：F2 首选标准 TURN 端口池（`pool`）；`relay-threads=2` 仅概率性缓解。**

## 前置条件

- Docker 可用；`openssl`、`lsof`、`cargo`；
- 已构建好的补丁版 coturn Linux 二进制，默认在
  `/tmp/coturn-src/build-linux/bin/`（`turnserver`、`turnutils_uclient`、…）。
  构建方式见 [`deploy/coturn/README.md`](../../deploy/coturn/README.md) 与
  [`docs/ai/调研-coturn-multiplex-peer-实测.md`](../../docs/ai/调研-coturn-multiplex-peer-实测.md)。
  可用 `SGLINK_COTURN_BIN=<dir>` 覆盖。
- 首次运行需要网络：脚本用 `debian:bookworm-slim` 安装 coturn 运行时依赖
  （`libssl3`、`libmicrohttpd12`、`libevent-*-2.1-7`、`libsqlite3-0`、`iproute2`、`tcpdump`），
  然后 `docker commit` 成本地镜像 `sglink-coturn-interop:4.19.2-runtime` 缓存起来；
  以后运行不再需要 apt。删掉该镜像即可强制重建。

## 用法

```bash
# 全部场景（STUN + 单实例预期失败 + 双实例 TURN + Flow L2/L4 + rt2 + onesided + pool + turn3），结束后自动删容器
scripts/interop-stun-turn/run.sh all

# 只跑某组：stun | turn | flow | rt2 | onesided | pool | turn3
scripts/interop-stun-turn/run.sh stun
scripts/interop-stun-turn/run.sh rt2        # F2 后续(1)：单实例 relay-threads=2（自动重试同线程冲突）
scripts/interop-stun-turn/run.sh onesided   # F2 后续(2)：单实例 relay-threads=1 + 仅 offerer TURN
scripts/interop-stun-turn/run.sh pool       # task-27：标准 TURN 端口池（min-port=19586 max-port=19599）
scripts/interop-stun-turn/run.sh turn3      # task-27 可选：relay-threads=2 + 3 个 relay-only 客户端

# 调试时保留容器（之后手动清理）
KEEP=1 scripts/interop-stun-turn/run.sh turn
scripts/interop-stun-turn/stop.sh

# 手动清理 / 确认端口已释放
scripts/interop-stun-turn/stop.sh
```

脚本会在开始时 `docker rm -f sglink-coturn-interop`（只删这个名字的测试容器），
并**拒绝**在 19585–19599 被其它进程占用时继续（不会杀别的进程）。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `SGLINK_INTEROP_DIR` | `/tmp/coturn-interop` | 输出目录（配置、日志、pcap、SDP、secret、creds） |
| `SGLINK_COTURN_BIN` | `/tmp/coturn-src/build-linux/bin` | 补丁版 coturn 二进制目录 |
| `SGLINK_COTURN_CONTAINER` | `sglink-coturn-interop` | 容器名 |
| `SGLINK_COTURN_IMAGE` | `sglink-coturn-interop:4.19.2-runtime` | 缓存的运行时镜像 |
| `SGLINK_COTURN_BASE_IMAGE` | `debian:bookworm-slim` | 构建缓存镜像的基础镜像 |
| `CARGO_HOME` | `/tmp/cargo-home` | cargo home（与仓库其它脚本一致） |
| `KEEP` | `0` | `1` = 结束后保留容器 |

## 跑什么

| 场景 | 命令（脚本内部） | 预期 |
|---|---|---|
| `stun` | `cargo run -p sglink-flow --example interop_stun_turn -- stun --stun 127.0.0.1:19585` | offer/answer 均含 `typ srflx`（各 2 条：component 1/2），DataChannel 双向文本+二进制 OK |
| `turn`（对照） | 同上 `turn --turn-a turn:127.0.0.1:19585?... --turn-b <同>` | **失败**：coturn 日志 `400 Peer address already used by another multiplex-peer allocation` |
| `turn`（成功） | `... turn --turn-a turn:127.0.0.1:19585?... --turn-b turn:127.0.0.1:19595?...` | offer/answer 只有 `typ relay`（各 2 条），建连 + 双向文本/二进制 OK；pcap 显示 19586↔19596 中继流量 |
| `flow` L2 | `cargo run -p sglink-flow --example interop_flow -- l2 --stun 127.0.0.1:19585` | `FlowClient` 强制 `Level::P2p`，报告 `final_level=p2p`，收发 OK |
| `flow` L4 | `... interop_flow -- l4 --turn-url-a turn:127.0.0.1:19585?... --turn-url-b turn:127.0.0.1:19595?... --turn-secret <secret>` | 服务端 `/api/turn-credentials` 签发 `username=<expires>:alice/bob`；`Level::Turn` + `"TURN 中继"`，收发 OK |
| `rt2` | 单实例 `relay-threads=2`；`interop_stun_turn turn --turn-a turn:127.0.0.1:19585?... --turn-b <同>` | 两端 relay-only 拿到**不同** relay 候选（19586 / 19587；A/B 谁拿哪个不固定）；建连 + 双向文本/二进制 OK；pcap 19586=36、19587=36 |
| `onesided` | 单实例 `relay-threads=1`；`interop_stun_turn turn --turn-a turn:127.0.0.1:19585?... --b-mode stun --stun 127.0.0.1:19585 --b-udp-bind 0.0.0.0:0` | A relay-only（19586）、B host+srflx（无 relay）；建连 + 双向文本/二进制 OK；pcap 19586=114 |

> `interop_stun_turn turn` 新增 `--b-mode <turn|stun|host>` / `--b-udp-bind <ADDR:PORT>`：默认 `turn`（两端都 TURN，行为同前）；`stun` = B 用 `RtcConfig::l2_url(--stun)`；`host` = B 用 `RtcConfig::lan()`。用于单边 TURN 实验。
>
> STUN 候选里 `srflx` 的地址是 Docker 网关地址（`172.17.0.1:<随机端口>`），
> 因为宿主→容器的 Docker 端口映射做了 NAT（源端口也被改写）；ICE 实际用
> `typ host`（`127.0.0.1:<本地端口>`）建连。`typ srflx` 出现即证明 STUN
> Binding 请求确实到达了 coturn 并得到应答。真实公网部署时 `srflx` 应为公网
> `IP:port`（未在公网验证）。

## 输出（`/tmp/coturn-interop`）

| 文件 | 内容 |
|---|---|
| `turnserver-a.conf` / `turnserver-b.conf` | 生成的 coturn 配置（含 `static-auth-secret`，权限 600；`turnserver.conf` 为 A 的副本） |
| `turnserver-a.log` / `turnserver-b.log` | 最近一次 coturn 日志（ALLOCATE / CREATE_PERMISSION / CHANNEL_BIND、multiplex-peer 绑定行） |
| `turnserver-a-two-instance.log` / `turnserver-b-two-instance.log` | `all` 的双实例阶段（STUN/TURN/Flow）归档日志 |
| `turnserver-a-rt2.log` / `turnserver-a-one-sided.log` | `rt2` / `onesided` 单实例阶段的 coturn 日志 |
| `turnserver-pool.log` / `turnserver-a-pool.log` | `pool` 标准 TURN 端口池 coturn 日志（`Local relay addr` 两条不同端口、`Total relay threads: 1`） |
| `turnserver-a-turn3.log` | `turn3` 的 coturn 日志（含 400 `Peer address already used...`） |
| `turnserver-a-two-instance.log` / `turnserver-b-two-instance.log` | 双实例阶段归档日志（同上，保留） |
| `turn-secret.txt` | 每次运行新生成的随机 REST secret（600） |
| `creds.txt` | `openssl` 按 REST 规则签发的测试凭据（600） |
| `ss.txt` | 容器内 `ss -ulnp` 快照（最近一次启动；`rt2` 的 19586/19587 + v6 见控制台输出与 `turnserver-a-rt2.log`；pool 启动时只有 19585，见 `ss-pool-startup.txt`） |
| `stun-run.log` / `turn-single-instance.log` / `turn-two-instance.log` / `flow-l2.log` / `flow-l4.log` | 各示例的完整 stdout（含候选、事件、报告） |
| `turn-rt2.log` / `turn-one-sided.log` / `turn-one-sided-host.log` | F2 后续实验输出（`rt2`、单边 TURN；`host` 为 B 仅 host 的手工对照） |
| `rt2-attempt1-same-thread.log` | `rt2` 首次尝试两 peer 同落 19586 → 400 超时（线程 hash 概率性证据） |
| `turn-pool.log` / `sdp-pool/` / `turn-pool.pcap` | `pool` 输出 / SDP / 抓包（19596↔19590） |
| `turn3.log` / `turn3b.log` / `sdp-turn3/` / `sdp-turn3b/` / `turn3.pcap` | `turn3` 两次运行（C 答 A / 答 B）输出 / SDP / 抓包 |
| `sdp/offer-a.sdp`、`sdp/answer-b.sdp` | 成功用例的 SDP（STUN 与 TURN 双实例；`sdp-single/` 为单实例对照） |
| `sdp-rt2/`、`sdp-one-sided/` | `rt2`、单边 TURN 的 SDP（含候选） |
| `*.pcap` + `pcap-summary.txt` | 容器内 `tcpdump -ni any` 抓包与按端口计数（含 `turn-rt2.pcap`、`turn-one-sided.pcap`） |
| `ports-after.txt` | 清理后宿主端口检查结果 |
| `container-ip.txt` | 容器 eth0 IP（写配置用） |

## 清理

- 正常结束（`KEEP=0`）：`trap` 里 `docker rm -f sglink-coturn-interop`，并写
  `ports-after.txt`（19585–19599 应全部 free）。
- 中断/`KEEP=1`：`scripts/interop-stun-turn/stop.sh`。
- 不触碰：现有 3480 turnserver、9585/9586 服务、`/tmp/turnserver-sglink.conf`。
