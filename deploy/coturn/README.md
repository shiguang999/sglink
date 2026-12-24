# coturn 部署（SgLink v7 9585/9586）

> 依据：`docs/连接与端口方案-v7-四级回落.md`、`docs/端口规划-v6-9585-简化方案.md` §9–§11。
> 本目录给 **v7** 的 coturn 模板：**9585/UDP = STUN + TURN 控制**，**9586/UDP = TURN 中继**（multiplex-peer 单端口）。

## 端口（v7）

| 端口 | 协议 | 用途 | 备注 |
|---|---|---|---|
| 9585 | UDP | STUN + TURN 控制 | `--listening-port=9585`；**加 `--no-tcp`**（9585/TCP 是 sglink-server 信令） |
| 9586 | UDP | TURN 中继（multiplex-peer） | 1 个 relay 线程 = 1 个端口（IPv4）；IPv4+IPv6 同号需补丁 |
| 50000–60000 | UDP | 按需：标准 TURN 端口池 | 只有关掉 `--multiplex-peer` 才生效 |

## 关键点

1. **必须 `--no-tcp`**：coturn 默认同时监听 TCP 9585 → 和 `sglink-server` 的 9585/TCP 冲突。
2. **multiplex-peer**（coturn ≥ 4.19，本机实测 4.19.2 支持）：把「每会话一个中继端口」压成「每线程一个端口」：
   - 只配 IPv4 `relay-ip` → 只 bind **9586/UDP 一个**（`relay-threads=1`）；
   - 同时配 IPv6 → stock 会占 9586（v4）+ 9587（v6）；
   - **C 方案（v4+v6 同号 9586）**：需要打补丁，见 `docs/端口规划-v6-9585-简化方案.md` §11：
     把 `init_multiplex_peer()` 里 `port_v6_calc = port_v4_calc + 1` 改成与 v4 同号，并确认 IPv6 socket `IPV6_V6ONLY`。
3. **TURN 鉴权**与 `sglink-server` 一致：`use-auth-secret` + `static-auth-secret=$SGLINK_TURN_SECRET`；
   `POST /api/turn-credentials` 返回 `username=<expiry>:<name>`、`password=base64(HMAC-SHA1(secret, username))`。
4. **IPv6-only / 双栈**：v7 默认 A = 只开 IPv4 中继（9586/UDP 一个）；IPv6 客户端走 IPv4 也能用。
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

## 现状

- ⬜ **未实测**：本目录是配置模板；9586/9585 的 coturn 部署、multiplex-peer 同号补丁尚未在服务器上实跑。
- 之前的旧方案（443/3480/50000–60000 段）见 `deploy/README.md`（旧，已被 v7 取代）。
