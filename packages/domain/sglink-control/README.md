<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-control

SgLink 控制面（**L3**，M1 遗留/待定）：设备登记、宿端签名票据的记录/吊销、追加式审计日志；
传输无关的库 + 一个 HTTP 二进制。

## 二进制 `sglink-control`

| 环境变量 | 默认 | 说明 |
|---|---|---|
| `SGLINK_CONTROL_ADDR` | `127.0.0.1:9191` | 监听地址 |
| `SGLINK_CONTROL_DATA` | `./sglink-control.json` | JSON 快照（变更后原子写） |

路由：`/`（内嵌管理台）、`/health`、`/v1/devices`（列表/登记、`/{id}/revoke`、`/online`）、
`/v1/tickets`（列表/提交、`/{id}`、`/{id}/revoke`）、`/v1/audit`（GET/POST）、
`/v1/revocations`、`/v1/interconnect`。

## 库

`Store`、`DeviceRecord`、`TicketRecord`、`AuditEntry`、`AppState`、`router(state)`、
`ControlError` 等；审计日志有界（`MAX_AUDIT_ENTRIES = 4096`）。`src/admin.html` 是内嵌管理页。

## 测试 / 冒烟

```bash
cargo test -p sglink-control
```

`tests/http.rs`（3 个）：健康检查 + 设备登记、审计往返、未知票据 404；`src/lib.rs` 另有 6 个单测。
旧 M1 的 control HTTP 冒烟（`verify-all.sh --with-legacy-smoke`）已于 2026-12-27（WP19h）随 legacy 清理删除。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md) · [目录清理清单](../../../docs/ai/调研-目录清理清单.md)
