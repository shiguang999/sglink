<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-ffi

SgLink C ABI（**L3** / 辅助边界）：把身份、票据、会话与互联/链路编解码暴露给原生壳
（旧 Java/Kotlin、ArkTS 等）。**`unsafe` 只允许出现在这个 crate**（`#![allow(unsafe_code)]`）。

- crate-type：`cdylib` + `staticlib` + `rlib`；ABI 约定：返回 `i32` 的函数 `0` 成功、
  `1` would-block/无数据、负数错误；字符串为 NUL 结尾 UTF-8，字节缓冲区带显式长度。
- 传输由壳通过 `SglinkCallbacks`（send/recv 回调）提供，Rust 不假设网络栈。

## 主要接口

| 类别 | 函数（节选） |
|---|---|
| 设备/身份 | `sglink_device_public_key`、`sglink_device_id_hex`、`sglink_device_from_seed`、`sglink_device_seed`、`sglink_device_sign` |
| 票据 | `sglink_ticket_issue`、`sglink_ticket_verify`、`sglink_ticket_verify_bearer` |
| 会话 | `sglink_session_create` / `_state` / `_send_hello` / `_accept_hello` / `_accept_interactive` / `_send_ticket` / `_accept_ticket` / `_send_frame` / `_recv_frame` |
| 互联/链路 | `sglink_interconnect_encode_*` / `decode_*`、`sglink_link_*`（握手、chat/input/media、文件、轮询） |

## 测试 / 构建

```bash
cargo test -p sglink-ffi
cargo build -p sglink-ffi
```

单测在 `src/lib.rs`（13 个，ABI 级）；`cargo build` 产出动态/静态库。
旧 Android shell（`apps/android-shell/`）与 `bindings/` 已于 2026-12-27（WP19h）删除；
新 Android 走 `apps/android/rust`，不再经此 crate。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
