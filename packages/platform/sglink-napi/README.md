<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-napi

SgLink NAPI 模块（**L3** / 辅助边界）：为 HarmonyOS ArkTS 与 Node.js 暴露 Rust 核心。

## 导出（`#[napi]`）

| 类别 | 函数 |
|---|---|
| 版本 / 平台 | `getVersion`、`showPlatform` |
| 设备 / 身份 | `createDevice`、`deviceFromSeed`、`sign` |
| 票据 | `issueTicket`（返回 `TicketInfo`） |
| 旧链路 | `linkOpen`、`linkClose`、`linkHandshake`、`linkSendClipboard`、`linkSendNotification`、`linkSendBattery`、`linkSendFile`、`linkPoll` |

依赖 `napi-build`（`build.rs` 的 `napi_build::setup()`），crate-type 为 `cdylib`
（桌面产出 `libsglink_napi.dylib` / `.so`，装成 `.node`）。

## 构建

```bash
cargo build -p sglink-napi
```

没有 Rust 单测（`#[napi]` 接口由 Node 冒烟脚本验证）。旧 M1 的 Node 冒烟脚本
`bindings/harmony/test-napi.js` 与 `verify-all.sh --with-legacy-smoke` 已于
2026-12-27（WP19h）随 `bindings/` 一起删除。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
