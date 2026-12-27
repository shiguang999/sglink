# syntax=docker/dockerfile:1.7
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# mxpyrd 官方 Go 服务端（ID + 信令 + 中转 + Web 网关）容器镜像
#
# 源码：desk-gitea-demo/mxpyrd/mxpyrd_server（第三方 demo 源码，本仓库不改动）
#
# 两个 TCP 端口 + 一个 UDP 端口：
#   9528/TCP  ID 分配 / 信令 / 中转（被控端与控制端都连这里）
#   9528/UDP  STUN（默认与 listen 同端口）
#   9529/TCP  Web 网关（HTTPS，自签证书；浏览器打开 https://<host>:9529）
#
# 本 Dockerfile 用 *两个构建上下文*：主上下文是本目录（提供 mxpyrd-server.conf），
# 命名上下文 src 指向 Go 源码目录。在仓库根目录构建：
#
#   docker buildx build --platform linux/amd64 \
#     --build-context src=./desk-gitea-demo/mxpyrd/mxpyrd_server \
#     -f deploy/mxpyrd/Dockerfile deploy/mxpyrd \
#     -t dockerpush.jdouzi.net/sglink/mxpyrd-server:v1.4.0 --push
#
# 也可以从 deploy/mxpyrd 目录里跑（见 README.md）。

# ---------------------------------------------------------------------------
# 构建阶段：本机没有 Go 工具链，用官方 golang 镜像编静态二进制
# ---------------------------------------------------------------------------
FROM golang:1.24-bookworm AS build

ARG MXPYRD_VERSION=1.4.0
# 拉不到模块时可用 --build-arg GOPROXY=https://goproxy.cn,direct 走镜像。
ARG GOPROXY=https://proxy.golang.org,direct
# 源码 go.mod 声明 go 1.20，用 1.24 构建无需额外 toolchain 下载。
ENV CGO_ENABLED=0 \
    GOFLAGS=-mod=mod \
    GOTOOLCHAIN=local \
    GOPROXY=${GOPROXY}

WORKDIR /src

# 命名上下文 src = desk-gitea-demo/mxpyrd/mxpyrd_server
COPY --from=src . .

# 版本号写进 main.version（源码 build.sh 用 -X main.version=$VER）
RUN go build -trimpath -buildvcs=false \
      -ldflags "-s -w -X main.version=${MXPYRD_VERSION}" \
      -o /out/mxpyrd-server ./cmd/mxpyrd-server \
 && /out/mxpyrd-server -version

# ---------------------------------------------------------------------------
# 运行阶段
# ---------------------------------------------------------------------------
FROM alpine:3.20

# ca-certificates：网关会去连 tls:// 服务器 / 校验公网 STUN 证书；
# curl：健康检查与容器内自测（自签证书用 -k）。
RUN apk add --no-cache ca-certificates tzdata curl \
 && addgroup -S mxpyrd && adduser -S -G mxpyrd -h /data mxpyrd \
 && mkdir -p /data /etc/mxpyrd \
 && chown -R mxpyrd:mxpyrd /data

# --chmod：COPY 会保留构建上下文里的文件权限（本地可能是 0600），
# 不指定的话非 root 用户 mxpyrd 读不到配置。
COPY --chmod=0755 --from=build /out/mxpyrd-server /usr/local/bin/mxpyrd-server
COPY --chmod=0644 mxpyrd-server.conf /etc/mxpyrd/mxpyrd-server.conf

# ID 数据库（mxpyrd-ids.json）与自签证书（mxpyrd-web-cert.pem/-key.pem）
# 都落在 data_file 所在目录，所以一起持久化在 /data。
VOLUME ["/data"]
WORKDIR /data

EXPOSE 9528/tcp 9528/udp 9529/tcp

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD curl -kfsS -o /dev/null https://127.0.0.1:9529/ || exit 1

USER mxpyrd

ENTRYPOINT ["/usr/local/bin/mxpyrd-server"]
CMD ["-config", "/etc/mxpyrd/mxpyrd-server.conf"]
