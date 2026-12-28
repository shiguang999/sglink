# nginx 对外暴露中继（复制即用）

> ⚠️ **历史部署文档（旧端口 443 / 9090 / 19090，已被 v7 取代，仅备查）**：当前连接/端口一律以 [连接与端口方案-v7-四级回落.md](连接与端口方案-v7-四级回落.md) 为准（9585 信令/中继、9586 TURN、9588 管理台、9589 Web、9587 局域网直连）；服务端以 `sglink-server` 为准，不再使用 `services/server`。归档见 [调研-目录清理清单.md](../ai/调研-目录清理清单.md) P2。

## 现状

| 位置 | 地址 | 说明 |
|---|---|---|
| 公网入口 | `sglink.jdouzi.net`（117.69.71.130） | 已知可用 |
| 反代 nginx | `192.168.1.100` | 现在把 9090 转到 192.168.1.238 |
| 信令服务 | `192.168.1.238:9090` | TLS-only（`https://…/stats` 返回 200） |
| **中继服务** | **`192.168.1.238:19090`** | 已在 docker 容器 `sglink_relay` 运行，明文 TCP |

中继容器启动命令（已在本机执行，重启自动恢复）：

```bash
docker run -d --name sglink_relay --restart unless-stopped \
  -p 19090:19090 sglink/relay:latest 0.0.0.0:19090
```

本机验证通过：`127.0.0.1:19090` 与 `192.168.1.238:19090` 都返回 `SGLINK-NONE`。

---

## 方案 A（**不推荐**，仅当无法新增端口时）：443 端口分流

在 `192.168.1.100` 的 nginx 主配置里加 **stream** 段（宝塔：`/www/server/nginx/conf/nginx.conf`，
若已有 `stream{}` 就追加 server 块；注意 stream 与 http 不能同时 listen 443）：

```nginx
stream {
    upstream sglink_signal {
        server 192.168.1.238:9090;
    }
    upstream sglink_relay {
        server 192.168.1.238:19090;
    }

    # TLS 握手（0x16）→ 信令；其余 → 中继（中继是明文协议头）
    map $ssl_preread_protocol $sglink_backend {
        ""      sglink_relay;
        default sglink_signal;
    }

    server {
        listen 443;
        ssl_preread on;
        proxy_pass $sglink_backend;
        proxy_connect_timeout 5s;
        proxy_timeout 1h;      # 镜像/长连接
        proxy_buffer_size 16k;
    }
}
```

**前提**：443 目前如果被宝塔的 http 站点占用，需要把网站迁到别的端口，或者改用方案 B。
`stream` 需要 nginx 带 `--with-stream --with-stream_ssl_preread_module`（宝塔默认编译一般带 stream 模块，
可用 `nginx -V 2>&1 | grep -o with-stream` 确认）。

启用后：

```bash
nginx -t && nginx -s reload
# 外部验证（在任意一台机器）
printf 'SGLINK-SIGNAL TAKE t b\n' | nc -q1 sglink.jdouzi.net 443
# 期望：SGLINK-NONE
```

客户端无需改配置，默认就连 `sglink.jdouzi.net:443`。

---

## 方案 B（**推荐**，对齐 RustDesk/CrossDesk）：中继独立端口

在 `192.168.1.100` 的 nginx 加 stream 转发（或直接在路由器做端口映射）：

```nginx
stream {
    server {
        listen 19090;
        proxy_pass 192.168.1.238:19090;
        proxy_timeout 1h;
    }
}
```

然后把这个机器的 **19090** 对外映射（路由器/防火墙）。

客户端服务器地址改成 `sglink.jdouzi.net:19090`：
- Android：远程页 → ＋ → 连接远程设备 → 输入设备代码后，服务器地址填 `sglink.jdouzi.net:19090`
- 桌面：目前默认 443，需要时可临时改成 `:19090`（我会在下一版加「服务器地址」设置项）

验证：

```bash
printf 'SGLINK-SIGNAL TAKE t b\n' | nc -q1 sglink.jdouzi.net 19090
```

---

## 为什么推荐方案 B（参考实现做法）

- **RustDesk**：hbbs 信令 21116（TCP+UDP）、hbbr 中继 **21117** —— 两个独立端口
- **CrossDesk**：443 信令 + TURN 3478/中继段 —— 同样是独立端口
- 两者都**从不把中继塞进 443 分流**

我们照做：中继就开一个独立端口（19090），nginx 只需简单的 stream 转发，不需要 `ssl_preread` 猜测协议。
详见 `docs/ai/参考-服务端端口与中继设计.md`。

---

## 注意

1. **中继是明文 TCP**，没有 TLS。方案 A 中它走 443 但**不加密**（因为不分流时 nginx 只做 TCP 转发）。
   若要求加密，需要客户端支持 TLS 中继（尚未实现）。
2. **信令 9090 自带 TLS**，必须走 TLS（`https://192.168.1.238:9090/stats` 可验证）。
3. 两个服务共用 443 时，靠 `ssl_preread` 看首字节区分：TLS 客户端会先发 0x16，中继客户端先发
   `SGLINK-` 开头的明文头。
