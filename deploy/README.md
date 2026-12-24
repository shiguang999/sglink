# SgLink 服务器部署（旧版 443/9090/19090 方案）

> ⚠️ **2026-12-25：端口已改为 v7 定稿**：服务端 **9585 TCP+UDP**（信令 WSS + 自研 TCP 中继 + STUN/TURN 控制）、**9586/UDP**（TURN 中继 multiplex-peer）、**9588/TCP**（管理台）、**9589/TCP**（Web 客户端）；客户端 9587（局域网直连）。
> 新方案：[连接与端口方案-v7-四级回落.md](../docs/连接与端口方案-v7-四级回落.md) · coturn 模板：[deploy/coturn/README.md](coturn/README.md)。本页（443/9090/19090）为旧部署，仅历史参考。

**你不需要单独部署中继**：`services/server/compose.yaml` 里已经加了 `sglink-relay` 服务，
和信令服务一起 `docker compose up -d` 就会同时起来。

## 端口规划

| 端口 | 服务 | 对外暴露 |
|---|---|---|
| 443 | nginx 反代 | ✅ 唯一对外（客户端只连它） |
| 9090 | sglink-server（信令，TLS） | ❌ 仅本机 |
| **19090** | **sglink-relay（跨网中继）** | ❌ 仅 127.0.0.1（由 nginx 转发） |
| 8080 | sglink-web | ❌ 仅本机 |

## 启动 / 重启

```bash
cd services/server
docker compose up -d --build        # 会同时构建并启动 sglink-relay
docker compose ps                   # 应看到 sglink_relay
ss -ltnp | grep 19090               # 期望 127.0.0.1:19090
```

> 若暂时不想重建整个 compose，也可以手动把二进制放进已有容器：
> ```bash
> docker cp target/release/sglink-relay sglink-server:/usr/local/bin/
> docker exec -d sglink-server /usr/local/bin/sglink-relay 127.0.0.1:19090
> ```
> （容器重启后需重新执行，长期还是用 compose）

## 外网映射（你来做）

客户端只连 `sglink.jdouzi.net:443`。请在 nginx 上加 stream 分流（见 `deploy/nginx-sglink.conf`）：

```nginx
stream {
  upstream sglink_signal { server 127.0.0.1:9090; }
  upstream sglink_relay  { server 127.0.0.1:19090; }

  # TLS 握手 → 信令；非 TLS（中继的 SGLINK-JOIN/信令头）→ 中继
  map $ssl_preread_protocol $sglink_backend {
    ""      sglink_relay;
    default sglink_signal;
  }

  server {
    listen 443;
    ssl_preread on;
    proxy_pass $sglink_backend;
    proxy_timeout 1h;
  }
}
```

如果暂时不想动 443，也可以直接把 **19090 端口**映射到公网，客户端把服务器地址填成
`你的公网IP:19090`（不加密，仅建议内网/测试使用）。

## 验证已部署

```bash
# 中继是否响应（在本机执行）
printf 'SGLINK-SIGNAL TAKE test box\n' | nc -q1 127.0.0.1 19090
# 期望输出：SGLINK-NONE

# 设备目录
printf 'SGLINK-LOOKUP 621359144\n' | nc -q1 127.0.0.1 19090
```

## 客户端填法

| 端 | 操作 |
|---|---|
| 桌面 | 远程页 → 输入对端设备 ID 或 IP → 「连接」（自动 直连 → P2P → 中继） |
| Android | 远程页 → ＋ → 连接远程设备 → 输入设备代码 + 密码连接 |
