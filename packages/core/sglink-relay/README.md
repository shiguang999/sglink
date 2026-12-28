<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-relay

**M1 遗留**的独立 TCP 中继（L3）：两端加入同一房间后双向转发字节流，附带设备发现目录与
信令信箱。

- **2026-12-27 更新（WP19a）**：本 crate 不再只是 M1 遗留——它现承载 **mxpyrd 原生中继协议**
  （`protocol.rs` + `mxpyrd.rs`），`sglink-server` 依赖它，默认**在 9585/TCP 上与 HTTP/WS 同端口复用**（首字节 `0x00` 分流）；
  旧 `Relay`（`SGLINK-JOIN` 行协议、19090 端口）仍保留给 `sglink-ui` 的旧 `link_service`，待 P4 退役。
  详见下文「WP19a：mxpyrd 原生中继协议」。

## 内容

| 项 | 说明 |
|---|---|
| `Relay` | `bind(addr)`、`spawn()`、`join`（`SGLINK-JOIN <房间号>` 配对两侧 TCP 流） |
| `register_device` / `lookup_device` | 设备目录（`DEFAULT_DIRECTORY_TTL_SECONDS = 180`） |
| `join_relay` | 客户端加入房间 |
| 信令信箱 | `SGLINK-SIGNAL` / 取信（`relay_pairing.rs` 覆盖） |
| 二进制 `sglink-relay` | `sglink-relay [监听地址]`（默认 `0.0.0.0:19090`，旧端口，不是 v7 的 9585） |

## 测试 / 运行

```bash
cargo test -p sglink-relay
cargo run -p sglink-relay -- 127.0.0.1:19090
```

`tests/relay_pairing.rs`（5 个）：房间配对双向转发、不同房间不配对、目录登记/查询/TTL、
信令信箱交换。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md) · [目录清理清单](../../../docs/ai/调研-目录清理清单.md)

---

## WP19a：mxpyrd 原生中继协议（2026-12-27）

按用户要求，v8 的**自研 TCP 中继协议**改为**忠实移植** `desk-gitea-demo/mxpyrd`（Go）的
`internal/transport` 帧协议——不再自己设计。移植结果放在本 crate：

| 文件 | 内容 |
|---|---|
| `src/protocol.rs` | 帧定义 1:1 复刻 `frame.go`：`maxFrame = 64 KiB`、4 字节大端长度前缀、JSON 字段 `t/key/sid/mode/ufrag/pwd/cand/msg/ver/id/room/pub/ts/sig/addr/tok/n/max/acc`、Go `omitempty` 语义、`PROTO_VERSION = 2` |
| `src/mxpyrd.rs` | 完整状态机：`request-id`→`id`（ID 注册表，9 位数字）、`register`→`registered`、`connect`→`incoming`→`accept`→`paired`、`relay`/`relay-ack` 切裸字节管道、v2 `relay-to{addr,tok}`/`join{v|h,tok}`（HMAC 票据 `sid.exp.mac`）、`status{n,max,ver}` 负载上报、`ping`/`pong`、`error{msg}`、`access` HMAC、ed25519 `pub/ts/sig` 验签、`relay_only` 节点、会话上限 |
| `examples/mxpyrd_relay_e2e.rs` | Rust 客户端完整冒烟：status 探测 + register→connect→paired→relay 字节回显 |
| `tests/mxpyrd_relay.rs` | **14 个**端到端测试（64 KiB 上限、配对超时、room busy、cap、3 并发隔离、relay-to/join 跨中继、access 闸门…） |

**运行方式**（v8 起，中继内嵌在 `sglink-server` 进程里，默认**复用 9585/TCP**）：

```bash
sglink-server --role all ... --bind-relay-tcp same   # 默认：9585/TCP 同端口按首字节 0x00 分流
cargo run -p sglink-relay --example mxpyrd_relay_e2e -- 127.0.0.1:9585 demo-room
# 也可另起独立监听：--bind-relay-tcp 0.0.0.0:9586；`off` 关闭
```

- `SGLINK_BIND_RELAY_TCP` 等价于 `--bind-relay-tcp`；`SGLINK_RELAY_MAX_SESSIONS` 设并发上限（0=不限）。
- 独立二进制 `sglink-relay <addr>` 仍可把同一状态机当作独立中继跑（默认 `0.0.0.0:19090` 旧端口），
  `SGLINK_RELAY_PROTO=mxpyrd|legacy` 选择协议（默认 mxpyrd；legacy 为旧 `SGLINK-JOIN` 行协议）。
- **9585/TCP 的 `GET /relay?token=…`（WebSocket）与 `POST /api/relay-token` 是 legacy 兼容层**：
  原生 mxpyrd 帧默认走 **9585/TCP**（与 HTTP/WS 同端口，首字节 0x00 分流）；两者共享
  `RelayLoad`（WS 会话在 `status.n` 里计 1 次）。`sglink-flow` 的 L3 客户端已迁到该
  mxpyrd 原生帧（默认 auto，失败回退旧 WS；见 `packages/core/sglink-flow/README.md` §4.3/§5.2），
  Web / Android 仍在旧路径（下一波）。`sglink-server --legacy-relay off` 可关闭旧 WS 与
  token 端点（返回 410）；mxpyrd 与 `/ws` 不受影响。

### 与 Go 实现的已知差异

- 传输载体不同：Go 直接监听裸 TCP；我们默认把它挂在 `sglink-server` 的 9585/TCP 同端口
  （首字节 `0x00` 分流，其余 HTTP/WS），也可 `--bind-relay-tcp 0.0.0.0:9586` 独立监听或
  `off` 关闭（见 `docs/ai/计划-v8-实施计划.md`）。
- `access` 仅校验 HMAC（`SGLINK_RELAY_ACCESS_KEY`）；`relay_nodes` 列表由 `SGLINK_RELAY_NODES` 提供。
- 日志走 `eprintln!`（`[mxpyrd] …`），不是 Go 的 slog。
