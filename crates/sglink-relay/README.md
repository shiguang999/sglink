<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-relay

**M1 遗留**的独立 TCP 中继（L3）：两端加入同一房间后双向转发字节流，附带设备发现目录与
信令信箱。

- **冻结**：v7 主实现是 `sglink-server` 内嵌 relay（端口 9585）；**新代码不要引用本 crate**。
  仅 `sglink-ui` 的旧 `link_service` 路径仍在用，待 P4 退役。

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

- [架构总览与目录规范](../../docs/架构总览与目录规范.md) · [ADR-0005](../../docs/adr/0005-工作区目录与命名规范.md) · [目录清理清单](../../docs/调研-目录清理清单.md)
