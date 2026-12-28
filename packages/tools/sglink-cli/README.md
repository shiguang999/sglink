<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-cli

SgLink 命令行（**L3**，M1 控制面配套；非 v7 远程主链路）：身份文件、邀请票据与控制面 API。

## 二进制 `sglink`

```text
sglink identity <seed-file>
sglink issue <seed-file> <peer-id-hex> <scope> <ttl-seconds> [label]
sglink verify <host-pubkey-hex> <peer-id-hex> <ticket-file>
sglink register <control-url> <seed-file> [name]
sglink submit-ticket <control-url> <ticket-file>
sglink revoke-ticket <control-url> <ticket-id>
sglink audit <control-url> [limit]
sglink ticket-status <control-url> <ticket-id>
```

`scope`：`view,control,files,clipboard,audio`（逗号分隔）或 `full`。

库（`src/lib.rs`）：`load_or_create_key`、`parse_seed`、`parse_scope`、`scope_names`、
`issue_ticket` / `verify_ticket`、`encode_ticket` / `decode_ticket`，以及控制面
`register_device` / `submit_ticket_to_control` / `revoke_ticket_on_control` / `fetch_audit` 等。

## 测试 / 示例

```bash
cargo test -p sglink-cli
cargo run -p sglink-cli -- identity /tmp/sglink-cli-seed.txt
cargo run -p sglink-cli --example link_probe -- connect <host:port> [clipboard] [file]
```

单测在 `src/lib.rs`；`examples/link_probe.rs`：经 TCP 握手并收发互联事件/文件。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
- 票据模型见 [`sglink-authz`](../../core/sglink-authz/README.md)；控制面见 [`sglink-control`](../../domain/sglink-control/README.md)。
