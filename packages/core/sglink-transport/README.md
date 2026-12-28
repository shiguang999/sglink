<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-transport

QUIC 传输（`quinn`）：把互联帧经 QUIC 双向流承载，帧格式与 TCP 相同（`uleb128(len) ‖ CBOR`），
握手复用 `sglink-interconnect` 的 `InterconnectHello`。

- **层**：L1 · 传输与连接（**辅助**：仅 `sglink-ffi` 的 `cfg(unix)` 使用，未进 v7 主链路）。
- **判定**：保留或随互联下一期决定；新代码用 `sglink-rtc` / `sglink-flow`。

## 模块 / API

| 项 | 职责 |
|---|---|
| `server_endpoint` / `client_endpoint` | 自签证书的 QUIC server / client endpoint（局域网用；`ALPN = sglink-interconnect/1`） |
| `connect` / `accept` | 建连并返回 `QuicStream`（适配 `std::io::Read + Write`） |
| `handshake_initiator` / `handshake_responder` | 基于 `InterconnectHello` 的握手 |
| `write_link_message` / `read_link_message` | 经 QUIC 流收发 `LinkMessage`（复用 `sglink-interconnect::channel` 分帧） |
| `run` | 在共享多线程 runtime 上 `block_on`（同步 API 用） |
| `TransportError` | QUIC / IO / 证书 / 连接 / channel 错误 |

## 测试

```bash
cargo test -p sglink-transport
cargo run -p sglink-transport --example quic_probe -- listen 19587
# 另一终端：cargo run -p sglink-transport --example quic_probe -- connect 127.0.0.1:19587
```

`tests/quic_link.rs`：两端握手后经 QUIC 交换 clipboard / file 事件。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md) · [目录清理清单](../../../docs/ai/调研-目录清理清单.md)
- [连接与端口方案 v7](../../../docs/deploy/连接与端口方案-v7-四级回落.md)（L2/L4 主实现为 WebRTC，QUIC 不在当前回退链）
