<!-- SPDX-License-Identifier: MPL-2.0 -->

# sglink-proto

SgLink 线协议 v0（**L0**）：设备 ID、消息表、CBOR 信封、长度前缀分帧、配对原语与视频包。

> **许可：MPL-2.0**（派生自 NectarLink protocol，文件级；许可登记见 [`LICENSE-files-inventory.md`](../../../LICENSE-files-inventory.md)）。
> 规格：[docs/dev/protocol/v0.md](../../../docs/dev/protocol/v0.md) · golden 向量：[docs/dev/protocol/golden/](../../../docs/dev/protocol/golden/)。

## 模块

| 模块 | 职责 |
|---|---|
| `frame` | `uleb128` 长度前缀分帧：`encode_frame` / `decode_frame` / `read_frame` / `write_frame`（`MAX_FRAME_LEN`） |
| `envelope` | CBOR 信封 `Envelope` |
| `messages` | 消息类型表（协议表；按主题增量维护） |
| `pairing` | 配对 URI / 配对流程原语 |
| `video` | 视频包头 `VideoPacket`、`PacketKind`、`MAX_VIDEO_PACKET` |
| `id` | 设备 ID `DeviceId`（解析/展示） |
| `wire_compat` | 历史线格式兼容测试（`cfg(test)`） |

公共 API 再导出于 crate 根：`Envelope`、`ProtocolError`/`ErrorCode`、分帧函数、
`negotiate_version`、`ALPN_SESSION`/`ALPN_PAIR`、`PROTOCOL_VERSION`。

## 测试

```bash
cargo test -p sglink-proto
cargo run -p sglink-proto --example golden > /tmp/v0.json   # 重新生成 golden 向量
```

`tests/golden.rs` 校验分帧 / 信封 / 视频包头向量；`wire_compat` 覆盖旧格式兼容。
改消息表或分帧必须同步 `docs/dev/protocol/v0.md` 与 golden；`messages.rs`、`wire_compat.rs`
超过 800 行，登记为协议表例外（见清理清单 §7）。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
