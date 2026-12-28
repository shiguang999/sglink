<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-identity

SgLink 设备身份（**L0**）：Ed25519 密钥对、短设备 ID、配对/信任记录，以及连接码
challenge-response 认证。

## 模块

| 模块 | 职责 |
|---|---|
| `lib.rs` | `DeviceKey`（生成 / 从 seed 恢复 / 签名验签）、`DeviceId`（16 字节短 ID，hex 编解码）、`PairingRecord`、`PeerPermissions`、`MemoryTrustStore`、`verify` |
| `auth.rs` | 6 位连接码 challenge-response：`AuthChallenge` / `AuthResponse`、`ClientAuthState` / `ServerAuthState`、`normalize_connection_code`、`random_connection_code`、`verify_response` 等（`AUTH_PROTOCOL_VERSION`） |

`DeviceId` 只是展示/索引用的短 ID，**不是安全边界**；认证始终基于完整公钥。
密钥材料只保存在设备本地，安全存储接入由平台层负责。

## 测试

```bash
cargo test -p sglink-identity
cargo clippy -p sglink-identity --all-targets -- -D warnings
```

单测在 `src/lib.rs`（3）与 `src/auth.rs`（12）：密钥往返、ID 派生、签名、连接码规范化/
恒定时间比较、认证成功/失败/重放。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
- 连接码握手在 [`sglink-interconnect`](../sglink-interconnect/README.md) 的 `channel` 中接入。
