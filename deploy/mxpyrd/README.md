# mxpyrd 官方 Go 服务端 + Web 网关（容器部署）

用浏览器当主控、看 mxpyrd 官方服务端的 Web 客户端界面。镜像里只有 mxpyrd 官方
Go 服务端（源码在 `desk-gitea-demo/mxpyrd/mxpyrd_server`，**本目录不改它的源码**），
一个进程同时干三件事：

| 端口 | 协议 | 作用 |
| --- | --- | --- |
| 9528/TCP | mxpyrd 私有帧（4 字节大端长度 + JSON） | ID 分配（`request-id`）/ 信令 / 中转，被控端与控制端都连这里 |
| 9528/UDP | STUN | 与 `listen` 同端口回答 STUN（配置项 `stun` 留空即如此） |
| 9529/TCP | HTTPS（自签证书）+ WSS `/ws` | **Web 网关**，浏览器打开 `https://<host>:9529` |

## 文件

| 文件 | 说明 |
| --- | --- |
| `Dockerfile` | 两阶段：`golang:1.24-bookworm` 编静态二进制 → `alpine:3.20` 运行 |
| `mxpyrd-server.conf` | 打进镜像的默认配置（`role = all`、9528、`[web] enable = true`、9529、自签证书） |
| `probe-status.py` | 给 9528 发 `{"t":"status"}` 帧做连通性/负载探测（无需 Go 工具链） |

`Dockerfile` 用了**两个构建上下文**：主上下文是本目录（拿 `mxpyrd-server.conf`），
命名上下文 `src` 指向 Go 源码目录 —— 这样不用把源码拷进 `deploy/`，也不用在
`desk-gitea-demo/` 里加文件。

## 构建

在**仓库根目录**：

```bash
docker buildx build --platform linux/amd64 \
  --build-context src=./desk-gitea-demo/mxpyrd/mxpyrd_server \
  -f deploy/mxpyrd/Dockerfile deploy/mxpyrd \
  -t dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0 --push
```

只想本机验证镜像（不推送）：把 `--push` 换成 `--load`，再手动 `docker push`：

```bash
docker buildx build --platform linux/amd64 \
  --build-context src=./desk-gitea-demo/mxpyrd/mxpyrd_server \
  -f deploy/mxpyrd/Dockerfile deploy/mxpyrd \
  -t dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0 --load
docker push dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0
```

可选构建参数：

- `--build-arg MXPYRD_VERSION=1.4.0`：写进 `main.version`（`-version` 会打印）。
- `--build-arg GOPROXY=https://goproxy.cn,direct`：直连 `proxy.golang.org` 拉不到模块时用。

## 运行（远端 Docker 主机）

```bash
export DOCKER_HOST=tcp://192.168.1.100:2375

docker volume create mxpyrd-data
docker run -d --name mxpyrd-server --restart unless-stopped \
  -p 9528:9528/tcp -p 9528:9528/udp -p 9529:9529 \
  -v mxpyrd-data:/data \
  dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0
```

- `/data` 放两样东西：`mxpyrd-ids.json`（ID 数据库）和
  `mxpyrd-web-cert.pem` / `mxpyrd-web-key.pem`（自动生成的自签证书）。
  挂卷后重建容器不会换 ID、不会换证书。
- 容器内以非 root 用户 `mxpyrd` 运行，`ENTRYPOINT` 是二进制，`CMD` 给的是
  `-config /etc/mxpyrd/mxpyrd-server.conf`；要临时改配置可以
  `-v $PWD/my.conf:/etc/mxpyrd/mxpyrd-server.conf:ro`。
- 9528/UDP 一起发布，STUN 才能用；只发 TCP 不影响 ID/信令/中转。

### 当前部署（2026-12-27）

| 项 | 值 |
| --- | --- |
| 镜像 | `dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0` |
| digest | `sha256:607b377fb5f7e9ff7aca6e6b58bfb43f75ad51726f0630289919380e65fdb929`（linux/amd64，22.7 MB） |
| 容器 | `mxpyrd-server`，`Up (healthy)`，`0.0.0.0:9528-9529->9528-9529/tcp`、`0.0.0.0:9528->9528/udp` |
| 卷 | `mxpyrd-data:/data`（`mxpyrd-ids.json` + 自签证书） |
| 版本 | `mxpyrd-server 1.4.0 role=all` |

> 首次构建踩到的坑：`COPY` 会保留构建上下文里的文件权限，本地文件是 `0600`
> 时镜像里非 root 用户读不到配置（日志报 `配置错误： ... permission denied`）。
> Dockerfile 里已用 `COPY --chmod=0644` 固定，不要再删掉。

## 验证

```bash
# 1) 容器与日志（应看到 9528 监听、web gateway listening :9529、自签证书路径）
docker ps --filter name=mxpyrd-server
docker logs --tail 50 mxpyrd-server

# 2) Web 网关：期望 200
curl -k -s -o /dev/null -w '%{http_code}\n' https://192.168.1.100:9529/
curl -k -s https://192.168.1.100:9529/ | head -20

# 3) 网关自身视角（容器内，排除宿主/防火墙因素）
docker exec mxpyrd-server curl -kfsS -o /dev/null -w '%{http_code}\n' https://127.0.0.1:9529/

# 4) 9528 帧协议：期望 {"max":0,"n":0,"t":"status","ver":2}
python3 deploy/mxpyrd/probe-status.py 192.168.1.100:9528
docker exec mxpyrd-server /bin/sh -c \
  "printf '\\x00\\x00\\x00\\x0e{\"t\":\"status\"}' | nc -w 3 127.0.0.1 9528 | od -c | head -3"
```

说明：`{"t":"status"}` 是 14 字节，所以长度前缀是 `00 00 00 0e`；服务器回
`{"t":"status","ver":2}`（负载为 0 时 `n`/`max` 被 omitempty 省略）。
容器里没有 python，所以容器内用 busybox `nc` + `od`；`probe-status.py` 是给
能直连 9528 的机器用的。`curl http://host:9528/` 一定失败（不是 HTTP 协议），
别拿它当健康检查。

容器自带 `HEALTHCHECK`（`curl -kf https://127.0.0.1:9529/`），`docker ps` 会显示
`(healthy)`。

## 使用（浏览器当主控）

1. 打开 `https://192.168.1.100:9529`。
   自签证书 → Chrome/Edge 点「高级」→「继续访问」，Safari 点「访问此网站」。
   也可以在页面上点证书下载（`/cert.pem`）导入系统信任。
2. 页面上填**被控端 ID**（对方 mxpyrd 客户端「本机 ID」）、**密码**、**配对凭据**
   （被控端「设置 → 网络」里的 token；本配置 `[web] token` 留空，所以必须在网页上填）。
3. 被控端需要能连上本服务（`<host>:9528`），并且已在这台服务器上线（拿到 ID）。
   本配置是单机三合一，网关找被控端也走本进程，无需额外指定服务器。
4. 浏览器只在 HTTPS 页面开放 WebCodecs/WebCrypto，所以 9529 一定是 HTTPS；
   页面里会做端到端加密，服务器看不到密码和画面。

## 停止 / 清理

```bash
export DOCKER_HOST=tcp://192.168.1.100:2375
docker stop mxpyrd-server
docker rm -f mxpyrd-server
# 连数据一起删（ID 库 + 自签证书）：
docker volume rm mxpyrd-data
```

## 注意与已知限制

- **端口放通（实测未通，需要用户放行）**：远端是 Docker Desktop，宿主侧只放通了
  少数端口。2026-12-27 部署后实测：
  - 容器内 `https://127.0.0.1:9529/` → `200`；容器内 `status` 帧 → `{"t":"status","ver":2}`；
  - 从**容器**访问宿主 LAN IP（`https://192.168.1.100:9529/`）→ `200`，
    `192.168.1.100:9528` 的 `status` 帧也正常，说明端口发布链路本身是通的；
  - 从**另一台局域网机器**访问 `192.168.1.100:9528/9529` → 连接被拒；
    同一时刻 `9585/9589/18807` 可连，而随便新起的 `9599/9531/9586/9587/9590/9728`
    全部不通 → **宿主侧按端口白名单放行**，不是容器或应用的问题。

  因此需要在远端 Docker Desktop / 防火墙放行 **9528/TCP、9528/UDP、9529/TCP**。
  放行前，浏览器打不开 `https://192.168.1.100:9529`；放行后无需重启容器。
- **`[web] p2p = false`**：网关跑在容器里（Docker NAT 之后），UDP 打洞基本不通，
  与其等 6 秒超时不如直接走中转。同理 `[web] stun = off` 省掉启动时的公网探测。
  要试 P2P 就把这两项改回 `true` / 留空，并且宿主要能收到 UDP 回包。
- **`[web] allow_lan = false`**：网页上不能用「局域网 IP:端口」直连被控端，只能按 ID 连。
  需要时改 `true`（仅允许私有地址）。
- **自签证书**：`tls_cert`/`tls_key` 留空自动生成，有效期见 `/data/mxpyrd-web-cert.pem`；
  想用受信任证书就把 PEM 挂进容器并填这两项（两个必须同时填）。
- 版本号来自构建参数，`docker run --rm <image> -version` 可查（默认 `1.4.0`）。
- 这不是 SgLink 自己的服务端（那是 `packages/domain/sglink-server`，9585/9588/9589），
  两者端口不冲突，可同时跑。
