# mxpy_rd_server：墨雪飘影远程 公网服务器

`mxpyrd-server` 是“墨雪飘影远程”（mxpy_rd）的公网服务器，负责三件事：分配 ID、帮双方 P2P 打洞、打不通时中转画面。会话内容由客户端端到端加密，服务器看不到画面，也不保存访问密码。

它由 mxpy_rd 里的 `mxpyrd-relay` 拆分扩展而来：

- **默认和旧版完全一样。** 不写配置文件直接运行，就是一台“ID + 信令 + 中转”的单机服务器，端口仍是 9528，旧客户端照常使用。
- **类似 RustDesk 的 hbbs / hbbr。** 同一个程序，用 `role = id` 只做 ID 和信令，用 `role = relay` 只做中转。
- **负载均衡。** ID 服务器定时检查各中转节点的负载，需要中转的会话分给负载最低的节点。
- **ID 由服务器下发。** 新客户端（v1.22.0 起）向服务器申请 ID，ID 与设备绑定，别的电脑抢不走。

## 版本历史

| 版本 | 日期 | 说明 |
| --- | --- | --- |
| 1.4.0 | 2026-12-03 | 独立网页网关：`role = web` 只跑网关；网页可填自己的中继服务器和服务器密钥（`[web] server`、`access_key`、`user_server`）。 |
| 1.3.0 | 2026-12-03 | 网页控制（WEB 主控）：浏览器直接控制电脑，P2P 优先、H.264/JPEG 画面、声音、最近连接。 |
| 1.2.0 | 2026-11-30 | 随客户端改名「墨雪飘影远程」，程序改名 mxpyrd-server，不兼容旧版。 |
| 1.1.0 | 2026-11-27 | 准入密钥：设 `[server] access_key` 后，客户端必须填同一个服务器密钥才能上线、连接和用中转；`allow_no_key` 过渡开关。协议代码同步 mxpy_rd v1.26.0。 |
| 1.0.0 | 2026-11-25 | 第一版：从 mxpyrd-relay v1.21.0 拆出；配置文件；ID 分配与设备绑定；ID / 中转角色分离；中转负载均衡。 |

### 1.4.0（2026-12-03）

- **独立网页网关**：`[server] role = web` 只跑网页网关，不做 ID 和中转，可以单独放一台机器。
- **网关连哪台服务器可配**：`[web] server`、`access_key` 设默认服务器，留空为本机（与 1.3.0 相同）。
- **访客用自己的中继**：`[web] user_server = true` 时网页多出「中继服务器」「服务器密钥」，别人可以用你的网页连他们自己的服务器（配对凭据自己填），最近连接会记住服务器。
- 安全：访客填的服务器必须解析到公网地址（`allow_lan = true` 时允许内网），本机回环和链路本地（云服务器元数据）始终拒绝；每个访客 IP 每分钟最多 10 次。访客的服务器密钥会经过网关，密码握手和画面仍在浏览器里端到端加密。
- `[web] insecure_tls`（默认 true）：连 `tls://` 服务器时不校验证书。
- 默认配置行为不变，旧版客户端、被控端不用升级。

### 1.3.0（2026-12-03）

- **网页控制（WEB 主控）**：`[web] enable = true` 后，浏览器打开 `https://服务器:9529` 就能控制电脑，不用装控制端；被控端不用改、不用升级。
- 网页填对方 ID、密码（和配对凭据，可在 `[web] token` 设服务器默认值）。服务器替浏览器找到被控端，之后只原样转发字节；密码握手和 AES-256-GCM 加密都在浏览器里做，服务器看不到密码和画面。
- 网关先和被控端 P2P 打洞直连，不通再走中转（`[web] p2p`、`p2p_timeout`、`stun`）；状态栏显示「P2P 直连」或「服务器中转」。`allow_lan = true` 时还可填局域网 IP（只允许私有地址）。
- 画面：浏览器支持 WebCodecs 时用 H.264（显卡解码），否则 JPEG；默认 60 帧，帧率和码率上限可选。鼠标、滚轮、键盘（全屏时可捕获 Win、Alt+Tab）、剪贴板文字、Ctrl+Alt+Del、多屏切换；被控端开了「连接需确认」时会等待对方接受；显示被控端锁屏、显示器关闭、抓屏失败等状态。
- 远程声音：播放被控端声音（Opus，WebCodecs 解码），工具栏「声音」开关，提示对方禁止、无设备或不支持；浏览器暂停声音时点一下画面即可播放。
- 最近连接保存在本浏览器，可选记住密码和配对凭据，点一下直接连接。
- 不动也不会断开：保活心跳放在 Worker 里，标签页在后台照常发送；关闭或离开页面时立刻通知被控端断开。
- 浏览器只在 HTTPS 下开放解码和加密，所以网页总是 HTTPS。没配证书时自动生成自签名证书（与 ID 数据库同目录 `mxpyrd-web-cert.pem`），第一次访问点「继续访问」，或在网页底部下载证书导入系统信任。
- 网页和网关可以分开放：`-export-web` 导出页面，`gateway.js` 填网关地址，网关 `[web] allow_origins` 放行该网站，`page = false` 只做网关。
- 暂不支持：文件传输、UDP 画面、H.265/AV1、真彩 4:4:4。

### 1.2.0（2026-11-30）

- 随客户端改名为「墨雪飘影远程」：程序改名 `mxpyrd-server`，配置文件示例 `mxpyrd-server.conf.example`，协议标识同步更换。
- **不兼容旧版本**：只配合电脑端 v1.29.0 及以后（以及同步改名后的手机端）；旧客户端连不上 1.2.0，1.2.0 的 ID 服务器也不能配旧的 1.x 中转节点，需要一起升级。
- 原来的 `lanrd-server.conf` 内容可以直接沿用，改名为 `mxpyrd-server.conf` 即可（启动参数 `-config` 指定路径时不受影响）。
- **ID 数据文件默认名改为 `mxpyrd-ids.json`**：配置里没写 `[id] data_file` 的，升级前把原来的 `lanrd-ids.json` 改名为 `mxpyrd-ids.json`，否则已分配的 ID 会丢失、设备重新领号。
- 源代码以 GPL-3.0 开源：https://github.com/mxpyrd/mxpyrd_server

### 1.1.0（2026-11-27）

- **准入密钥**（`[server] access_key`，至少 16 个字符，`mxpyrd-server -gen-secret` 可生成）：设了之后，客户端上线、连接、申请 ID 都要带上用该密钥算出的校验值，没填或填错的拒绝，防止别人用你的服务器和带宽。密钥本身不在网络上传输；校验值带时间，客户端时间与服务器相差超过 10 分钟会被拒绝。需要桌面端 v1.26.0、手机端 v0.2.0 起。
- **过渡开关** `allow_no_key = true`：不带密钥的旧客户端照样放行，填错的仍拒绝；全部升级后改回 `false`。
- 中继节点（`role = relay`）不用设密钥，配置不变；1.0.0 的中继节点可以继续配合 1.1.0 的 ID 服务器使用。
- 启动日志写明准入密钥状态：`access key: off / on ...`。
- 协议代码（internal/transport、internal/dgram）同步自 mxpy_rd v1.26.0。
- 云开发环境镜像补装 openssh-server（没有它 CNB 工作区没有 SSH）。

### 1.0.0（2026-11-25）

- **配置文件** `mxpyrd-server.conf`（INI 格式，见 `mxpyrd-server.conf.example`）。旧版命令行参数（`-listen`、`-tls-cert`、`-max-relays` 等）仍然有效，并且优先于配置文件。
- **ID 分配：** 客户端第一次上线时生成一对设备密钥（Ed25519），带着公钥向服务器申请 ID。
  - 客户端原来的 ID 没被别人占用，就继续用原来的。
  - 被别的设备占用了，服务器另外分配一个新的 9 位 ID。
  - 之后每次上线都用私钥签名，服务器核对通过才允许注册。别的电脑知道 ID 也冒充不了。
  - ID 记录保存在 `mxpyrd-ids.json`。
- **兼容旧客户端：** `allow_legacy = true`（默认）时，v1.22 之前的客户端照常注册，但只能使用还没被新客户端绑定的 ID。
- **角色：** `all`（默认，单机）、`id`（只做 ID 和信令）、`relay`（只做中转）。
- **负载均衡：**
  - ID 服务器每 5 秒向各节点查询一次负载（当前会话数和上限），连续两次查询失败的节点暂停分配。
  - 会话分给负载比例最低的节点。
  - ID 服务器给双方签发 60 秒有效的中转凭证（HMAC，密钥为 `secret`），中转节点自己校验，不需要数据库。
  - 只有双方都是 v1.22 及以上时才会分到其他节点；有一方是旧客户端时，由 ID 服务器自己中转。
- **管理命令：**
  - `-check`：检查配置和各节点状态。
  - `-ids`：列出已分配的 ID。
  - `-release <ID>`：释放一个 ID。
  - `-gen-secret`：生成随机密钥。
- **测试：** 配置解析、ID 数据库、负载选择的单元测试；一台 ID 服务器加两台中转节点、配合真实客户端代码的端到端测试，4 路会话平均分到两台节点。

## 部署

防火墙放行 **TCP 和 UDP 9528**（UDP 用于 STUN，帮助 P2P 打洞）。

### 一台服务器（最常见）

直接运行即可，不需要配置文件：

```
./mxpyrd-server-linux-amd64_v1.0.0
```

客户端“服务器地址”填 `服务器IP:9528`，各客户端的“令牌”要一致。

### 一个地址，背后多台中转（负载均衡）

例：客户端统一填 `abc.com:9528`，abc.com 是 ID 服务器，另有两台中转 r1、r2。

1. 生成共用密钥：`./mxpyrd-server -gen-secret`
2. r1、r2 上的 `mxpyrd-server.conf`：

```
[server]
role = relay
[relay]
secret = 上一步生成的密钥
max_sessions = 300      ; 按带宽估算，例如 1 Gbps 约 300 路
```

3. abc.com 上的 `mxpyrd-server.conf`：

```
[server]
role = id
[relay]
secret = 同一个密钥
nodes = r1.abc.com:9528, r2.abc.com:9528
```

4. 在 abc.com 上运行 `./mxpyrd-server -check`，确认两个节点都“正常”。

客户端只需要知道 abc.com。中转节点的地址由 ID 服务器在每次连接时下发，所以 `nodes` 要填**客户端能访问到的地址**。以后增加节点，只改 ID 服务器的配置并重启它，客户端不用动。

**说明：**

- 不要给 abc.com 直接配多条 A 记录指向多台 `role = all` 服务器：被控端和控制端可能落到不同服务器上，互相找不到。
- 各节点都设置 `max_sessions` 时，按“会话数 ÷ 上限”的比例分配最均匀。不设上限的节点按 1000 路容量计算。
- 所有节点都不可用时，ID 服务器默认自己兜底中转（`self = auto`）；设 `self = false` 则直接失败。节点只是满了时不会兜底。

### 准入密钥（防止别人用你的服务器）

不设准入密钥时，知道服务器地址的人随便填一个配对凭据就能上线、连接，用你的中转带宽。在配置里设：

```ini
[server]
access_key = 用 mxpyrd-server -gen-secret 生成的值
allow_no_key = false
```

客户端在「设置 → 网络 → 服务器密钥」填同一个值（桌面端 v1.26、手机端 v0.2 起）。密钥不在网络上传输：客户端对每次上线、连接、申请 ID 发送一个带时间的 HMAC 校验值，服务器核对后才放行；客户端时间要与服务器相差 10 分钟以内。没填或填错的客户端会收到「服务器需要准入密钥」「服务器准入密钥不正确」。

旧客户端不认识这个密钥。升级过渡期可以先设 `allow_no_key = true`：不带密钥的照样放行，填错的仍然拒绝；都升级后再改回 `false`。只做中转的节点（`role = relay`）不用设，中转凭证由 ID 服务器签发。

### 网页控制

在配置文件加：

```ini
[web]
enable = true
listen = :9529
; 有域名证书就填，不填自动生成自签名证书
tls_cert =
tls_key =
; 默认配对凭据（可不填，网页上填）
token =
allow_lan = false
max_sessions = 20
; 先 P2P 打洞直连，不通再走中转
p2p = true
p2p_timeout = 6s
```

防火墙放行 TCP 9529（开 P2P 时安全组还要允许 UDP 出入），浏览器打开 `https://服务器地址:9529`。`role = relay` 的中转节点不能开网页控制。

### 独立网页网关（连别人的中继服务器）

网关默认只连本机。想让别人用你的网页连他们自己的服务器，或者把网关单独放一台机器：

```ini
[server]
role = web              ; 只跑网页网关，不做 ID 和中转（不需要 [id]、[relay]）

[web]
enable = true
server =                ; 默认服务器，留空 = 必须由网页填
access_key =            ; 默认服务器的密钥
user_server = true      ; 网页显示「中继服务器」「服务器密钥」，访客填自己的
```

- 访客在网页填：对方 ID、密码、配对凭据，以及自己的中继服务器（`主机:端口` 或 `tls://主机:端口`，端口默认 9528）和服务器密钥。最近连接会记住服务器。
- 访客的服务器地址必须解析到公网 IP；`allow_lan = true` 时允许内网地址。本机回环、链路本地（含云服务器元数据 169.254.x.x）始终拒绝。每个访客 IP 每分钟最多 10 次。
- 网页上填了自己的服务器时，`[web] token` 默认配对凭据不会用到，必须自己填。
- 访客的服务器密钥会经过网关；密码握手和画面仍在浏览器里端到端加密，网关看不到。
- `insecure_tls = true`（默认）时连 `tls://` 服务器不校验证书，自签名也能用；改 false 要求受信任证书。
- `role = all / id` 也可以开 `user_server`：网页留空用本机，填了就连访客的服务器。

### 网页和网关分开放（静态页面放到别的网站）

默认网关自己提供页面，一个地址就够了。想把页面放到已有网站、CDN 或对象存储，网关只负责连接时：

1. 导出页面文件（导出后程序直接退出）：

   ```
   mxpyrd-server -export-web ./web
   ```

   得到 `index.html`、`app.js`、`session.js`、`audio.js`、`keymap.js`、`dropdown.js`、`gateway.js`。
2. 改 `gateway.js` 里的网关地址：

   ```js
   window.MXPYRD_GATEWAY = 'https://gw.example.com:9529';
   ```

   留空表示页面和网关同一地址。
3. 把整个目录放到任意 **HTTPS** 网站（浏览器只在 HTTPS 下开放解码和加密），例如 `https://rd.example.com/`。
4. 网关配置放行这个网站，并按需关闭网关自带的页面：

   ```ini
   [web]
   enable = true
   ; 放页面的网站地址，含 https://，多个用逗号分隔
   allow_origins = https://rd.example.com
   ; false = 网关不再提供页面，只提供连接
   page = false
   tls_cert = /etc/mxpyrd/gw.pem
   tls_key = /etc/mxpyrd/gw.key
   ```

注意：

- 页面和网关不同地址时，网关**必须用浏览器信任的证书**（例如 Let's Encrypt）。自签名证书在这种情况下不会弹出「继续访问」，浏览器会直接连不上。
- `allow_origins` 没写对（多了路径、少了 `https://`、端口不一致）时，浏览器会连不上网关。
- 升级服务端后要重新导出一次页面，旧页面和新网关可能不兼容。

### TLS

`[server]` 里同时填 `tls_cert` 和 `tls_key`，客户端地址写 `tls://abc.com:9528`。中转节点开了 TLS 时，`nodes` 里也要写 `tls://`。

### systemd 示例

```
[Unit]
Description=mxpyrd-server
After=network-online.target

[Service]
WorkingDirectory=/opt/mxpyrd-server
ExecStart=/opt/mxpyrd-server/mxpyrd-server-linux-amd64_v1.0.0 -config /opt/mxpyrd-server/mxpyrd-server.conf
Restart=always

[Install]
WantedBy=multi-user.target
```

## ID 是怎么分配的

1. 客户端（v1.22.0 起）第一次连上服务器时生成设备密钥，保存在客户端配置文件 `[network] device_key`。
2. 客户端带上公钥和自己原来的 ID 申请。原 ID 空闲就继续用，否则服务器分配新的。
3. 以后客户端每次上线都签名，服务器只接受这台设备注册这个 ID。
4. 重装系统或删了配置文件会生成新密钥，原 ID 就拿不回来了，服务器会分配新的。要保留原 ID，可以在重装前备份配置文件里的 `device_key`；或者先停止服务器，运行 `./mxpyrd-server -release 原ID` 释放它，再启动服务器，然后让重装后的电脑在设置里把 ID 改回原 ID。
5. 服务器只保存“ID ↔ 设备公钥”和“房间哈希 ↔ 设备公钥”。房间哈希是客户端用 ID 和令牌算出的 sha256，服务器不知道令牌，也不知道访问密码。

## 与客户端的兼容

| 客户端 | 服务器 | 结果 |
| --- | --- | --- |
| v1.21 及以前 | mxpyrd-server（默认配置） | 正常使用，客户端自己生成 ID；会话由 ID 服务器自己中转 |
| v1.22 及以后 | 旧版 mxpyrd-relay | 正常使用，客户端提示服务器不分配 ID，继续用本机 ID |
| v1.22 及以后 | mxpyrd-server | ID 由服务器下发并绑定，可分到中转节点 |
| 手机端 v0.1.3 及以后 | mxpyrd-server | 正常使用（只做控制端），可分到中转节点 |
| 手机端 v0.1.2 及以前 | mxpyrd-server | 正常使用（只做控制端），由 ID 服务器自己中转 |

## 命令行

```
mxpyrd-server [-config 文件] [-role all|id|relay] [-listen :9528] [-stun 地址|off]
             [-tls-cert 证书 -tls-key 私钥] [-max-relays N] [-pair-timeout 20s] [-quiet]
mxpyrd-server -check        检查配置和各中继节点
mxpyrd-server -ids          列出已分配的 ID
mxpyrd-server -release ID   释放 ID（请先停止服务）
mxpyrd-server -gen-secret   生成随机 secret
mxpyrd-server -export-web 目录  导出网页控制的页面文件后退出
mxpyrd-server -version
```

不指定 `-config` 时，依次查找当前目录和程序目录下的 `mxpyrd-server.conf`，都没有就使用默认值。

## 目录

| 目录 | 内容 |
| --- | --- |
| `cmd/mxpyrd-server` | 程序入口、命令行 |
| `internal/conf` | 配置文件解析与校验 |
| `internal/registry` | ID 数据库（JSON 文件） |
| `internal/balance` | 中转节点健康检查与负载选择 |
| `internal/transport`、`internal/dgram` | 协议代码，从 mxpy_rd 客户端同步（来源见 `internal/TRANSPORT_SOURCE`），保证双方协议一致 |
| `internal/web` | 网页控制：网关、自签名证书、页面文件（`static/`，编译时嵌入程序） |
| `internal/e2e` | 端到端测试 |
| `scripts/sync-transport.sh` | 从 mxpy_rd 仓库同步协议代码 |
| `.ide/Dockerfile` | CNB 云开发环境（Go 1.26.11） |

## 构建与测试

```
go test ./...
./build.sh 1.0.0        # 产物在 dist/：Linux amd64 / arm64 / 386，Windows amd64 / 386
```

Windows 版需要 Windows 10 或 Windows Server 2016 及以上（Go 1.26 的要求）。

修改协议时，先改 mxpy_rd 客户端仓库的 `internal/transport`，再在这里运行 `scripts/sync-transport.sh <mxpy_rd 目录>` 同步，两边一起发布。
