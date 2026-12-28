# 调研：coturn multiplex-peer IPv4+IPv6 同号 9586/UDP 实测（C 方案）

> 任务：**WP7h / task-14**。日期：**2026-12-25**（任务标注；原始日志时间为 UTC `2026-12-24T14:26–14:34`，即 CST `2026-12-24 22:26–22:34`）。
> 相关：[连接与端口方案-v7-四级回落.md](../deploy/连接与端口方案-v7-四级回落.md) · [端口规划-v6-9585-简化方案.md](../deploy/端口规划-v6-9585-简化方案.md) §9–§11 · [deploy/coturn/README.md](../../deploy/coturn/README.md) · [deploy/coturn/turnserver.conf.example](../../deploy/coturn/turnserver.conf.example)
> 产出：[`deploy/coturn/coturn-multiplex-peer-same-port.patch`](../../deploy/coturn/coturn-multiplex-peer-same-port.patch)、本文件、README 更新、示例配置修正。

## 0. 结论（先看）

**C 方案（IPv4+IPv6 同号 9586/UDP）在 Linux 上实测通过**：

- 补丁后，`--multiplex-peer --multiplex-peer-port=19586 --relay-threads=1` + `relay-ip=127.0.0.1` + `relay-ip=::1`：
  `ss -ulnp` 显示 `127.0.0.1:19586`（v4）与 `[::1]:19586`（v6）两个 socket 绑定**同一个端口号**，**没有 19587**。
- `turnutils_uclient`（IPv4 与 IPv6 各一次）均完成 TURN Allocate + ChannelBind + **5/5 包中继、0 丢包**；`XOR-RELAYED-ADDRESS` 分别是 `127.0.0.1:19586` 和 `::1:19586`。
- 只配 IPv4 `relay-ip` 时，只 bind 1 个 v4 中继 socket（不会多开 v6）。
- stock（未打补丁）：`relay-ip=127.0.0.1 + ::1` 会 bind `127.0.0.1:19586` 与 `[::1]:19587` 两个端口（对照成立）。
- **`IPV6_V6ONLY` 必须显式设**：4.19.2 的 `addr_bind()` 对所有 `AF_INET6` socket 强制 `IPV6_V6ONLY=0`。只改端口公式时，`relay-ip=0.0.0.0 + ::` 通配场景下 v6 `bind()` 会失败（errno=98）；补丁显式 `IPV6_V6ONLY=1` 并绕过 `addr_bind()` 直接 `bind()` 后，通配场景也通过。
- 4.19.2 的 `multiplex-peer` **只在 Linux 编译/启用**（`src/apps/relay/netengine.c` 的 `#if defined(__linux__)`）；**macOS 本机构建里 `--multiplex-peer` 不生效**（静默退回标准端口池）。本次实测在 Docker `debian:bookworm-slim`（Linux 6.10）内完成。

**未验证 / 未决**：公网云主机与安全组放行、真实浏览器 WebRTC（relay-only）、多会话并发/压测、长时间稳定性、coturn 升级后的补丁 rebase（见 §6）。

---

## 1. 背景与目标

`docs/deploy/端口规划-v6-9585-简化方案.md` §9–§11 的结论：

- 9585/UDP = STUN + TURN 控制；9586/UDP = TURN 中继（`--multiplex-peer`）。
- stock coturn 4.19.2 的 `multiplex-peer` 端口公式是 `IPv4 = base + thread_id*2`、`IPv6 = IPv4 + 1`；IPv4+IPv6 同时开时 = **9586 + 9587 两个端口**。
- 你选了 **C 方案**：中继只开 1 个端口号 **9586/UDP**，IPv4 和 IPv6 都走它；需要给 coturn 打小补丁。

本任务要回答：

1. 给 coturn 4.19.2 打「v4/v6 同号」补丁后，能否在 1 个 relay 线程下让 IPv4 与 IPv6 socket **同时绑定 9586/UDP**？
2. IPv6 socket 是否需要 `IPV6_V6ONLY`（不设会怎样）？
3. 打完补丁的 TURN 服务能否真正完成 allocation 与中继转发（v4 与 v6）？

---

## 2. 环境

| 项 | 值 |
|---|---|
| 宿主 | macOS 12.6.9 (21G726)，x86_64（Intel Mac Pro） |
| 容器运行时 | Docker Desktop 28.1.1；容器内 `Linux 6.10.14-linuxkit` |
| 源码 | `git clone --depth 1 --branch 4.19.2 https://github.com/coturn/coturn`；commit `32d62f3be6180bd9e870e5d5bb4c047075b4627c`，`git describe` = `4.19.2` |
| 实测容器 | `debian:bookworm-slim`；gcc 12.2.0、cmake 3.25.1、libevent-dev 2.1.12-stable、libssl-dev 3.0.22、libmicrohttpd-dev 0.9.75、libsqlite3-dev 3.40.1、iproute2（`ss`） |
| 临时端口 | **19585/UDP** = TURN 控制；**19586/UDP** = TURN 中继；19999/UDP = `turnutils_peer` 测试对端 |
| 未触碰 | 本机既有 `turnserver -c /tmp/turnserver-sglink.conf`（PID 43364，TCP/UDP 3480）；9585/9586 端口；`/tmp/turnserver-sglink.conf` |

> 测试全部在容器内回环地址（`127.0.0.1` / `::1`）进行，容器未发布任何端口到宿主；宿主 19585/19586 上始终没有监听。

---

## 3. 源码与补丁

### 3.1 stock 4.19.2 的行为（源码阅读）

`src/apps/relay/ns_ioalib_engine_impl.c` → `init_multiplex_peer()`：

```c
/*
 * Port formula (no two threads clash):
 *   IPv4 = base_port + thread_id * 2
 *   IPv6 = base_port + thread_id * 2 + 1
 */
const uint32_t port_v4_calc = (uint32_t)base_port + (uint32_t)thread_id * 2u;
const uint32_t port_v6_calc = port_v4_calc + 1u;
```

`mp_open_socket()` 调 `bind_ioa_socket()` → `addr_bind()`（`src/apps/common/apputils.c`）：

```c
} else if (addr->ss.sa_family == AF_INET6) {
  const int off = 0;
  setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, (const void *)&off, sizeof(off));
  do {
    ret = bind(fd, (const struct sockaddr *)addr, sizeof(struct sockaddr_in6));
  } while (ret < 0 && socket_eintr());
}
```

两个关键点：

1. 端口公式把 v6 固定到 v4+1（所以 stock 开 IPv6 就多占 9587/UDP）。
2. `addr_bind()` **无条件把 IPv6 socket 设为 `IPV6_V6ONLY=0`（dual-stack）**；同号时 `[::]:PORT` 会试图占用 IPv4 的 PORT，与 `0.0.0.0:PORT` 冲突。

另：`src/apps/relay/netengine.c` 中调用 `init_multiplex_peer()` 以及端口范围校验都在 `#if defined(__linux__)` 内；macOS 构建下这段代码不存在（`--multiplex-peer` 只是被解析、不生效）。

### 3.2 补丁设计

文件：`deploy/coturn/coturn-multiplex-peer-same-port.patch`（`git diff` 格式，4 个文件，+95/−38）。

1. **同号公式（每线程 1 个端口号）** — `ns_ioalib_engine_impl.c`
   ```c
   const uint32_t port_v4_calc = (uint32_t)base_port + (uint32_t)thread_id;
   const uint32_t port_v6_calc = port_v4_calc;
   ```
   （多线程时 thread 0 → base+0、thread 1 → base+1 …，每个端口号上 v4+v6 两个 socket；`relay-threads=1` 时就是 base 一个端口号。）
2. **显式 `IPV6_V6ONLY=1` + 直接 bind** — `ns_ioalib_engine_impl.c`
   - `mp_open_socket()` 在创建 socket 后、bind 前对 `AF_INET6` 执行
     `setsockopt(s->fd, IPPROTO_IPV6, IPV6_V6ONLY, &on /* 1 */, sizeof(on))`；
   - 新增 `mp_bind_socket()`：直接 `bind()`（循环处理 `EINTR`）并设置 `s->bound` / `s->local_addr` / `s->local_addr_known`，**不走 `addr_bind()`**（否则 V6ONLY 会被重置回 0）。
3. **端口范围校验 / 启动日志** — `netengine.c`
   `top = base + n - 1`（原来 `base + n*2 - 1`）；日志 `(IPv4+IPv6 share each port)`。
4. **`--help` 文本** — `mainrelay.c`：端口布局、`Total port numbers consumed = relay_threads`。
5. **coturn 自带文档** — `docs/multiplex-peer.md`：端口公式、示例表、防火墙端口数、限制表同步为同号布局。

> 补丁**不包含** macOS 启用 multiplex-peer 的改动；它是针对 Linux 生产环境的同号补丁。macOS 上的 `#if defined(__linux__)` 限制见 §6。

### 3.3 apply 校验

在干净的 4.19.2 worktree 上：

```bash
cd /tmp/coturn-nov6only            # clean 4.19.2 worktree
git apply --check /path/to/deploy/coturn/coturn-multiplex-peer-same-port.patch
# → 无输出，退出码 0（OK）
git apply /path/to/deploy/coturn/coturn-multiplex-peer-same-port.patch
# → OK；git diff --stat: 4 files changed, 95 insertions(+), 38 deletions(-)
```

也可以用 `patch -p1 < deploy/coturn/coturn-multiplex-peer-same-port.patch`（从 coturn 源码根目录）。

---

## 4. 构建

### 4.1 macOS 本机（试过，未用于功能实测）

- 本机有 cmake 4.1.2、libevent 2.1.13、OpenSSL；**缺 libmicrohttpd**（4.19.2 非 FUZZER 构建强制需要，Prometheus 模块）。
- 处理：下载 `libmicrohttpd-1.0.11.tar.gz` 到 `/tmp`，`./configure --prefix=/tmp/coturn-deps --disable-https --disable-doc --disable-examples --disable-tests` + `make install`；然后
  `cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH="/tmp/coturn-deps;/usr/local" -DBUILD_TESTING=OFF && cmake --build build -j8` → 编译成功（`build/bin/turnserver`、`turnutils_uclient` 等）。
- **但 macOS 构建不能验证 multiplex-peer**：`netengine.c` 里 `init_multiplex_peer()` 的调用在 `#if defined(__linux__)` 内。本机 Homebrew 4.19.2 的二进制同样不含 `multiplex-peer: %u thread(s), port range ...` 这条 Linux-only 日志字符串（`strings` 检查）。
- 补丁后源码在 macOS 也重新编译通过（`cmake --build build -j8` → `Built target turnserver`），但该二进制仍不会启用 multiplex-peer。
- 结论：macOS 本机仅用于确认「源码可编译」；**功能实测放到 Linux 容器**。

### 4.2 Linux 容器（正式实测的构建）

```bash
docker run -d --name coturn-mp-test2 \
  -v /tmp/coturn-src:/src -v /tmp/coturn-test:/test \
  debian:bookworm-slim sleep infinity

docker exec coturn-mp-test2 sh -c '
  apt-get update &&
  DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    cmake pkg-config libevent-dev libssl-dev libmicrohttpd-dev libsqlite3-dev \
    build-essential iproute2'

# /tmp/coturn-src 已 git apply 补丁
docker exec coturn-mp-test2 sh -c '
  cd /src &&
  cmake -S . -B build-linux -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF &&
  cmake --build build-linux -j$(nproc)'
# 产物：/src/build-linux/bin/{turnserver,turnutils_uclient,turnutils_peer,turnadmin,...}
```

构建坑：

- **OpenSSL 3 必需**：4.19.2 的 `mainrelay.h` `#include <openssl/decoder.h>`；先在 `debian:bullseye`（OpenSSL 1.1.1）试编失败，换 `bookworm`（OpenSSL 3.0.22）通过。
- **libmicrohttpd 必需**（非 FUZZER 构建），即使运行时不启用 Prometheus。
- 源码已同时保留 stock 构建与补丁后构建的过程（先 stock 构建并测对照，再打补丁重建）。

---

## 5. 实测

### 5.1 测试配置

`/tmp/coturn-test/patched-dual.conf`（`relay-ip` 按用例增减；其余相同）：

```ini
listening-ip=127.0.0.1
listening-port=19585
no-tcp
no-tls
fingerprint
relay-ip=127.0.0.1
relay-ip=::1
multiplex-peer
multiplex-peer-port=19586
relay-threads=1
lt-cred-mech
allow-loopback-peers
userdb=/test/turndb
realm=sglink
simple-log
log-file=/test/patched-dual.log
verbose
```

说明：

- `allow-loopback-peers` **仅回环测试需要**（否则 CHANNEL_BIND 报 `403 Forbidden IP`）；生产不要开。
- **必须显式 `lt-cred-mech`（或 `use-auth-secret`）**：只写 `userdb=` 时 4.19.2 默认 `TURN_CREDENTIALS_NONE`，会匿名放行（日志 `username=<>`）；加上后日志为 `user <testuser>`。
- 用户库：`turnadmin -a -b /test/turndb -u testuser -p testpass -r sglink`。
- `turnutils_uclient` 要加 `-c --no-even-port`：`multiplex-peer` 不支持 EVEN-PORT（`create_relay_ioa_sockets` 会拒绝，返回 508/400）。

### 5.2 用例矩阵

| # | 构建 | `relay-ip` | 期望 | 实测 `ss -ulnp`（节选） | 结果 |
|---|---|---|---|---|---|
| 1 | **stock**（未打补丁） | 127.0.0.1 + ::1 | 19586(v4) + 19587(v6) | `127.0.0.1:19586`、`[::1]:19587` | ✅ 对照成立 |
| 2 | 补丁 | 127.0.0.1 | 只 1 个 v4 中继端口 | `127.0.0.1:19586`（无 v6） | ✅ |
| 3 | 补丁 | 127.0.0.1 + ::1 | **同端口 v4+v6** | `127.0.0.1:19586` + `[::1]:19586` | ✅ **核心** |
| 4 | 补丁 | 0.0.0.0 + :: | 通配同端口 v4+v6 | `0.0.0.0:19586` + `[::]:19586` | ✅ |
| 5 | 补丁，`relay-threads=2` | 127.0.0.1 + ::1 | 19586、19587 各 v4+v6 | 19586/19587 各 v4+v6 | ✅ |
| 6 | **仅改公式**（无 V6ONLY） | 0.0.0.0 + :: | （预期冲突） | 只有 `0.0.0.0:19586`；v6 bind errno=98 | ✅ 证明 V6ONLY hunk 必要 |
| 7 | 补丁 | 127.0.0.1 + ::1 | TURN v4 分配/中继 | relay `127.0.0.1:19586`；5/5；0 丢包 | ✅ |
| 8 | 补丁（+`listening-ip=::1`） | 127.0.0.1 + ::1 | TURN v6 分配/中继 | relay `::1:19586`；5/5；0 丢包 | ✅ |

### 5.3 用例 1：stock 对照（IPv4+IPv6 → 两端口）

启动：`turnserver -c /test/linux-stock.conf`（stock 构建，`relay-ip=127.0.0.1` + `::1`）。

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=1999,fd=14))
UNCONN 0      0          127.0.0.1:19586      0.0.0.0:*    users:(("turnserver",pid=1999,fd=12))
UNCONN 0      0              [::1]:19587         [::]:*    users:(("turnserver",pid=1999,fd=13))
```

```text
multiplex-peer: 1 thread(s), port range 19586-19587 (IPv4+IPv6 per thread)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19587
```

→ 与 v6 §10 一致：**stock 要 IPv6 就多占一个 9587/UDP**。

### 5.4 用例 2：补丁后只配 IPv4 relay-ip → 只 bind 1 个中继端口

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=2254,fd=13))
UNCONN 0      0          127.0.0.1:19586      0.0.0.0:*    users:(("turnserver",pid=2254,fd=12))
```

```text
multiplex-peer: 1 thread(s), port range 19586-19586 (IPv4+IPv6 share each port)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
```

→ 没有 v6 socket；IPv4-only 仍是单端口。

### 5.5 用例 3：补丁后 IPv4+IPv6 同号（核心）

`relay-ip=127.0.0.1` + `relay-ip=::1`，`relay-threads=1`：

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=2294,fd=14))
UNCONN 0      0          127.0.0.1:19586      0.0.0.0:*    users:(("turnserver",pid=2294,fd=12))
UNCONN 0      0              [::1]:19586         [::]:*    users:(("turnserver",pid=2294,fd=13))
```

```text
multiplex-peer: 1 thread(s), port range 19586-19586 (IPv4+IPv6 share each port)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19586
```

→ **127.0.0.1:19586 与 [::1]:19586 同端口号；19587 没有打开**。两个独立 socket（fd 12 / 13），各自 demux 表。

### 5.6 用例 4：通配 `relay-ip=0.0.0.0` + `::`

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=2395,fd=14))
UNCONN 0      0            0.0.0.0:19586      0.0.0.0:*    users:(("turnserver",pid=2395,fd=12))
UNCONN 0      0               [::]:19586         [::]:*    users:(("turnserver",pid=2395,fd=13))
```

```text
multiplex-peer: thread 0 IPv4 socket bound to 0.0.0.0:19586
multiplex-peer: thread 0 IPv6 socket bound to :::19586
```

→ 说明 `IPV6_V6ONLY=1` 生效：否则 `[::]:19586` 会与 `0.0.0.0:19586` 冲突（见用例 6）。

### 5.7 用例 5：`relay-threads=2`（同号公式多线程）

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=3059,fd=21))
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=3059,fd=20))
UNCONN 0      0          127.0.0.1:19586      0.0.0.0:*    users:(("turnserver",pid=3059,fd=12))
UNCONN 0      0          127.0.0.1:19587      0.0.0.0:*    users:(("turnserver",pid=3059,fd=18))
UNCONN 0      0              [::1]:19585         [::]:*    users:(("turnserver",pid=3059,fd=22))
UNCONN 0      0              [::1]:19585         [::]:*    users:(("turnserver",pid=3059,fd=23))
UNCONN 0      0              [::1]:19586         [::]:*    users:(("turnserver",pid=3059,fd=17))
UNCONN 0      0              [::1]:19587         [::]:*    users:(("turnserver",pid=3059,fd=19))
```

```text
multiplex-peer: 2 thread(s), port range 19586-19587 (IPv4+IPv6 share each port)
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19586
multiplex-peer: thread 1 IPv4 socket bound to 127.0.0.1:19587
multiplex-peer: thread 1 IPv6 socket bound to ::1:19587
```

→ 2 线程 → 2 个端口号（19586、19587），每个端口号上 v4+v6 各一个 socket。**默认部署仍建议 `relay-threads=1` → 只占 9586 一个端口号**。

### 5.8 用例 7：TURN 分配 + 中继（IPv4）

启动对端与客户端（均在容器内）：

```bash
turnutils_peer -L 127.0.0.1 -p 19999 -v
turnutils_uclient -u testuser -w testpass -p 19585 -n 5 -m 1 -c --no-even-port \
  -e 127.0.0.1 -r 19999 -v 127.0.0.1
```

`turnutils_uclient` 输出（节选）：

```text
INFO IPv4. Connected from: 127.0.0.1:34788
INFO IPv4. Connected to: 127.0.0.1:19585
INFO allocate sent
INFO allocate response received:
INFO success
INFO IPv4. Received relay addr: 127.0.0.1:19586
...
INFO IPv4. Received relay addr: 127.0.0.1:19586
...
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO start_mclient: tot_send_bytes ~ 500, tot_recv_bytes ~ 500
INFO Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
```

服务端日志（节选）：

```text
realm <sglink> user <testuser>: incoming packet ALLOCATE processed, success (session ...0001)
allocation new, realm=<sglink>, username=<testuser>, lifetime=777 (session ...0002)
realm <sglink> user <testuser>: incoming packet CHANNEL_BIND processed, success (session ...0002)
realm <sglink> user <testuser>: incoming packet CREATE_PERMISSION processed, success (session ...0002)
```

→ 鉴权通过、Allocate 成功、`XOR-RELAYED-ADDRESS = 127.0.0.1:19586`（就是共享中继端口）、ChannelBind 成功、5/5 包双向中继、0 丢包。
（同一 `uclient` 进程内出现 2 个 allocation，都拿到 127.0.0.1:19586 —— 共享端口可同时服务多个 allocation；大规模并发未压测。）

### 5.9 用例 8：TURN 分配 + 中继（IPv6）

在 `listening-ip` 里加上 `::1`（`listening-ip=127.0.0.1` + `listening-ip=::1`），其余同上：

```bash
turnutils_peer -L ::1 -p 19999 -v
turnutils_uclient -x -u testuser -w testpass -p 19585 -n 5 -m 1 -c --no-even-port \
  -e ::1 -r 19999 -v ::1
```

`turnutils_uclient` 输出（节选）：

```text
INFO IPv6. Connected from: ::1:35394
INFO IPv6. Connected to: ::1:19585
INFO allocate sent
INFO allocate response received:
INFO success
INFO IPv6. Received relay addr: ::1:19586
...
INFO IPv6. Received relay addr: ::1:19586
...
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO start_mclient: tot_send_bytes ~ 500, tot_recv_bytes ~ 500
INFO Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
```

→ IPv6 控制面 + IPv6 relay 都走 `::1`；relay 地址 `::1:19586` 与 IPv4 relay `127.0.0.1:19586` **同一个端口号**；5/5 包中继成功。

### 5.10 用例 6：只改公式、不加 V6ONLY 的对照（证明 V6ONLY 必要）

在干净 4.19.2 worktree 上只应用「同号公式」这一处改动（不设 `IPV6_V6ONLY`、继续走 `addr_bind()`），构建 `nov6only` 变体。

**通配 `relay-ip=0.0.0.0 + ::`**：

```text
multiplex-peer: thread 0 IPv4 socket bound to 0.0.0.0:19586
WARNING Trying to bind fd 13 to <[::]:19586>: errno=98
ERROR multiplex-peer: bind() failed for :::19586
```

```text
$ ss -ulnp | grep -E '1958[0-9]'
UNCONN 0      0          127.0.0.1:19585      0.0.0.0:*    users:(("turnserver",pid=2977,fd=13))
UNCONN 0      0            0.0.0.0:19586      0.0.0.0:*    users:(("turnserver",pid=2977,fd=12))
```

→ v6 `bind()` 失败（`errno=98` = `EADDRINUSE`）；只有 v4 中继可用。**所以 V6ONLY hunk 是必需的**（至少对通配 relay-ip）。

**具体地址 `relay-ip=127.0.0.1 + ::1`**（同一 nov6only 变体）：

```text
multiplex-peer: thread 0 IPv4 socket bound to 127.0.0.1:19586
multiplex-peer: thread 0 IPv6 socket bound to ::1:19586
```

→ 绑定具体地址时可能“碰巧”不冲突（`::1` 与 `127.0.0.1` 是不同地址），但这依赖地址选择；补丁显式设 v6-only 才是可靠做法（并避免 IPv4-mapped 歧义）。

### 5.11 配置兼容性发现（4.19.2）

在测试原 `turnserver.conf.example` 时观察到：

- `no-dtls` **不是 4.19.2 的合法选项**：日志 `WARNING Bad configuration format: no-dtls`。DTLS 默认就是关闭的（只有 `--dtls` 才开），该行应删除。
- `no-cli` 已弃用：日志 `ERROR no-cli option is deprecated, see --cli`（进程仍能启动，但会打 ERROR）。应改为 `cli=no`（实测被接受、无报错）。
- 已同步修正 `deploy/coturn/turnserver.conf.example`（删除 `no-dtls`，`no-cli` → `cli=no`，补 IPv6 同号注释）。

---

## 6. 结论、限制与未决

### 6.1 结论

1. **C 方案成立**：补丁后 `relay-threads=1` → 只占 **1 个端口号**；IPv4 与 IPv6 socket 同时绑定该端口（`127.0.0.1:19586` + `[::1]:19586`，或通配 `0.0.0.0:19586` + `[::]:19586`）。
2. 只配 IPv4 `relay-ip` → 只 bind 1 个 v4 中继 socket（A 方案行为不变）。
3. v4/v6 的 TURN Allocate 都返回同号 relay 地址，且 ChannelBind + 5/5 包中继成功、0 丢包。
4. 多线程下每线程 1 个端口号（`relay-threads=N` → base..base+N−1，每个端口 v4+v6）。
5. 必须同时改 `IPV6_V6ONLY`（并绕过 `addr_bind()`），否则通配 relay-ip 时 v6 bind 失败。

### 6.2 限制

- 4.19.2 的 `multiplex-peer` 是**非标准扩展**，且**只在 Linux 生效**（`#if defined(__linux__)`）；macOS 本机构建/Homebrew 二进制上 `--multiplex-peer` 会被静默忽略（仍按标准端口池分配）。本补丁是 Linux 生产补丁。
- 补丁是对 **4.19.2**（commit `32d62f3`）的本地 fork 改动：升级 coturn 需重打/适配；如要长期维护建议给上游提 PR。
- 回环测试用了 `allow-loopback-peers`（生产不要开）、`lt-cred-mech` + SQLite 用户库（生产用 `use-auth-secret` REST 鉴权；本次未测 `use-auth-secret` 路径，但鉴权机制与 multiplex-peer 无关）。
- `turnutils_uclient` 是测试工具，不是 WebRTC；本次没有用浏览器验证 ICE/DTLS-SRTP 走 relay 候选。

### 6.3 未验证 / 未决

- **公网服务器实测**：真实公网 IPv4/IPv6 地址、`external-ip`、云安全组/防火墙 IPv4+IPv6 UDP 9586 放行、`tcpdump` 抓包确认。
- **浏览器 WebRTC relay-only**（Chrome/Chromium `iceTransportPolicy=relay`）端到端；`XOR-RELAYED-ADDRESS` 在 `external-ip` 下的映射。
- **并发/性能**：多客户端、多 allocation 长时间跑、单 relay 线程 CPU/吞吐；`--multiplex-peer-max-peers=256` 上限行为。
- **混合场景**：只 IPv4 客户端 + 仅 IPv6 relay 等边界；多 relay-ip（多个 v4 地址）时的行为（代码只取第一个 v4/v6 socket，未改）。
- **升级兼容**：coturn 4.19.3+/master 是否改动 `init_multiplex_peer()`/`addr_bind()`；需重新 rebase。
- `--use-auth-secret`（REST 凭据）路径在 multiplex-peer 下的实测。

---

## 7. 复现步骤（TL;DR）

```bash
# 1) 源码 + 补丁
git clone --depth 1 --branch 4.19.2 https://github.com/coturn/coturn /tmp/coturn-src
cd /tmp/coturn-src
git apply /path/to/sglink/deploy/coturn/coturn-multiplex-peer-same-port.patch

# 2) Linux 构建（需 OpenSSL 3 + libmicrohttpd + libevent）
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF
cmake --build build -j

# 3) 测试配置（示例；端口 19585/19586）
#    listening-ip=127.0.0.1, listening-port=19585, no-tcp, no-tls,
#    relay-ip=127.0.0.1, relay-ip=::1, multiplex-peer, multiplex-peer-port=19586,
#    relay-threads=1, lt-cred-mech, allow-loopback-peers, userdb=..., realm=sglink

# 4) 启动 + 看同号绑定
./build/bin/turnserver -c /tmp/coturn-test/patched-dual.conf &
ss -ulnp | grep -E '1958[0-9]'     # 期望 127.0.0.1:19586 + [::1]:19586

# 5) TURN allocation + 中继（v4 / v6）
./build/bin/turnutils_peer -L 127.0.0.1 -p 19999 -v &
./build/bin/turnutils_uclient -u testuser -w testpass -p 19585 -n 5 -m 1 -c \
  --no-even-port -e 127.0.0.1 -r 19999 -v 127.0.0.1
./build/bin/turnutils_peer -L ::1 -p 19999 -v &
./build/bin/turnutils_uclient -x -u testuser -w testpass -p 19585 -n 5 -m 1 -c \
  --no-even-port -e ::1 -r 19999 -v ::1
```

---

## 8. 清理与未触碰声明

- 测试容器 `coturn-mp-test`（bullseye，仅试依赖）与 `coturn-mp-test2`（bookworm，正式实测）已 `docker rm -f`；容器内 turnserver / turnutils_peer 随之结束。
- 宿主上：测试期间未在 19585/19586 启动任何进程；本机既有 turnserver（PID 43364，3480）未被停止或改配置；`/tmp/turnserver-sglink.conf` 未被修改；9585/9586 未被占用。
- 保留的复核材料（/tmp，非仓库）：`/tmp/coturn-src`（已打补丁的源码 + `build/`、`build-linux/`）、`/tmp/coturn-test/`（配置与日志）；临时 worktree `/tmp/coturn-nov6only` 与 `/tmp/coturn-test/nov6only`（nov6only 变体构建）已删除。
- 未 commit / 未 push（由 lead 统一提交）。

## 9. 原始证据文件（测试机 /tmp/coturn-test）

| 文件 | 内容 |
|---|---|
| `linux-stock.log` | stock 4.19.2：`port range 19586-19587`；`IPv4 19586` / `IPv6 19587` |
| `patched-v4only.log` | 补丁：仅 v4 relay-ip → 只 bind 19586 v4 |
| `patched-dual.log` | 补丁：v4+v6 → `127.0.0.1:19586` + `[::1]:19586` |
| `patched-dual6.log` | 补丁 + `listening-ip=::1`（v6 控制面） |
| `patched-wildcard.log` | 补丁：`0.0.0.0:19586` + `[::]:19586` |
| `patched-2threads.log` | 补丁，`relay-threads=2` → 19586/19587 各 v4+v6 |
| `nov6-wildcard.log` | 仅公式变体：`bind() failed for :::19586`（errno=98） |
| `nov6-dual.log` | 仅公式变体 + 具体地址：`127.0.0.1:19586` + `[::1]:19586` |
| `uclient-stock.out` | stock：v4 allocation/中继成功（5/5，0 丢包） |
| `uclient-patched-v4.out` | 补丁：v4 relay `127.0.0.1:19586`，5/5，0 丢包 |
| `uclient-patched-v6.out` | 补丁：v6 relay `::1:19586`，5/5，0 丢包 |
