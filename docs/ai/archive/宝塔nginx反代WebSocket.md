# 宝塔面板 nginx 反代 SgLink 信令（含 WebSocket）

> 适用：你用宝塔（D:/BtSoft）建站点 `sglink.sg.com`，监听 9090/80，想反代到源站 `https://<源站IP>:9090`（信令服务，TLS-only）。

## 宝塔的坑（你的配置为什么不行）

宝塔会把站点切成多个 include 文件：

| include | 作用 | 对反代的影响 |
|---|---|---|
| `include proxy/sglink.sg.com/*.conf;` | **反向代理配置**（宝塔「反向代理」功能生成） | 反代只在这个文件里，**改主配置没用** |
| `include php/00.conf;` | PHP 处理 | 与信令无关，但 `location ~ \.php$` 可能抢占路径 |
| `include static_cache/...` | 静态缓存 | 可能对 `/` 命中缓存，需排除 |
| `include rewrite/...` | 伪静态 | 可能改写路径 |

你贴的主配置里 **没有** `location /`、也没有 `Upgrade` 头，所以 `/` 的 WebSocket 请求根本没被代理 → 返回源站/面板的 404。

## 正确做法（两步）

### 第 1 步：主配置里删掉冲突项

宝塔 → 网站 → `sglink.sg.com` → 设置 → **配置文件**，把这两行注释掉（用 `#`）：

```nginx
# include php/00.conf;              # 信令服务不是 PHP，去掉避免抢占
# include static_cache/sglink.sg.com/*.conf;   # 避免 / 被静态缓存
```

> `include proxy/sglink.sg.com/*.conf;` 保留，第 2 步写它。

### 第 2 步：写反代文件（关键）

编辑（没有就新建）：

```
D:/BtSoft/nginx/conf/vhost/extension/sglink.sg.com/000-sglink-signal.conf
```

内容：

```nginx
# SgLink 信令反代：路径 /（WebSocket）+ /stats + /admin + /api
location / {
    # 源站是 TLS-only 的 9090（自签证书 → 关闭校验）
    proxy_pass https://源站IP:9090;
    proxy_ssl_verify off;
    proxy_ssl_server_name on;

    proxy_http_version 1.1;                    # ★ WebSocket 必需
    proxy_set_header Upgrade $http_upgrade;    # ★
    proxy_set_header Connection $connection_upgrade;  # ★ 见下方 map
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    proxy_read_timeout 3600s;   # 长连接别断
    proxy_send_timeout 3600s;
    proxy_buffering off;
    proxy_cache off;            # /stats /admin 必须实时
}

# WebSocket 连接头（宝塔默认没有这个 map，写上更稳）
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

> `map` 若报「duplicate map」说明已有同名变量，删掉你自己的 `map` 块，直接用 `$connection_upgrade` 或改成 `proxy_set_header Connection "upgrade";`（简单粗暴但会强制所有请求 upgrade）。

### 第 3 步：重载

宝塔面板 → 软件商店 → Nginx → **重载配置**（或命令行 `nginx -t && nginx -s reload`，Windows：在 nginx 目录执行 `nginx.exe -t` 后 `nginx.exe -s reload`）。

## 自检（必须看到 101）

```bash
# 1) 普通接口
curl -k https://sglink.sg.com/stats          # 期望 200 JSON
curl -k https://sglink.sg.com/admin -o /dev/null -w '%{http_code}\n'   # 期望 200

# 2) WebSocket 升级（关键）
KEY=$(openssl rand -base64 16)
curl -s -i -N --http1.1 \
  -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: $KEY" \
  https://sglink.sg.com/
# 期望：HTTP/1.1 101 Switching Protocols
# 若还是 404：说明 include 顺序里别的 location 抢了 / （多半是 php 或 rewrite），
#             或者你的 proxy include 文件没被加载（路径/文件名不对）
```

## 客户端配置

```ini
# %APPDATA%\SgLink\config.ini
[settings]
signal_server_host = sglink.sg.com
signal_server_port = 443        # 若站点有 SSL；只用 80 则填 80（但客户端强制 wss，必须 HTTPS）
enable_self_hosted = 1
```

> **注意**：客户端信令固定 `wss://`，所以站点必须有 **SSL（443）**。宝塔里给 `sglink.sg.com` 申请 Let's Encrypt 证书即可，不需要碰 9090 的自签证书。

## 报错 `duplicate location "/"` 怎么改

原因：宝塔「反向代理」功能已经在 `proxy/sglink.sg.com/default.conf` 里写了一个 `location /`，
你新加的文件里又有 `location /` → nginx 不允许同一 server 出现两个相同 location。

### 正确做法：**改宝塔生成的那个文件，不要新建**

```
D:/BtSoft/nginx/conf/proxy/sglink.sg.com/default.conf
```

把它整份替换成：

```nginx
location / {
    proxy_pass https://源站IP:9090;
    proxy_ssl_verify off;
    proxy_ssl_server_name on;

    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
    proxy_buffering off;
    proxy_cache off;
    proxy_set_header Accept-Encoding "";
}
```

> 注意 `proxy_set_header Connection "";`：清空 nginx 默认的 `close`，
> WebSocket 升级时 curl/客户端会带 `Connection: Upgrade`，靠上面那行 `Upgrade` 头透传即可。
> 若仍握手失败，改成 `proxy_set_header Connection "upgrade";`。

### 或者：删掉宝塔的反代，用你新建的文件
宝塔 → 网站 → 反向代理 → 删除现有代理（会移除 `proxy/sglink.sg.com/*.conf`），
再用 `extension/sglink.sg.com/000-sglink-signal.conf`（文件名 000 保证先加载）。

### 校验顺序
```bash
D:/BtSoft/nginx/nginx.exe -t        # 必须 configuration file test is successful
D:/BtSoft/nginx/nginx.exe -s reload
```

## 宝塔「反向代理」生成版的问题与最小改动

宝塔生成的 `proxy/sglink.sg.com/default.conf` 默认长这样：

```nginx
location ^~ / {
    expires 12h;                       # ← 对动态接口也加了过期
    ...
    proxy_pass https://192.168.1.238:9090/;
    proxy_set_header Host $http_host;
    ...
    add_header Cache-Control no-cache;
}
```

**它缺三样东西，所以 WebSocket 升不上去：**

| 缺失 | 后果 |
|---|---|
| `proxy_http_version 1.1` | 默认 HTTP/1.0，`Upgrade` 头被丢弃 → 永远 404/400 |
| `proxy_set_header Upgrade $http_upgrade` | 不转发 WebSocket 升级请求 |
| `proxy_set_header Connection "upgrade"` | 同上 |
| `proxy_ssl_verify off`（源站自签） | 可能 502 `upstream SSL certificate verify error` |

另外 `location ^~ /` 是合法写法，不用改成 `location /`。

### 最小改动版（直接替换文件内容）

```nginx
location ^~ / {
    proxy_pass https://192.168.1.238:9090;

    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $http_host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    proxy_ssl_verify off;
    proxy_ssl_server_name on;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
    proxy_buffering off;
    proxy_cache off;
    add_header Cache-Control no-cache always;
}
```
> 去掉了 `expires 12h` 与那串 `if ($request_uri ~* ...)`（信令全动态，不需要），
> `sub_filter_once off` 也可删（没有 sub_filter 规则时无意义）。

## 判定「请求到了源站但 Upgrade 被丢」的证据

直连源站（审计用）：
```bash
# 普通 GET / → 404 且带 CORS 头、body {"error":"not_found"}（21 字节）
curl -k -I https://127.0.0.1:9090/

# 带 Upgrade 头 → 101 Switching Protocols
KEY=$(openssl rand -base64 16)
curl -sk -i -N --http1.1 -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: $KEY" https://127.0.0.1:9090/
```

经 nginx：
```bash
KEY=$(openssl rand -base64 16)
curl -s -i -N --http1.1 -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: $KEY" http://nginx:9090/
```
- 若返回 **与源站「普通 GET /」完全一样的 404**（同 body、同 CORS 头）→ 请求确实到了源站，只是 **Upgrade 头被 nginx 丢掉**
- 若返回 nginx 自己的 404 页面 → 请求根本没转发（location 不匹配）

## 确认 nginx 实际加载了什么配置（关键）

改完必须确认**运行中的**配置包含 Upgrade：

```bash
# Windows：在 nginx 目录下
D:\BtSoft\nginx\nginx.exe -T > nginx_dump.txt
findstr /n "Upgrade" nginx_dump.txt
findstr /n "location ^~ /" nginx_dump.txt
```
- 没有 `Upgrade` 行 → 改的文件没被 include，或改错了文件
- 有多个 `location ^~ /` → 只有一个生效，检查哪个 include 先加载

宝塔常见情况：反代配置在 `conf/proxy/<站点>/default.conf`，但该路径由面板生成；
若你同时手工建了 `extension/<站点>/*.conf`，会出现重复 location 报错或前者覆盖。

## `expires 12h` 要不要留？（不影响 WebSocket，但污染接口缓存）

宝塔生成的 `location ^~ /` 里带 `expires 12h`，实测它会给**所有**响应加：

```
Cache-Control: max-age=43200
Expires: <12h 后>
```

包括 `/stats` 和 `/admin` —— 这会导致：
- `/stats` 数据被浏览器/CDN 缓存 12 小时（看起来「在线设备数不更新」）
- `/admin` 页面可能拿到旧 HTML（升级后台后看不到新功能）

**建议删掉**，信令服务全是动态内容。`if ($request_uri ~* "(php|jsp|cgi|asp|aspx)")` 这段也可以删（本站没有 PHP，纯属宝塔模板残留）。

精简后的最终版：

```nginx
location ^~ / {
    proxy_pass https://192.168.1.238:9090;
    proxy_ssl_verify off;
    proxy_ssl_server_name on;

    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $http_host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
    proxy_buffering off;
    proxy_cache off;
    add_header Cache-Control "no-store" always;
}
```

> 保留 `expires 12h` 也能用（WebSocket 已验证 101），只是接口数据会滞后；是否精简由你决定。

## 常见错误对照

| 现象 | 原因 |
|---|---|
| `/` 返回 404 | 没有 `location /` 或 include 未被加载 |
| `/` 返回 502 | `proxy_pass` 写成了 `http://`（源站只认 https） |
| 101 握手后立刻断开 | 缺 `proxy_http_version 1.1` 或 `Connection` 头 |
| `/stats` 数据不更新 | `proxy_cache` / static_cache 命中缓存，需 `proxy_cache off` |
| `/admin` 登录后立即失效 | 没走 HTTPS（Secure Cookie 被丢弃）或 Host 头被改 |
