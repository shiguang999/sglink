<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-interconnect

SgLink 互联模式（**L0**）：长驻、低打扰的互联事件与远程控制帧。
互联不接管对端，只按开关转发通知/消息/剪贴板/文件/媒体；敏感能力默认关闭。

## 模块

| 模块 | 职责 |
|---|---|
| `lib.rs` | `InterconnectSettings`（各能力开关）、`InterconnectEvent`（剪贴板/文件/通知/电量等）、`FileOffer`、`FileReceiver`、`InterconnectHello`、`CapabilityUpdate`、`DiscoveryAnnouncement` / `DiscoverySocket`、`PhoneCapabilities`、`CallState`、`InterconnectLink` |
| `channel.rs` | 远程控制/互联链路：`Link` 握手、`LinkMessage`（Media / Input / Chat / Clipboard / File / …）、`MediaPacket`、`InputEvent`（Tap/Swipe/Key/Text）、`ChatMessage`、`Inbound`、分帧收发 |

## 测试 / 示例

```bash
cargo test -p sglink-interconnect
cargo run -p sglink-interconnect --example tcp_phone -- 19100 30         # 假手机 TCP 对端
cargo run -p sglink-interconnect --example discovery_peer -- <id> 30     # 局域网发现演示
```

`tests/auth_handshake.rs`：连接码 challenge-response 握手（正确码通过、错误码/篡改/重放/
跨握手绑定被拒）；`tests/tcp_link.rs`：TCP 握手与事件交换。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
