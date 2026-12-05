# mxpy_rd_server cloud dev image: Go toolchain for building and testing mxpyrd-server.
# Self-contained (CNB builds this with an empty context, so no COPY).
FROM debian:trixie
ENV GOPROXY=https://goproxy.cn,direct GOFLAGS=-buildvcs=false \
    PATH=/usr/local/go/bin:/root/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl git openssh-client openssh-server procps netcat-openbsd zip && \
    rm -rf /var/lib/apt/lists/* && \
    curl -fsSL https://golang.google.cn/dl/go1.26.11.linux-amd64.tar.gz | tar -C /usr/local -xz && \
    printf 'export GOPROXY=https://goproxy.cn,direct\nexport GOFLAGS=-buildvcs=false\nexport PATH=/usr/local/go/bin:/root/go/bin:$PATH\n' > /etc/profile.d/mxpyrd-server.sh && \
    git config --system --add safe.directory '*' && \
    go version
