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
