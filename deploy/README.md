# SgLink 服务器部署（信令 + 跨网中继）

SgLink 的服务器承担两件事：

1. **信令服务**（`services/server`，C++，HTTPS/WSS，默认 9090 / 宝塔反代 443）
2. **跨网中继**（`crates/sglink-relay`，Rust，默认 19090）—— 用于「不在同一局域网」时的远程与互联串流

用户侧只需要理解两种方式：**局域网直连** 与 **经服务器（跨网）**。

## 1. 编译

```bash
cargo build --release -p sglink-relay
sudo mkdir -p /opt/sglink
sudo cp target/release/sglink-relay /opt/sglink/
```

## 2. 安装为服务

```bash
sudo cp deploy/sglink-relay.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now sglink-relay
sudo systemctl status sglink-relay --no-pager
```

## 3. 放行端口

```bash
# 直连方式（明文 TCP）
sudo ufw allow 19090/tcp
```

## 4. 推荐：加 TLS（Nginx stream）

公网明文会让房间号与内容可被嗅探。推荐用 Nginx 的 `stream` 模块做 TLS 终结：

```nginx
stream {
  upstream sglink_relay { server 127.0.0.1:19090; }
  server {
    listen 19091 ssl;
    ssl_certificate     /etc/nginx/certs/sglink.jdouzi.net_bundle.crt;
    ssl_certificate_key /etc/nginx/certs/sglink.jdouzi.net.key;
    proxy_pass sglink_relay;
    proxy_timeout 1h;
  }
}
```

> 客户端目前使用明文 TCP；启用 TLS 后需要在客户端切换为 TLS 连接（待实现，见 CHANGELOG 待办）。

## 5. 客户端填法

| 端 | 操作 |
|---|---|
| 桌面 | 远程页 → 「服务器」→ 自动显示本机 **6 位连接码** |
| 手机 | 远程页 → 服务器地址 `sglink.jdouzi.net:19090` + 连接码 → 「经服务器连接」 |
| 互联 | 同理：局域网连不上时走服务器（同一通道） |

## 6. 状态检查

```bash
# 中继是否在跑
ss -ltnp | grep 19090
# 日志
journalctl -u sglink-relay -f
```
