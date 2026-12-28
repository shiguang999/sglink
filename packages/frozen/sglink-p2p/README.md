<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-p2p

**M1 遗留**的 QUIC + ICE 打洞层（L1）：候选编解码、打洞信令、连接决策与 QUIC 隧道。

- **冻结**：L2 主实现已改为 [`sglink-rtc`](../../core/sglink-rtc/README.md)（webrtc-rs）；
  **不再新增运行时引用**，待 P4 由 owner 决定退役。

## 模块

| 模块 | 职责 |
|---|---|
| `lib.rs` | `Candidate` / `CandidateKind`（host / srflx / relay 与优先级）、`SignalMessage`、`decide` / `fallback_after_failure`、`Transport`、`P2pError` |
| `punch` | UDP 打洞（`PunchConfig`、`bind_socket`、`punch`） |
| `stun` | STUN Binding 请求/响应解析、`default_servers` |
| `quic` / `duplex` / `tunnel` | 打洞后 QUIC 承载与互联隧道 |

## 测试 / 示例

```bash
cargo test -p sglink-p2p
cargo run -p sglink-p2p --example stun_probe          # 探测默认 STUN 服务器
cargo run -p sglink-p2p --example p2p_peer -- <relay> <room> [text]
```

`tests/`：`stun_parse`、`punch_local`、`quic_over_punch`、`p2p_interconnect`、
`transport_decision`（共 15 个）。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md) · [目录清理清单](../../../docs/ai/调研-目录清理清单.md)
