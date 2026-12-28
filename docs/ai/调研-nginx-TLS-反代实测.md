# 调研 · nginx TLS 终结反代实测（WP7x / task-50）

> 目的：在本机用**真实 nginx**（Docker `nginx:alpine`）做 **TLS 终结反代**，实测
> `wss://` 信令（`/ws`）+ `wss://` 自研 TCP 中继（`/relay`，L3）+ `https://` API
> （`/api/relay-token`、`/api/turn-credentials`、`/health`）与 web-v7 页面（9589）
> 的完整链路。此前只验证过 rcgen 自签 CA + tokio-rustls 字节代理（`tests/tls_e2e.rs`）。
>
> 复跑：`scripts/interop-nginx-tls/run.sh all`（约 40 s；清理见文末）。

## 0. 结论（先说结果）

| 项 | 结果 | 证据 |
|---|---|---|
| nginx TLS 终结（`nginx -t` + 证书校验） | ✅ | `nginx: the configuration file /etc/nginx/nginx.conf syntax is ok / test is successful`；`server.crt: OK`（CN=SgLink Test CA 签发，SAN `DNS:localhost, IP:127.0.0.1`） |
| `https://127.0.0.1:9443/health`（curl 校验证书） | ✅ | `SSL certificate verify ok`，`Server: nginx/1.31.11`，`HTTP/1.1 200 OK`；日志 `status=200` |
| **A. Rust `FlowClient` over nginx** | ✅ | 见 §3：`alice`/`bob` 在 `wss://127.0.0.1:9443` 注册 + lookup，`connect_peer` 落到 **L3 `TcpRelay`**，经 nginx 的 `wss /relay` 文本/二进制双向收发；`POST https://…/api/turn-credentials → 200`（HMAC 凭据 28 字节 password，`username=1798256268:sglink-…`）；`/api/relay-token → 200`；错误 CA 被拒绝（`UnknownIssuer`，TLS 校验未关闭） |
| **B. Chrome over nginx** | ✅ | 见 §4：`https://127.0.0.1:9444/app?server=https://127.0.0.1:9443&l3=1` 由 nginx 8443→9589 提供；页面通过 `wss://127.0.0.1:9443/ws` 注册、`POST https://127.0.0.1:9443/api/relay-token`、`wss://127.0.0.1:9443/relay?token=…` 与 `web_host_stream --l3-only`（同样经 nginx，`SGLINK_TLS_EXTRA_CA`）配对；host `ACCEPTED … level=TcpRelay`；WebCodecs 解码并绘制（截图时 `已解码 6 帧`）；host `frames_sent=30 frames_skipped=0`；CDP 驱动 15/15 项 PASS，无页面异常 |
| 截图 | ✅ | [`docs/design/live/70-nginx-tls-web.png`](../design/live/70-nginx-tls-web.png)（1440×1500，连接状态「已连接 RUSTHOST1 · L3 TCP 中继」，左上「已连接 · L3 中继」，画面为视频测试图） |
| 清理 | ✅ | `listeners-after.txt`：`port 9443/9444/9585/9588/9589: free`，`RESULT: all test ports free`；容器 `sglink-nginx-tls` 已删，无残留进程 |

**已知限制 / 未验证**：

- 测试用**自签 CA + `--ignore-certificate-errors`**（仅本地实测）；生产需真实证书链，Chrome 端无需忽略证书错误。未导入系统 Keychain（按 AGENTS.md 未做系统级证书信任变更）。
- 仅本机回环（Docker Desktop for macOS + `host.docker.internal`）；未公网/跨主机/真实域名验证，未覆盖 TLS 1.0/1.1（nginx 只开 1.2/1.3）。
- 只覆盖 Chrome 桌面版 150（headless=new）；Android WebView、Safari 未测。
- `/relay` 单帧 ≤ 64 MiB（服务端上限，nginx 未额外放宽 `client_body_buffer_size` 等；实测 4.9 KB H.264 载荷通过）。
- 页面中「WebRTC L2」经 nginx 的 wss 信令未在本次强制走 L3 的场景下覆盖（此前 `tests/l3-relay-cdp.mjs` 覆盖明文）；`?server=https://…` 时页面强制 L3（`l3=1`）。
- `sglink-server` 仍为明文监听 127.0.0.1（nginx 终结 TLS 后转发）；生产需保证 9585/9588/9589 不对外暴露。
- Chrome 端未测「不忽略证书但导入 CA」路径；Rust 端通过 `SGLINK_TLS_EXTRA_CA`（`SignalClient::connect` 使用环境 CA）与 `FlowConfig::with_tls_extra_ca`（`Endpoint::connect` 信令 + `RelayClient` 中继/token）两种途径验证。

## 1. 环境

| 组件 | 版本 |
|---|---|
| 宿主 | macOS（Docker Desktop 28.1.1，linuxkit 内核 6.10.14） |
| nginx | `nginx:alpine`（image `1ee6c31b8203…`），`Server: nginx/1.31.11`，容器内 `nginx -t` |
| sglink-server | 工作区 `target/debug/sglink-server`（`--role all`，`0.1.0`，`127.0.0.1:9585/9588/9589`，`--db /tmp/sglink-nginx-e2e.db`） |
| 客户端 A | `target/debug/examples/nginx_tls_e2e`（`packages/core/sglink-flow/examples/nginx_tls_e2e.rs`） |
| 客户端 B | Google Chrome `150.0.7871.125` headless=new，Node `v24.23.0`（驱动 `scripts/interop-nginx-tls/chrome_cdp.mjs`） |
| Host B | `target/debug/examples/web_host_stream --l3-only --server wss://127.0.0.1:9443` |
| TLS 库 | Rust：`rustls`（系统 roots + 额外 CA，`SGLINK_TLS_EXTRA_CA` / `with_tls_extra_ca`）；Chrome：`--ignore-certificate-errors` |

端口选择：宿主 443 被 Docker 的 dpanel 容器占（`0.0.0.0:443`），9443/9444 空闲，故用
`127.0.0.1:9443 → 容器 443`（API/WS/relay）与 `127.0.0.1:9444 → 容器 8443`（页面）。

## 2. 证书与 nginx 配置

`run.sh` 用 openssl 生成（每次全新目录）：

```bash
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 30 -keyout ca.key -out ca.crt -subj "/CN=SgLink Test CA"
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj "/CN=sglink-nginx-test"
# server.ext: basicConstraints=CA:FALSE; keyUsage=digitalSignature,keyEncipherment;
#             extendedKeyUsage=serverAuth; subjectAltName=DNS:localhost,IP:127.0.0.1
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 30 -sha256 -extfile server.ext -out server.crt
openssl req -x509 ... -subj "/CN=Unrelated Wrong Root" ... -out wrong.crt   # 负向对照
```

实测：`openssl verify -CAfile ca.crt server.crt → OK`；`subject=CN=sglink-nginx-test`，
`issuer=CN=SgLink Test CA`，SAN `DNS:localhost, IP Address:127.0.0.1`。

nginx 配置（生产模板 [`deploy/nginx-sglink-tls.conf`](../../deploy/nginx-sglink-tls.conf)，
容器实测版由 `run.sh` 生成到 `/tmp/sglink-nginx-tls/nginx/sglink-nginx-tls.conf`，仅把
`127.0.0.1` 换成 `host.docker.internal`）。要点：

- `map $http_upgrade $connection_upgrade { default upgrade; '' close; }`
- 443（API/WS/relay）与 8443（页面）两个 `server { listen … ssl; ssl_certificate …; ssl_certificate_key …; ssl_protocols TLSv1.2 TLSv1.3; }`
- `location /ws` 与 `location /relay`：`proxy_pass http://…:9585; proxy_http_version 1.1;`
  `proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection $connection_upgrade;`
  `proxy_read_timeout 1h; proxy_send_timeout 1h; proxy_buffering off;`（/relay 另加 `proxy_request_buffering off`）
- `location /api/`（保留路径，`POST /api/relay-token`、`/api/turn-credentials`、`/api/auth/*`、`/api/devices*`）
  与 `location = /health` → 9585；其余 `location / { return 404; }`
- 8443：`proxy_pass http://…:9589`（页面静态资源）
- 页面 URL：`https://127.0.0.1:9444/app?server=https://127.0.0.1:9443&l3=1`
  （`?server=` **要带 `https://`**，否则页面按 `http://` 推导——`apps/web-v7/app.js::detectEndpoints`；
  页面为 `https:` 时自动用 `https://` API + `wss://` WS，STUN 仍固定 `stun:<host>:9585`，本测试强制 L3 不走 STUN）

`nginx -t` 输出（容器内）：

```text
nginx: the configuration file /etc/nginx/nginx.conf syntax is ok
nginx: configuration file /etc/nginx/nginx.conf test is successful
```

> 踩坑：自定义 `log_format` 必须写在 `access_log ... interop;` 之前，否则 `nginx -t`
> 报 `unknown log format "interop"`（已在脚本中修正）。

## 3. 实测 A：Rust `FlowClient` over nginx

命令（`run.sh rust` / `all` 自动执行；手动同样可复跑，需先 `KEEP=1 run.sh setup`）：

```bash
SGLINK_TLS_EXTRA_CA=/tmp/sglink-nginx-tls/certs/ca.crt \
SGLINK_E2E_WRONG_CA=/tmp/sglink-nginx-tls/certs/wrong.crt \
  target/debug/examples/nginx_tls_e2e \
    --endpoint wss://127.0.0.1:9443 --ca /tmp/sglink-nginx-tls/certs/ca.crt \
    --timeout 20 --turn-secret-expected
```

关键日志（`/tmp/sglink-nginx-tls/rust-nginx-tls.log`，已隐藏凭据）：

```text
[nginx-tls-e2e] endpoint=wss://127.0.0.1:9443 authority=127.0.0.1:9443 ca=/tmp/sglink-nginx-tls/certs/ca.crt (env SGLINK_TLS_EXTRA_CA=Some("/tmp/sglink-nginx-tls/certs/ca.crt"))
[nginx-tls-e2e] https GET /health -> 200 {"ok":true,"online_devices":0,"role":"all","service":"sglink-server",...}
[nginx-tls-e2e] https POST /api/turn-credentials -> 200 {"expires_at":1798256268,"ok":true,"password":"<redacted>","ttl":600,"urls":["turn:127.0.0.1:9585?transport=udp"],"username":"1798256268:sglin…
[nginx-tls-e2e] FlowConfig: force=L3 TcpRelay; L2/L4 disabled; extra CA=/tmp/sglink-nginx-tls/certs/ca.crt
[nginx-tls-e2e] registered alice+bob over wss endpoint (alice.server=wss://127.0.0.1:9443, bob.server=wss://127.0.0.1:9443)
[nginx-tls-e2e] wss signal lookup bob: online=true connections=1
[nginx-tls-e2e] SignalClient::connect via env CA ok: endpoint=wss://127.0.0.1:9443 is_tls=true
[nginx-tls-e2e] alice: level=TcpRelay transport_label="TCP 中继" is_relay=true final_level=Some(TcpRelay) attempts=1 elapsed_ms=2181 report={"attempts":[{"level":"tcp_relay","outcome":"succeeded","elapsed_ms":2181}],"final_level":"tcp_relay","elapsed_ms":2181}
[nginx-tls-e2e] bob: level=TcpRelay transport_label="TCP 中继" is_relay=true final_level=Some(TcpRelay) attempts=1 elapsed_ms=2185 report={"attempts":[{"level":"tcp_relay","outcome":"succeeded","elapsed_ms":2185}],"final_level":"tcp_relay","elapsed_ms":2185}
[nginx-tls-e2e] both peers paired through wss://127.0.0.1:9443/relay (L3 TcpRelay)
[nginx-tls-e2e] alice -> bob text ok
[nginx-tls-e2e] bob -> alice text ok
[nginx-tls-e2e] binary both ways ok
[nginx-tls-e2e] negative control: wrong CA rejected for POST /api/relay-token: TLS error: TLS handshake with 127.0.0.1:9443 failed: invalid peer certificate: UnknownIssuer
[nginx-tls-e2e] negative control: wrong CA rejected for HTTPS /health: TLS connect 127.0.0.1:9443: TLS handshake with 127.0.0.1:9443 failed: invalid peer certificate: UnknownIssuer
RESULT mode=NGINX-TLS ok=true endpoint=wss://127.0.0.1:9443 https://127.0.0.1:9443 level=TcpRelay text_roundtrip=true binary_roundtrip=true
[interop-nginx] rust exit=0
```

说明：

- 两个 peer 均用 `Endpoint::new("wss://127.0.0.1:9443", …)` + `FlowConfig`
  （`connect_config`: `disable(P2p)`、`disable(Turn)`、`force(TcpRelay)`、`with_timeout(TcpRelay, 20s)`；
  `with_tls_extra_ca(ca.crt)`）。alice/bob 各自 `connect_peer` 并发 → 字典序选举 offerer →
  `POST https://…/api/relay-token` 取 token → wss `/ws` 发 `relay_token` → 双方连
  `wss://…/relay?token=…` → 文本 + 二进制（`[0,1,2,255]`/`[9,8,7]`）双向收发。
- 负向对照：把额外 CA 换成无关自签证书（`wrong.crt`），`POST /api/relay-token`（走
  `sglink_link::RelayClient` + rustls）和 `GET /health`（`tls::connect_stream`）均在 TLS
  握手失败 `UnknownIssuer`——说明验证未被绕过，也说明 nginx 日志里这些请求被 TLS 层挡掉。
- `SGLINK_TLS_EXTRA_CA` 路径：示例里另用 `SignalClient::connect(wss://…)`（只靠环境变量 CA，
  不带 `with_tls_extra_ca`）确认 `SGLINK_TLS_EXTRA_CA` 生效且 endpoint 归一化为 `wss://…`。

nginx 访问日志（`/tmp/sglink-nginx-tls/nginx-access.log`，告警：`$request` 含 `/relay?token=`，
文档已打码；生产请勿把带 query 的访问日志外传）摘录：

```text
172.17.0.1 - 2026-12-26T03:27:51+00:00 https 443 GET "GET /ws HTTP/1.1" status=101 body_bytes=0 rt=0.007 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:27:51+00:00 https 443 POST "POST /api/relay-token HTTP/1.1" status=200 body_bytes=179 rt=0.010 upgrade=- conn=close
172.17.0.1 - 2026-12-26T03:27:54+00:00 https 443 GET "GET /ws HTTP/1.1" status=101 body_bytes=271 rt=5.231 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:27:54+00:00 https 443 GET "GET /relay?token=<redacted> HTTP/1.1" status=101 body_bytes=27 rt=1.394 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:27:54+00:00 https 443 GET "GET /ws HTTP/1.1" status=101 body_bytes=387 rt=4.242 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:27:54+00:00 https 443 GET "GET /relay?token=<redacted> HTTP/1.1" status=101 body_bytes=26 rt=1.399 upgrade=websocket conn=Upgrade
```

→ `/ws` 与 `/relay` 都是 `101 Switching Protocols` + `upgrade=websocket`，由 nginx
（`Server: nginx/1.31.11`）终结 TLS 后转发到宿主 `sglink-server`。

## 4. 实测 B：Chrome headless over nginx（web-v7 页面）

驱动：`scripts/interop-nginx-tls/chrome_cdp.mjs`（自包含 CDP 客户端，不改 `apps/web-v7` 源码）：

1. 推 `web_host_stream`：`--server wss://127.0.0.1:9443 --device-id RUSTHOST1 --l3-only --width 320 --height 240 --fps 10 --frames 30`，
   环境 `SGLINK_TLS_EXTRA_CA=/tmp/sglink-nginx-tls/certs/ca.crt` → host 先打印
   `READY … l2=false l3=true`（已通过 nginx `wss /ws` 注册）。
2. 起 Chrome：`--headless=new --remote-debugging-port=9363 --ignore-certificate-errors https://127.0.0.1:9444/app?server=https%3A%2F%2F127.0.0.1%3A9443&l3=1`。
3. CDP 断言页面：`location.protocol=https:`、`window.isSecureContext=true`、`#endpoint-api=https://127.0.0.1:9443`、
   `#endpoint-ws=wss://127.0.0.1:9443/ws`；填 `device-id=CTRLWEB01`（点「应用并上线」）+ `peer-id=RUSTHOST1`，
   `?l3=1` 自动勾选「强制走 TCP 中继」，点 `#btn-connect`。
4. 页面走 L3：`POST https://127.0.0.1:9443/api/relay-token`（200）→ `wss /ws` 发 `relay_token` 给 RUSTHOST1 →
   页面与 host 各自连 `wss://127.0.0.1:9443/relay?token=…`（nginx 日志两条 101）→ 配对 → host 发
   H.264 Annex-B（WebCodecs 页内 `VideoDecoder` `avc1.640c14` 解码绘制）→ host 打印 `ACCEPTED … level=TcpRelay`
   与 `SUMMARY … frames_sent=30 frames_skipped=0 payload_bytes_sent=4950`。

CDP 驱动结果（`/tmp/sglink-nginx-tls/chrome-cdp.log`，**15/15 PASS**）：

```text
PASS page served over https by nginx — {"protocol":"https:","secure":true}
PASS page derived https API from ?server= — https://127.0.0.1:9443
PASS page derived wss /ws endpoint — wss://127.0.0.1:9443/ws
PASS Rust web_host_stream registered over wss through nginx — [web_host_stream] READY peer_id=<browser> role=answerer l2=false l3=true
PASS Rust host accepted browser via TcpRelay (wss /relay through nginx) — [web_host_stream] ACCEPTED peer_id=CTRLWEB01 level=TcpRelay transport=TCP 中继
PASS screenshot taken while connection live and video decoded — {"conn":"已连接 RUSTHOST1","stats":"已解码 6 帧 · 6.0 fps · 320×240 · avc1.640c14","hidden":false}
PASS browser WebCodecs painted remote H.264 frames — {"stats":"已解码 1 帧 · 1.0 fps · 320×240 · avc1.640c14","hidden":false,"painted":768}
PASS host SUMMARY shows frames sent — … frames_sent=30 frames_skipped=0 keyframes_sent=1 payload_bytes_sent=4950 input_events=0 …
PASS page connection status reflects connected over relay — 已连接 RUSTHOST1
PASS page fetched https API through nginx — https://127.0.0.1:9443/api/relay-token
PASS nginx access log: wss /ws upgraded (status=101, upgrade=websocket) — … https 443 GET "GET /ws HTTP/1.1" status=101 … upgrade=websocket conn=Upgrade
PASS nginx access log: wss /relay upgraded (status=101, upgrade=websocket) — … https 443 GET "GET /relay?token=<redacted> HTTP/1.1" status=101 … upgrade=websocket conn=Upgrade
PASS page log names wss:// /ws and /relay endpoints — wss://127.0.0.1:9443/relay?token=<redacted>
PASS browser accepts wss:// nginx endpoint (page-derived URL string) — wss://127.0.0.1:9443/ws
PASS no page exceptions — []
```

nginx 访问日志（Chrome 回合）：

```text
172.17.0.1 - 2026-12-26T03:27:56+00:00 https 8443 GET "GET /app?server=https%3A%2F%2F127.0.0.1%3A9443&l3=1 HTTP/1.1" status=200 body_bytes=15192 rt=0.013 upgrade=- conn=keep-alive
172.17.0.1 - 2026-12-26T03:27:57+00:00 https 443 OPTIONS "OPTIONS /api/relay-token HTTP/1.1" status=204 body_bytes=0 rt=0.005 upgrade=- conn=keep-alive
172.17.0.1 - 2026-12-26T03:27:57+00:00 https 443 POST "POST /api/relay-token HTTP/1.1" status=200 body_bytes=183 rt=0.005 upgrade=- conn=keep-alive
172.17.0.1 - 2026-12-26T03:28:04+00:00 https 443 GET "GET /relay?token=<redacted> HTTP/1.1" status=101 body_bytes=0 rt=6.716 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:28:04+00:00 https 443 GET "GET /relay?token=<redacted> HTTP/1.1" status=101 body_bytes=7080 rt=7.441 upgrade=websocket conn=Upgrade
172.17.0.1 - 2026-12-26T03:28:04+00:00 https 443 GET "GET /ws HTTP/1.1" status=101 body_bytes=331 rt=8.507 upgrade=websocket conn=Upgrade
```

截图由 CDP `Page.captureScreenshot` 在**连接现场**（`已连接 RUSTHOST1`、`已解码 6 帧`）抓取，存到
[`docs/design/live/70-nginx-tls-web.png`](../design/live/70-nginx-tls-web.png)（同时保留
`/tmp/sglink-nginx-tls/chrome-final.png` 与 `chrome-result.json`）。

> 截图说明：页面右上角徽标「信令已连接」「已连接 · L3 中继」；连接目标卡片显示
> 「已连接 RUSTHOST1 · L3 TCP 中继（WebSocket）· 本机发起（relay_token → /relay 配对）」；
> 会话卡片显示 `L3 /relay 已连接`、远端画面 `已解码 4 帧 · 4.0 fps · 320×240 · avc1.640c14`
> 与测试图（逐帧数随截图时刻略变；CDP「screenshot taken」断言在截图时读到 `已解码 6 帧 · 6.0 fps`，
> 而 `painted remote` 断言是首帧解码后的 `已解码 1 帧`；两次 `run.sh all` 重跑结果一致 15/15 PASS）。

## 5. 复跑与清理

```bash
# 全部（Rust A + Chrome B；自动生成证书/配置、起宿主 sglink-server、nginx -t、端口探测、清理）
scripts/interop-nginx-tls/run.sh all
# 只做 Rust A（或 setup 后手动跑）
scripts/interop-nginx-tls/run.sh rust
KEEP=1 scripts/interop-nginx-tls/run.sh setup   # 留着给手动/Chrome 调试
scripts/interop-nginx-tls/stop.sh                # 停 KEEP=1 留下的容器/进程

# 只做 B（需先 KEEP=1 run.sh setup，再手动）
cd "$REPO" && SGLINK_NGINX_DIR=/tmp/sglink-nginx-tls TLS_PORT=9443 WEB_TLS_PORT=9444 \
  node scripts/interop-nginx-tls/chrome_cdp.mjs
```

- 证据目录：`/tmp/sglink-nginx-tls/`（`cert-*.txt`、`nginx/` 配置、`nginx-test.log`、
  `nginx-access.log`、`rust-nginx-tls.log`、`chrome-cdp.log`、`chrome-result.json`、
  `host.log`、`listeners-after.txt`、`certs/`）。
- 清理：结束（含失败）时 `trap` 删除容器 `sglink-nginx-tls`、按 pid 文件停宿主
  `sglink-server`、删 DB/密钥/其生成的 TURN secret；`listeners-after.txt` 记录 9443/9444/9585/9588/9589
  全部 `free`。
- 不动现有服务：`turnserver`(3480)、`sglink_relay`、`dpanel`(443) 等容器/进程一律不碰；
  `preflight` 先探测端口占用，发现被占即拒绝运行。
- 已知前置：`Cargo.toml` 中 `nginx_tls_e2e` 示例由 `run.sh` 在需要时 `cargo build -p sglink-flow --example nginx_tls_e2e`
  自动编译；`web_host_stream` 需预先有二进制（工作区此前已构建）。
- `run.sh` 会自动把 `chrome-final.png` 拷到本仓库 `docs/design/live/70-nginx-tls-web.png`（仅当 B 成功）。

## 6. 产出文件

| 文件 | 说明 |
|---|---|
| [`scripts/interop-nginx-tls/run.sh`](../../scripts/interop-nginx-tls/run.sh) | 起 nginx 容器 + 宿主 server，跑 A/B，自动清理；日志到 `/tmp/sglink-nginx-tls` |
| [`scripts/interop-nginx-tls/stop.sh`](../../scripts/interop-nginx-tls/stop.sh) | 停 `KEEP=1` 留下的容器/进程（只动自己的） |
| [`scripts/interop-nginx-tls/chrome_cdp.mjs`](../../scripts/interop-nginx-tls/chrome_cdp.mjs) | Chrome 驱动与 15 项断言 |
| [`scripts/interop-nginx-tls/README.md`](../../scripts/interop-nginx-tls/README.md) | 用法与拓扑 |
| [`deploy/nginx-sglink-tls.conf`](../../deploy/nginx-sglink-tls.conf) | 生产 TLS 反代模板（443 API/WS/relay、8443 页面） |
| [`packages/core/sglink-flow/examples/nginx_tls_e2e.rs`](../../packages/core/sglink-flow/examples/nginx_tls_e2e.rs) | 实测 A 的 Rust 示例（`FlowClient` wss + https） |
| [`docs/design/live/70-nginx-tls-web.png`](../design/live/70-nginx-tls-web.png) | Chrome 实测截图 |

## 7. 遗留（建议后续）

1. 公网/真实域名 + 受信 CA 的端到端验证（本次仅本机自签 CA；Chrome 用 `--ignore-certificate-errors`）。
2. 生产 nginx 建议：`/relay?token=` 不应进 access log 明文（本次模板未过滤 query；可加
   `access_log ... if=$not_relay;` 或 `/relay` 单独日志），并加 HSTS/限速。
3. L2 WebRTC（SDP/ICE）经 nginx wss 信令的实测（本次强制 L3；`tests/l3-relay-cdp.mjs` 的明文用例已覆盖 L3，L2 经 TLS 未测）。
4. `apps/web-v7/README.md` §「TLS」仍写「尚未实测」——本轮结论已在本文件；README 归属其它写作范围，未改。
