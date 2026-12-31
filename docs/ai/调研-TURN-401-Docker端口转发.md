# 调研：TURN Allocate 401（2026-12-30）

> 背景：计划-v10 P4-1「TURN 中继 / P2P 打通」的已知遗留 —— 从公网/LAN 走 9585/UDP 做 TURN Allocate 总是 401
> （`scripts/check-turn-alloc.py`）。本轮做了对照实验，**结论：不是凭据问题，疑为 Docker 端口发布（userland proxy）
> 的 UDP 源地址/端口问题；未修好**，记录证据与下一步候选。

## 现象

```
$ SGLINK_HOST=124.126.140.176 SGLINK_PORT=9585 python3 scripts/check-turn-alloc.py
[0] credentials from /api/turn-credentials: user=1798605287:sglink-d66bd92635548105 ttl=600
[1] first response type=0x0113 err=401 realm='sglink' nonce_len=16
[2] Allocate FAILED code=401
```

- 无认证 Allocate → coturn 回 401 challenge（realm `sglink`、nonce）✔
- 带 USERNAME / REALM / NONCE / MESSAGE-INTEGRITY 重发 → **仍然 401**（LAN `192.168.1.100:9585` 同样）。

## 已排除

| 假设 | 实验 | 结论 |
|---|---|---|
| 凭据/secret 不一致 | `/api/turn-credentials` 的 password == base64(HMAC-SHA1(`SGLINK_TURN_SECRET`, username)) 校验一致；turnserver 启动参数 `--static-auth-secret` 同一串 | 排除 |
| realm 不一致 | challenge 的 realm = `sglink`，与 `--realm` 一致 | 排除 |
| coturn 4.19.2 + `--multiplex-peer` 参数组合不兼容 | **本机** docker 跑同一镜像、同参数（`--use-auth-secret --static-auth-secret … --realm=sglink --external-ip=127.0.0.1 --multiplex-peer --multiplex-peer-port=9586 --relay-threads=1`）→ `Allocate OK relayed=127.0.0.1:9586` | 排除 |
| stateless-nonce（4.19.2 默认开，nonce 24 字符、绑客户端地址） | 加 `--stateless-nonce=false` 重启 coturn：nonce 变 **16 字符**，但 **仍 401** | 不是根因（已撤回该改动） |
| 容器内认证 | `docker exec sglink-server turnutils_uclient -y -u … -w … -p 9585 127.0.0.1` → 认证通过（后续 `508 Insufficient Capacity`，不是 401） | **认证逻辑/凭据/secret 都对** |

## 推断

容器内（127.0.0.1）认证通过；从 Mac 经 Docker 发布的端口（公网 124.126.140.176 或 LAN 192.168.1.100）进来就 401。
两者唯一区别是 **Docker 的 UDP 端口转发（docker-proxy userland proxy）**。最可能：coturn 看到的客户端源地址/端口
与第一次 challenge 时不同（或会话查不到）→ nonce/session 校验失败 → 401。STUN 能通（单包请求-响应，无会话/无 nonce）。

## 下一步候选（未做）

1. **绕过 docker-proxy**：让 coturn 用 `network_mode: host`（Windows Docker Desktop 的 host 网络支持有限）；
   或独立 coturn 容器用 host 网络；或路由器直接 DNAT 到容器 IP（不经过 Docker 的 UDP 代理）。
2. 在路由器/Windows 宿主机上抓包看两次 Allocate 的源端口是否变化，验证推断。
3. 换 coturn 版本/参数（如 `--relay-threads>1` + 端口池、非 multiplex 模式）看是否仍 401。
4. 若最终只能 host 网络：`deploy/compose.remote.yaml` 的 9585/9586 UDP 需要调整（`network_mode: host` 时端口映射失效）。

## 影响

- L4 TURN 目前**不可用**；L1 局域网直连 / L2 P2P / L3 TCP 中继不受影响。
- 本轮实验做过又撤回：`deploy/docker-entrypoint.server.sh` 加 `--stateless-nonce=false`（无效）、镜像 tag 试升 v0.8.0（rustup 下载卡住未构建成功）、
  容器内 `docker cp` 替换 entrypoint（已恢复原脚本并重启）。仓库与远端容器现与实验前一致（镜像 v0.7.0）。

## 2026-12-31 追加：host 网络试验（未成功）

- 在远端 `docker run --network host coturn/coturn:4.19.2 turnserver … --listening-port=9595`（`--stateless-nonce=false`，relay-threads=1）：
  容器启动、日志显示 relay 初始化完成（仅见 IPv6 relay 行 `fdc4:f303:9324::*`，无 IPv4 relay 行；warning "NO EXPLICIT LISTENER ADDRESS(ES) ARE CONFIGURED"）。
- 从 Mac 对 `192.168.1.100:9595` 发 TURN Allocate（`TURN_USER/TURN_PASS` 手工算 HMAC）：**超时无响应**（不是 401）→ 说明 host 网络下该端口从局域网不可达：
  可能 Windows 防火墙未放行 9595/UDP，或 Docker Desktop(Windows) 的 host 网络不把端口暴露到 LAN。
- 已删除测试容器 `turn-host-test`（远端恢复原状：只有 `sglink-server` v0.7.0 + `sglink-web`）。
- 结论不变：TURN 401 仍未修；下一步需要在**宿主机侧**操作（放行/转发 UDP 9585+9586、路由器直接 DNAT 到容器 IP 绕过 docker-proxy、或把 coturn 移到 host 网络并确认防火墙），这些超出本机可改范围。

## 2026-12-31 最终结论：**是测试脚本的 bug，不是服务器/TURN 的问题**（已修复并验证通过）

用户放开 9585 后复测：仍然 401。但给 coturn 加 `--verbose` 看到日志里其实 **ALLOCATE processed, success**！
用带 txid 打印的调试脚本抓包发现：coturn 会对无认证的 Allocate **重传 401 challenge**（同一个 txid 的两条 401），
而 `scripts/check-turn-alloc.py` 的第二次 `recvfrom` **没有按事务 ID（bytes[8:20]）匹配**，把重复的旧 401 当成第二次请求的响应 →
误报 `Allocate FAILED code=401`。本地 coturn 因为时延小/不重传所以没暴露。

- 修复：`scripts/check-turn-alloc.py` 增加 `recv_matching(txid)`（循环 `recvfrom` 直到 `data[8:20] == txid`），两次请求都按 txid 匹配。
- 验证（2026-12-31，服务端仍是 v0.7.0 镜像；entrypoint 已恢复为仓库原样，`stateless-nonce` 默认开，nonce 24 字符）：
  - `SGLINK_HOST=192.168.1.100 SGLINK_PORT=9585 python3 scripts/check-turn-alloc.py` → **`Allocate OK type=0x0103 relayed=192.168.1.100:9586 lifetime=600s`**（当时 external-ip 还是 LAN IP）
  - `SGLINK_HOST=api.sglink.jdouzi.net SGLINK_PORT=9585` → 同上 OK；`124.126.140.176:9585` → OK
  - STUN：LAN `192.168.1.100:9585` 40 字节回复；`api.sglink.jdouzi.net:9585` 40 字节回复
- 顺带修正：`SGLINK_TURN_EXTERNAL_IP` 由 `192.168.1.100` 改为公网 `124.126.140.176`（`.env.remote`，gitignored）→ 重新 `docker compose up -d`：
  - 公网/域名/LAN 三条路径 Allocate → **`relayed=124.126.140.176:9586`**（公网客户端可用的中继地址）。
  - coturn 运行参数确认 `--external-ip=124.126.140.176`。
- 之前尝试过又撤回的：`--stateless-nonce=false`（无效）、host 网络 9595 试验（9595 未放行 → 超时）、容器内 docker cp 改 entrypoint（已恢复原样）。
- 结论：**L4 TURN 中继可用**（至少 Allocate 成功、relay 地址公网可达）；`--stateless-nonce` 无需修改。
  未验证：真实两端经 TURN 建立媒体/数据的端到端链路（需跨网两端实测）。

## 2026-12-31 追加：真实 TURN 中继端到端探针（`turn_probe`，未打通）

- 新示例 `packages/core/sglink-rtc/examples/turn_probe.rs`：两个 `RtcPeer` 都设 `RTCIceTransportPolicy::Relay` +
  `IceServer::turn(host, user, pass)`（凭据取自 `POST /api/turn-credentials`）→ 仅用中继候选互连。
- 实测（本机两 peer，公网 coturn `api.sglink.jdouzi.net:9585`）：`offer 完成：7.87s，含 relay 候选: true`；
  `answer 完成：7.91s，含 relay 候选: true`；但 `connected: false（15.06s）` → **TURN Allocate 成功但中继数据没通**。
- 可能原因（未证实）：**9586/UDP 未放行**（relayed 地址 `124.126.140.176:9586`，用户只确认放开了 9585）；或本机在 LAN 内访问公网 relay 地址
  需要路由器 hairpin NAT。→ 需在宿主机/路由器放行 **UDP 9586**（以及 9586–9587 端口段）后再测。
- 另：`stun_probe` 实测 L2 gather 在真实 STUN 下可用（见 v0.4.3 changelog）。

## 2026-12-31 追加：9586/UDP 外部可达性探测（check-host.net，结论不确定）

- `check-host.net/check-udp?host=124.126.140.176:9586` → 62 个节点全部 `timeout`；但**对照 9585 也一样全 timeout**（UDP 探测没有应用层回应，区分不了「开放」与「无回应」）。
  → 该在线 UDP 端口检测法无效，不能据此判断 9586 是否放行。
- 目前仍无法在本机确认 9586/UDP 是否通；`turn_probe` 仍是 `connected: false（15.05s）`。本机与服务器同在 192.168.1.0/24，
  即便 9586 已放行也可能受**路由器 hairpin NAT** 影响 → 需要在**外网机器**上跑 `turn_probe`（或用户确认路由器 9586 转发 + hairpin）才能定论。

## 2026-12-31 最终：multiplex-peer 不支持两端 relay-only → 改端口段 9586–9686

- 外网 Windows 机器跑 `turn_probe.exe`（用户放开 9585/9586 + 路由器 UDP 9585/9586 映射后）：offer 0.11s / answer 0.05s 含 relay 候选，
  但 `connected: false（15.34s）` —— 与 my Mac 相同 → 不是 hairpin、也不是 9586 没开。
- 根因（项目文档 `docs/deploy/连接与端口方案-v7-四级回落.md` 早有记载）：`--multiplex-peer` 下所有 allocation 共用同一中继地址
  （124.126.140.176:9586）→ **两端都 Relay-only 时 relay 候选相同**，coturn `400 Peer address already used by another multiplex-peer allocation`。
- 修：`deploy/docker-entrypoint.server.sh` 去 `--multiplex-peer`/`--multiplex-peer-port=9586`，改 `--min-port=9586 --max-port=9596`（11 个端口，够 ~5 路 L4 并发；按需调大）；
  `deploy/compose.remote.yaml` 发布 `9586-9596:9586-9596/udp`。远端已重建容器（healthy，9586–9686/UDP 已发布，coturn 参数确认 --min-port/--max-port）。
- 待用户：**路由器/防火墙放行 UDP 9586–9596**（原只有 9586）→ 再跑 turn_probe.exe（同机两 peer，现在应拿到不同 relay 端口）应 `RESULT: OK`。

## 2026-12-31 回退：不开 TURN 端口段，主路径回到「9585/UDP STUN 打洞 + 9585/TCP 中继」

- 用户指出：按 [调研-端口对比-三家与SgLink.md](调研-端口对比-三家与SgLink.md)，三家只有 CrossDesk（WebRTC）要 TURN 端口段；
  RustDesk / mxpyrd 都是「一个 UDP 打洞（STUN）+ TCP 中继」。SgLink 已有同样的两级：**L2 = 9585/UDP STUN 打洞**、**L3 = 9585/TCP 自研中继**。
- 已回退端口段改动：`--multiplex-peer --multiplex-peer-port=9586` + `9586:9586/udp` 单端口恢复；远端容器重建 healthy。
  用户不需要再放行 9586–9596；只要 9585/UDP + 9585/TCP。
- L4 TURN 作为可选兜底：multiplex-peer 单端口不支持两端 relay-only（已记载），要启用 L4 才需改端口段。
