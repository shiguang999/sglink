# scripts/interop-nginx-tls — 真实 nginx TLS 终结反代实测（WP7x / task-50）

用 Docker `nginx:alpine` 做 **TLS 终结**，反代到宿主明文 `sglink-server`（v7 端口
9585 信令/中继/API、9589 页面），实测：

- **A（Rust `FlowClient`）**：`wss://127.0.0.1:9443` 注册/信令 → `POST https://…/api/relay-token`
  → `wss://…/relay?token=…` 配对（L3 `TcpRelay`）→ 文本/二进制往返；`/api/turn-credentials`
  200；无关 CA 被拒绝（`UnknownIssuer`）。
- **B（Chrome headless + `web_host_stream --l3-only`）**：`https://127.0.0.1:9444/app?server=https://127.0.0.1:9443&l3=1`
  → `wss //ws` 注册 → `https /api/relay-token` → `wss /relay` 配对 → WebCodecs 解码
  320×240 H.264 测试图；CDP 15 项断言全 PASS；截图到 `docs/design/live/70-nginx-tls-web.png`。

完整报告：[`docs/ai/调研-nginx-TLS-反代实测.md`](../../docs/ai/调研-nginx-TLS-反代实测.md)。
生产模板：[`deploy/nginx-sglink-tls.conf`](../../deploy/nginx-sglink-tls.conf)。

## 拓扑

```text
Chrome (https://127.0.0.1:9444/app?server=https://127.0.0.1:9443&l3=1)
  │ https / wss                                   ┌──────────────────────────────┐
  ▼                                               │ 宿主 127.0.0.1（明文）         │
Docker nginx:alpine  sglink-nginx-tls             │  sglink-server --role all     │
  host 127.0.0.1:9443 → 443  ─ host.docker.internal:9585 ─▶ 9585 /ws /relay /api/* /health
  host 127.0.0.1:9444 → 8443 ─ host.docker.internal:9589 ─▶ 9589 页面（web-v7）
  ▲                                               └──────────────────────────────┘
  │ wss / https                                     ▲
Rust FlowClient（nginx_tls_e2e，SGLINK_TLS_EXTRA_CA=ca.crt）
web_host_stream --server wss://127.0.0.1:9443 --l3-only（SGLINK_TLS_EXTRA_CA=ca.crt）
```

宿主 443 被其它容器占用，故对外用 9443/9444（`TLS_PORT`/`WEB_TLS_PORT` 可改）。

## 运行

```bash
# 需要：Docker（镜像 nginx:alpine）、openssl、curl、lsof、node ≥ 24、Chrome、
#       target/debug/sglink-server、target/debug/examples/web_host_stream
#       （build: cargo build -p sglink-server -p sglink-flow --example web_host_stream）

scripts/interop-nginx-tls/run.sh all      # A + B；约 40 s；结束自动清理
scripts/interop-nginx-tls/run.sh rust     # 只 A
KEEP=1 scripts/interop-nginx-tls/run.sh setup   # 只起环境（保留容器 + server 供调试）
scripts/interop-nginx-tls/stop.sh         # 停 KEEP=1 留下的
```

只跑 Chrome（先 `KEEP=1 run.sh setup`）：

```bash
SGLINK_NGINX_DIR=/tmp/sglink-nginx-tls TLS_PORT=9443 WEB_TLS_PORT=9444 \
  node scripts/interop-nginx-tls/chrome_cdp.mjs
```

只跑 Rust 示例（先 `KEEP=1 run.sh setup`）：

```bash
SGLINK_TLS_EXTRA_CA=/tmp/sglink-nginx-tls/certs/ca.crt \
SGLINK_E2E_WRONG_CA=/tmp/sglink-nginx-tls/certs/wrong.crt \
  target/debug/examples/nginx_tls_e2e \
    --endpoint wss://127.0.0.1:9443 --ca /tmp/sglink-nginx-tls/certs/ca.crt \
    --timeout 20 --turn-secret-expected
```

`run.sh` 在示例源码比二进制新时自动 `cargo build -q -p sglink-flow --example nginx_tls_e2e`。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `SGLINK_NGINX_DIR` | `/tmp/sglink-nginx-tls` | 证书、配置、日志、结果目录（每次 `run.sh` 会重生成证书若不存在） |
| `SGLINK_NGINX_CONTAINER` | `sglink-nginx-tls` | 容器名（只操作这个名字；不碰其它容器） |
| `SGLINK_NGINX_IMAGE` | `nginx:alpine` | 镜像 |
| `TLS_PORT` / `WEB_TLS_PORT` | `9443` / `9444` | 宿主映射端口（绑 127.0.0.1） |
| `SERVER_BIN` | `target/debug/sglink-server` | 宿主服务二进制 |
| `KEEP` | `0` | `1` 时保留容器与 server（之后用 `stop.sh`） |
| `CHROME` | `/Applications/Google Chrome.app/…` | Chrome 路径 |

测试用端口：9443、9444、9585、9588、9589。**开始前会探测这些端口，被占直接拒绝**；
结束时（含失败）`trap` 删除容器、按 pid 文件停自己起的 server、删 TURN secret 与
`turn-secret.txt`，写 `listeners-after.txt`。

## 产物（`/tmp/sglink-nginx-tls/`）

- `certs/`：`ca.crt/ca.key`、`server.crt/server.key/.csr/.ext`、`wrong.crt/wrong.key`（负向对照）
- `nginx/sglink-nginx-tls.conf`：容器用配置（`deploy/nginx-sglink-tls.conf` 的 Docker 变体）
- `nginx-test.log`：`nginx -t` 输出
- `nginx-access.log`：nginx 访问日志（含 `status=101 upgrade=websocket` 的 `/ws`、`/relay` 证据；`/relay?token=` 已在文档打码）
- `cert-server.txt`、`cert-verify.txt`、`curl-health.log`、`curl-health-summary.txt`、`curl-page.txt`
- `rust-nginx-tls.log`：A 的完整输出（含 `RESULT mode=NGINX-TLS ok=true … level=TcpRelay`）
- `host.log`、`chrome-cdp.log`、`chrome-result.json`、`chrome-final.png`：B 的输出与截图
- `listeners-after.txt`：清理后的端口状态
- `sglink-server.log`、`chrome-profile/`：server 日志与临时 Chrome profile

`docs/design/live/70-nginx-tls-web.png` 是 `run.sh` 在 B 成功后自动从 `chrome-final.png` 拷出的。

## 依赖与限制（摘要，详见报告 §0/§7）

- 自签 CA；Chrome 用 `--ignore-certificate-errors`（测试专用）。Rust 侧不跳过校验：
  `SGLINK_TLS_EXTRA_CA` 或 `FlowConfig::with_tls_extra_ca`，错误 CA 会 `UnknownIssuer`。
- `?server=` 必须带 `https://`（页面按 scheme 推导 https/wss）；`?l3=1` 强制 L3，STUN 仍固定
  `stun:<host>:9585`，本用例不走 STUN/L4。
- 本脚本只做本机回环（Docker Desktop `host.docker.internal`），不涉及公网/真实证书。
