<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-authz

SgLink 授权模型（**L0**）：宿端签名的限时票据、`Scope` 能力位、会话授权与审计记录。

- 远程会话有两种授权：宿主交互确认（`GrantSource::Interactive`），或宿端离线可验证的签名
  票据（`GrantSource::Ticket`）。
- 票据**不能**授予超出 `Scope` 的能力；宿主仍在票据之上执行自己的设备策略。

## 主要类型

| 类型 | 职责 |
|---|---|
| `Scope` | 能力位：`view` / `control` / `files` / `clipboard` / `audio`（`VIEW_ONLY`、`FULL` 常量） |
| `TicketBody` / `Ticket` | 票据内容（票据 ID、host/peer、scope、`not_before`/`expires_at`、nonce、label）+ Ed25519 签名 |
| `TicketSigner` / `TicketVerifier` | 签发票据 / 离线验证（签名、有效期、audience、scope） |
| `SessionGrant` / `GrantSource` | 一次远程会话获得的授权与来源 |
| `AuditRecord` | 追加式审计行（会话、对端、路径、字节数、授权来源等） |
| `AuthzError` | 签名错误 / 过期 / 未生效 / audience 不符 / 越权 / 格式错误 |

## 测试

```bash
cargo test -p sglink-authz
cargo clippy -p sglink-authz --all-targets -- -D warnings
```

单测在 `src/lib.rs`：票据签发/验证、过期与 audience、scope 约束、审计记录序列化。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
- 票据在 `sglink-session` 的握手与 `sglink-control` 的记录/吊销中流转。
