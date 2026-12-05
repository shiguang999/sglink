# CNB 云原生开发环境
#
# 放在仓库根目录的 .ide/Dockerfile，CNB 创建工作区时会自动用它构建开发环境镜像；
# 构建失败时 CNB 会静默退回默认镜像（Debian，没有 Go），所以这里尽量只用确定能拉到的东西。
# 文档：https://docs.cnb.cool/zh/workspaces/custom-dev-env.html
#
# 本项目的特殊要求：
#   * 必须使用 Go 1.20.x —— 这是最后一个支持 Windows 7 / Server 2012 的 Go 版本；
#     基础镜像用 CNB 上能稳定拉取的 golang:1.23.4（bookworm），再把 /usr/local/go 换成 1.20.14；
#   * mingw-w64 交叉编译 windows/amd64 与 windows/386（cgo：DXGI、Media Foundation、FFmpeg）；
#   * 预先编好静态 FFmpeg 7.1（x264、NVENC、AMF、QSV）到 /root/ffbuild，build.sh 自动使用；
#   * wine64 用来在 Linux 上跑 x64 版的 --codec-selftest。

FROM golang:1.23.4

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    LANGUAGE=C.UTF-8 \
    GOPATH=/root/go \
    GOTOOLCHAIN=local \
    GOPROXY=https://goproxy.cn,https://proxy.golang.org,direct \
    PATH=/usr/local/go/bin:/root/go/bin:/usr/local/bin:$PATH

# 基础工具、SSH、mingw 交叉编译器、FFmpeg 编译依赖、wine
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl git wget unzip zip xz-utils make file less nano \
        openssh-server python3 \
        gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 \
        gcc-mingw-w64-i686 g++-mingw-w64-i686 \
        nasm pkg-config cmake meson ninja-build \
        wine64 xvfb xauth x11-apps xdotool imagemagick fonts-wqy-zenhei \
    && rm -rf /var/lib/apt/lists/*

# Go 1.20.14 替换基础镜像自带的 1.23（依次尝试几个下载源）
RUN set -e; \
    for u in https://golang.google.cn/dl/go1.20.14.linux-amd64.tar.gz \
             https://mirrors.aliyun.com/golang/go1.20.14.linux-amd64.tar.gz \
             https://dl.google.com/go/go1.20.14.linux-amd64.tar.gz; do \
        curl -fsSL -o /tmp/go.tgz "$u" && break; \
    done; \
    rm -rf /usr/local/go && tar -C /usr/local -xzf /tmp/go.tgz && rm /tmp/go.tgz; \
    mkdir -p /usr/local/go1.20/bin && ln -sf /usr/local/go/bin/go /usr/local/go1.20/bin/go; \
    go version | grep -q go1.20.14

# code-server 与常用插件（CNB 单容器模式会直接使用镜像里的 code-server）
RUN curl -fsSL https://code-server.dev/install.sh | sh \
    && code-server --install-extension cnbcool.cnb-welcome \
    && code-server --install-extension golang.go \
    && code-server --install-extension redhat.vscode-yaml \
    && code-server --install-extension mhutchie.git-graph \
    && echo "code-server ok"

# rsrc：把 app.manifest / app.ico 编译进 exe
RUN GOBIN=/usr/local/bin go install github.com/akavel/rsrc@v0.10.2

# FFmpeg 依赖源码 + 静态库（约 10 分钟，镜像缓存后不再重复）
RUN set -e; mkdir -p /root/ffbuild/src && cd /root/ffbuild/src \
    && git clone -q --depth 1 -b stable https://code.videolan.org/videolan/x264.git \
    && git clone -q --depth 1 -b n12.2.72.0 https://github.com/FFmpeg/nv-codec-headers.git \
    && git clone -q --depth 1 https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git AMF-full \
    && mkdir -p AMF/amf/public && cp -r AMF-full/amf/public/include AMF/amf/public/ && rm -rf AMF-full \
    && git clone -q --depth 1 -b 1.5.1 https://code.videolan.org/videolan/dav1d.git \
    && git clone -q --depth 1 -b v2.13.0 https://github.com/intel/libvpl.git \
    && mkdir ffmpeg && curl -fsSL https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n7.1.tar.gz | tar xz -C ffmpeg --strip-components=1
# libopus 1.5.2 源码（v1.19 远程声音；build-ffmpeg.sh 从 $S/opus 编译）。v1.19.0 的 Dockerfile 漏了这一步
RUN set -e; cd /root/ffbuild/src; \
    for u in https://github.com/xiph/opus/releases/download/v1.5.2/opus-1.5.2.tar.gz \
             https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz; do \
        curl -fsSL --retry 3 -m 300 -o /tmp/opus.tgz "$u" && break; \
    done; \
    echo "65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1  /tmp/opus.tgz" | sha256sum -c -; \
    mkdir -p opus && tar xzf /tmp/opus.tgz -C opus --strip-components=1 && rm /tmp/opus.tgz
# build-ffmpeg.sh 以 base64 内嵌（= scripts/build-ffmpeg.sh），Dockerfile 不 COPY 仓库里的任何文件：
# CNB 构建工作区镜像时的构建上下文里没有仓库文件，COPY 会失败并静默退回默认镜像（v1.20.0 前的原因）。
# 修改 scripts/build-ffmpeg.sh 后用 `base64 -w0 scripts/build-ffmpeg.sh` 重新生成下面这一行。
RUN echo "IyEvYmluL2Jhc2gKIyBCdWlsZHMgc3RhdGljIEZGbXBlZyAoeDI2NCwgTlZFTkMsIEFNRiwgUVNWIHZpYSBsaWJ2cGwsIGxpYm9wdXMsIGRhdjFkKSBmb3IgbWluZ3cuCiMgdjEuMjc6IEQzRDExVkEgaGFyZHdhcmUgZGVjb2RpbmcgKGgyNjQvaGV2Yy9hdjEgaHdhY2NlbHMsIGQzZDExdmEyIGlzCiMgY29tcGlsZWQgZnJvbSB0aGUgZDNkMTF2YSBvYmplY3RzIHNvIGJvdGggYXJlIGVuYWJsZWQ7IHRoZSBuYXRpdmUgYXYxCiMgZGVjb2RlciBpcyBvbmx5IHVzZWQgd2l0aCB0aGUgaHdhY2NlbCwgc29mdHdhcmUgQVYxIHN0YXlzIG9uIGRhdjFkKS4KIyB2MS4yNTogQVYxIGhhcmR3YXJlIGVuY29kZXJzIChhdjFfbnZlbmMgLyBhdjFfYW1mIC8gYXYxX3FzdikgYW5kIHRoZSBkYXYxZAojIHNvZnR3YXJlIEFWMSBkZWNvZGVyIChuZWVkcyBtZXNvbiwgbmluamEgYW5kIG5hc20pLgojIGxpYm9wdXMgKHYxLjE5IHJlbW90ZSBzb3VuZCkgc2l0cyBpbiAkUy9vcHVzIChvcHVzLTEuNS4yIHJlbGVhc2UgdGFyYmFsbCk7CiMgbGFuX3JkIGNhbGxzIGxpYm9wdXMgZGlyZWN0bHkgZm9yIGluLWJhbmQgRkVDIGFuZCBsaW5rcyBpdCBmcm9tIHRoZSBzYW1lCiMgb3V0LSRhcmNoL2xpYiwgRkZtcGVnIGdldHMgdGhlIGxpYm9wdXMgZW5jb2Rlci9kZWNvZGVyIGFzIHdlbGwuCnNldCAtZQojIENOQiBzdG9wcyBhIGpvYiBhZnRlciAxMCBtaW51dGVzIHdpdGhvdXQgb3V0cHV0LCBhbmQgdGhlIGJ1aWxkcyBiZWxvdyBsb2cKIyB0byBmaWxlczogcHJpbnQgYSBsaW5lIGV2ZXJ5IG1pbnV0ZSBzbyB0aGUgaW1hZ2UgYnVpbGQgaXMgbm90IGtpbGxlZCAoYW5kCiMgdGhlIHdvcmtzcGFjZSBzaWxlbnRseSBmYWxscyBiYWNrIHRvIHRoZSBkZWZhdWx0IGltYWdlKS4KKCB3aGlsZSBzbGVlcCA2MDsgZG8gZWNobyAiYnVpbGQtZmZtcGVnOiBzdGlsbCBidWlsZGluZyAoJChkYXRlICslSDolTSkpIjsgZG9uZSApICYKS0VFUEFMSVZFPSQhCnRyYXAgJ2tpbGwgJEtFRVBBTElWRSAyPi9kZXYvbnVsbCcgRVhJVApTPS9yb290L2ZmYnVpbGQvc3JjCmV4cG9ydCBQQVRIPS91c3IvYmluOiRQQVRICmZvciBhcmNoIGluICR7QVJDSEVTOi14ODZfNjQgaTY4Nn07IGRvCiAgUD0vcm9vdC9mZmJ1aWxkL291dC0kYXJjaAogIFg9JGFyY2gtdzY0LW1pbmd3MzIKICBmYXJjaD0kYXJjaDsgWyAkYXJjaCA9IGk2ODYgXSAmJiBmYXJjaD14ODYKICBta2RpciAtcCAkUC9pbmNsdWRlICRQL2xpYi9wa2djb25maWcKICBleHBvcnQgUEtHX0NPTkZJR19QQVRIPSRQL2xpYi9wa2djb25maWcgUEtHX0NPTkZJR19MSUJESVI9JFAvbGliL3BrZ2NvbmZpZwogIGVjaG8gIj09ICRhcmNoIHgyNjQiCiAgaWYgWyAhIC1mICRQL2xpYi9saWJ4MjY0LmEgXTsgdGhlbgogICAgcm0gLXJmIC90bXAvYi14MjY0LSRhcmNoICYmIGNwIC1yICRTL3gyNjQgL3RtcC9iLXgyNjQtJGFyY2ggJiYgY2QgL3RtcC9iLXgyNjQtJGFyY2gKICAgIC4vY29uZmlndXJlIC0taG9zdD0kWCAtLWNyb3NzLXByZWZpeD0kWC0gLS1wcmVmaXg9JFAgLS1lbmFibGUtc3RhdGljIC0tZGlzYWJsZS1jbGkgLS1kaXNhYmxlLW9wZW5jbCA+L3RtcC94MjY0LSRhcmNoLmxvZyAyPiYxCiAgICBtYWtlIC1qOCA+Pi90bXAveDI2NC0kYXJjaC5sb2cgMj4mMSAmJiBtYWtlIGluc3RhbGwgPj4vdG1wL3gyNjQtJGFyY2gubG9nIDI+JjEKICBmaQogIGVjaG8gIj09ICRhcmNoIGxpYm9wdXMiCiAgaWYgWyAhIC1mICRQL2xpYi9saWJvcHVzLmEgXTsgdGhlbgogICAgcm0gLXJmIC90bXAvYi1vcHVzLSRhcmNoICYmIG1rZGlyIC90bXAvYi1vcHVzLSRhcmNoICYmIGNkIC90bXAvYi1vcHVzLSRhcmNoCiAgICBjbWFrZSAkUy9vcHVzIC1EQ01BS0VfU1lTVEVNX05BTUU9V2luZG93cyAtRENNQUtFX0NfQ09NUElMRVI9JFgtZ2NjIC1EQ01BS0VfUkNfQ09NUElMRVI9JFgtd2luZHJlcyBcCiAgICAgIC1EQ01BS0VfSU5TVEFMTF9QUkVGSVg9JFAgLURDTUFLRV9CVUlMRF9UWVBFPVJlbGVhc2UgLURCVUlMRF9TSEFSRURfTElCUz1PRkYgLURPUFVTX0JVSUxEX1BST0dSQU1TPU9GRiBcCiAgICAgIC1ET1BVU19CVUlMRF9URVNUSU5HPU9GRiAtRE9QVVNfU1RBQ0tfUFJPVEVDVE9SPU9GRiAtRE9QVVNfRk9SVElGWV9TT1VSQ0U9T0ZGID4vdG1wL29wdXMtJGFyY2gubG9nIDI+JjEKICAgIG1ha2UgLWo4ID4+L3RtcC9vcHVzLSRhcmNoLmxvZyAyPiYxICYmIG1ha2UgaW5zdGFsbCA+Pi90bXAvb3B1cy0kYXJjaC5sb2cgMj4mMQogICAgWyAtZiAkUC9saWIvbGlib3B1cy5hIF0gfHwgeyB0YWlsIC0yMCAvdG1wL29wdXMtJGFyY2gubG9nOyBleGl0IDE7IH0KICBmaQogIGVjaG8gIj09ICRhcmNoIGRhdjFkIgogIGlmIFsgISAtZiAkUC9saWIvbGliZGF2MWQuYSBdOyB0aGVuCiAgICBjcHVmPSRhcmNoOyBbICRhcmNoID0gaTY4NiBdICYmIGNwdWY9eDg2CiAgICBjYXQgPiAvdG1wL2RhdjFkLSRhcmNoLmNyb3NzIDw8RU9GCltiaW5hcmllc10KYyA9ICckWC1nY2MnCmFyID0gJyRYLWFyJwpzdHJpcCA9ICckWC1zdHJpcCcKd2luZHJlcyA9ICckWC13aW5kcmVzJwpbaG9zdF9tYWNoaW5lXQpzeXN0ZW0gPSAnd2luZG93cycKY3B1X2ZhbWlseSA9ICckY3B1ZicKY3B1ID0gJyRhcmNoJwplbmRpYW4gPSAnbGl0dGxlJwpFT0YKICAgIHJtIC1yZiAvdG1wL2ItZGF2MWQtJGFyY2gKICAgIG1lc29uIHNldHVwIC90bXAvYi1kYXYxZC0kYXJjaCAkUy9kYXYxZCAtLWNyb3NzLWZpbGUgL3RtcC9kYXYxZC0kYXJjaC5jcm9zcyAtLXByZWZpeD0kUCAtLWxpYmRpcj1saWIgXAogICAgICAtLWJ1aWxkdHlwZT1yZWxlYXNlIC0tZGVmYXVsdC1saWJyYXJ5PXN0YXRpYyAtRGVuYWJsZV90b29scz1mYWxzZSAtRGVuYWJsZV90ZXN0cz1mYWxzZSA+L3RtcC9kYXYxZC0kYXJjaC5sb2cgMj4mMSBcCiAgICAgICYmIG5pbmphIC1DIC90bXAvYi1kYXYxZC0kYXJjaCBpbnN0YWxsID4+L3RtcC9kYXYxZC0kYXJjaC5sb2cgMj4mMSBcCiAgICAgIHx8IHsgdGFpbCAtMjAgL3RtcC9kYXYxZC0kYXJjaC5sb2c7IGV4aXQgMTsgfQogIGZpCiAgZWNobyAiPT0gJGFyY2ggbnZjb2RlYy9hbWYgaGVhZGVycyIKICBtYWtlIC1DICRTL252LWNvZGVjLWhlYWRlcnMgUFJFRklYPSRQIGluc3RhbGwgPi9kZXYvbnVsbAogIHJtIC1yZiAkUC9pbmNsdWRlL0FNRiAmJiBjcCAtciAkUy9BTUYvYW1mL3B1YmxpYy9pbmNsdWRlICRQL2luY2x1ZGUvQU1GCiAgZWNobyAiPT0gJGFyY2ggbGlidnBsIgogIFZQTD0wCiAgaWYgWyAhIC1mICRQL2xpYi9saWJ2cGwuYSBdOyB0aGVuCiAgICBybSAtcmYgL3RtcC9iLXZwbC0kYXJjaCAmJiBta2RpciAvdG1wL2ItdnBsLSRhcmNoICYmIGNkIC90bXAvYi12cGwtJGFyY2gKICAgIGlmIGNtYWtlICRTL2xpYnZwbCAtRENNQUtFX1NZU1RFTV9OQU1FPVdpbmRvd3MgLURDTUFLRV9DX0NPTVBJTEVSPSRYLWdjYyAtRENNQUtFX0NYWF9DT01QSUxFUj0kWC1nKysgXAogICAgICAgIC1EQ01BS0VfUkNfQ09NUElMRVI9JFgtd2luZHJlcyAtRENNQUtFX0lOU1RBTExfUFJFRklYPSRQIC1EQ01BS0VfQlVJTERfVFlQRT1SZWxlYXNlIFwKICAgICAgICAtREJVSUxEX1NIQVJFRF9MSUJTPU9GRiAtREJVSUxEX1RPT0xTPU9GRiAtREJVSUxEX0VYQU1QTEVTPU9GRiAtREJVSUxEX1RFU1RTPU9GRiAtRElOU1RBTExfRVhBTVBMRVM9T0ZGIFwKICAgICAgICAtRENNQUtFX0NYWF9GTEFHUz0iLXN0YXRpYy1saWJnY2MgLXN0YXRpYy1saWJzdGRjKysiID4vdG1wL3ZwbC0kYXJjaC5sb2cgMj4mMSBcCiAgICAgICYmIG1ha2UgLWo4ID4+L3RtcC92cGwtJGFyY2gubG9nIDI+JjEgJiYgbWFrZSBpbnN0YWxsID4+L3RtcC92cGwtJGFyY2gubG9nIDI+JjE7IHRoZW4KICAgICAgVlBMPTEKICAgIGVsc2UKICAgICAgZWNobyAibGlidnBsIGJ1aWxkIGZhaWxlZCwgUVNWIGRpc2FibGVkIChzZWUgL3RtcC92cGwtJGFyY2gubG9nKSIKICAgIGZpCiAgZWxzZQogICAgVlBMPTEKICBmaQogIGVjaG8gIj09ICRhcmNoIGZmbXBlZyIKICBRU1Y9IiI7IFsgJFZQTCA9IDEgXSAmJiBRU1Y9Ii0tZW5hYmxlLWxpYnZwbCAtLWVuYWJsZS1lbmNvZGVyPWgyNjRfcXN2LGhldmNfcXN2LGF2MV9xc3YiCiAgcm0gLXJmIC90bXAvYi1mZi0kYXJjaCAmJiBta2RpciAvdG1wL2ItZmYtJGFyY2ggJiYgY2QgL3RtcC9iLWZmLSRhcmNoCiAgJFMvZmZtcGVnL2NvbmZpZ3VyZSAtLWFyY2g9JGZhcmNoIC0tdGFyZ2V0LW9zPW1pbmd3MzIgLS1jcm9zcy1wcmVmaXg9JFgtIC0tcHJlZml4PSRQIFwKICAgIC0tcGtnLWNvbmZpZz1wa2ctY29uZmlnIC0tcGtnLWNvbmZpZy1mbGFncz0tLXN0YXRpYyAtLWVuYWJsZS1zdGF0aWMgLS1kaXNhYmxlLXNoYXJlZCBcCiAgICAtLWRpc2FibGUtZXZlcnl0aGluZyAtLWRpc2FibGUtcHJvZ3JhbXMgLS1kaXNhYmxlLWRvYyAtLWRpc2FibGUtbmV0d29yayAtLWRpc2FibGUtYXZkZXZpY2UgXAogICAgLS1kaXNhYmxlLWF2ZmlsdGVyIC0tZGlzYWJsZS1zd3Jlc2FtcGxlIC0tZGlzYWJsZS1wb3N0cHJvYyAtLWRpc2FibGUtZGVidWcgXAogICAgLS1lbmFibGUtZ3BsIC0tZW5hYmxlLWxpYngyNjQgLS1lbmFibGUtbGlib3B1cyAtLWVuYWJsZS1saWJkYXYxZCAtLWVuYWJsZS13MzJ0aHJlYWRzIFwKICAgIC0tZW5hYmxlLWZmbnZjb2RlYyAtLWVuYWJsZS1udmVuYyAtLWVuYWJsZS1hbWYgXAogICAgLS1lbmFibGUtZW5jb2Rlcj1saWJ4MjY0LGgyNjRfbnZlbmMsaGV2Y19udmVuYyxhdjFfbnZlbmMsaDI2NF9hbWYsaGV2Y19hbWYsYXYxX2FtZixsaWJvcHVzLGFhYyBcCiAgICAtLWVuYWJsZS1tdXhlcj1tcDQgLS1lbmFibGUtcHJvdG9jb2w9ZmlsZSAtLWVuYWJsZS1ic2Y9ZXh0cmFjdF9leHRyYWRhdGEgXAogICAgLS1lbmFibGUtZGVjb2Rlcj1oMjY0LGhldmMsYXYxLGxpYmRhdjFkLGxpYm9wdXMgLS1lbmFibGUtcGFyc2VyPWgyNjQsaGV2YyxhdjEsb3B1cyAkUVNWIFwKICAgIC0tZW5hYmxlLWQzZDExdmEgLS1lbmFibGUtaHdhY2NlbD1oMjY0X2QzZDExdmEsaGV2Y19kM2QxMXZhLGF2MV9kM2QxMXZhLGgyNjRfZDNkMTF2YTIsaGV2Y19kM2QxMXZhMixhdjFfZDNkMTF2YTIgXAogICAgLS1leHRyYS1jZmxhZ3M9Ii1JJFAvaW5jbHVkZSIgLS1leHRyYS1sZGZsYWdzPSItTCRQL2xpYiIgPi90bXAvZmYtJGFyY2gubG9nIDI+JjEgfHwgeyB0YWlsIC0yMCAvdG1wL2ZmLSRhcmNoLmxvZzsgZXhpdCAxOyB9CiAgZ3JlcCAtRSAiXihFbmFibGVkIGVuY29kZXJzfEV4dGVybmFsIGxpYnJhcmllcykiIC1BNiAvdG1wL2ZmLSRhcmNoLmxvZyB8IGhlYWQgLTIwIHx8IHRydWUKICBtYWtlIC1qOCA+Pi90bXAvZmYtJGFyY2gubG9nIDI+JjEgJiYgbWFrZSBpbnN0YWxsID4+L3RtcC9mZi0kYXJjaC5sb2cgMj4mMQogIHBrZy1jb25maWcgLS1zdGF0aWMgLS1saWJzIGxpYmF2Zm9ybWF0IGxpYmF2Y29kZWMgbGlic3dzY2FsZSBsaWJhdnV0aWwgb3B1cyBkYXYxZCA+ICRQL2xkZmxhZ3MudHh0CiAgY2F0ICRQL2xkZmxhZ3MudHh0CmRvbmUKZWNobyBGRl9PSwo=" | base64 -d > /tmp/build-ffmpeg.sh \
    && bash /tmp/build-ffmpeg.sh && rm -rf /tmp/b-* /tmp/*.log /tmp/build-ffmpeg.sh

# 登录 shell（SSH / 终端）可能重置 PATH
RUN ln -sf /usr/local/go/bin/go /usr/local/bin/go \
    && ln -sf /usr/local/go/bin/gofmt /usr/local/bin/gofmt \
    && printf 'export PATH=/usr/local/go/bin:/root/go/bin:$PATH\nexport GOPATH=/root/go\nexport GOTOOLCHAIN=local\nexport GOPROXY=https://goproxy.cn,direct\n' > /etc/profile.d/golang.sh \
    && chmod 0644 /etc/profile.d/golang.sh

# wine 中文字体：文泉驿正黑放进 wine 前缀并替换常用中文 / 界面字体，wine 里截图不再是方块字
RUN set -e; export WINEDEBUG=-all; \
    (/usr/lib/wine/wine64 wineboot -i >/dev/null 2>&1 || true); \
    /usr/lib/wine/wineserver -w || true; \
    mkdir -p /root/.wine/drive_c/windows/Fonts; \
    cp /usr/share/fonts/truetype/wqy/wqy-zenhei.ttc /root/.wine/drive_c/windows/Fonts/; \
    printf 'REGEDIT4\r\n\r\n[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows NT\\CurrentVersion\\FontSubstitutes]\r\n' > /tmp/f.reg; \
    for f in "Microsoft YaHei" "Microsoft YaHei UI" "SimSun" "MS Shell Dlg" "MS Shell Dlg 2" "Tahoma" "Segoe UI"; do \
        printf '"%s"="WenQuanYi Zen Hei"\r\n' "$f" >> /tmp/f.reg; done; \
    (/usr/lib/wine/wine64 regedit /tmp/f.reg >/dev/null 2>&1 || echo "警告：wine 字体替换未写入"); \
    /usr/lib/wine/wineserver -w || true; rm -f /tmp/f.reg

# Go 模块不预下载（构建上下文里没有 go.mod）；第一次 build.sh 时经 goproxy.cn 下载，约 1 分钟
WORKDIR /workspace
RUN go version && ls /root/ffbuild/out-x86_64/lib/libavcodec.a /root/ffbuild/out-i686/lib/libavcodec.a

WORKDIR /workspace
