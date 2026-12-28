<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-session

SgLink 会话层（**L0**）：一条已认证、加密的通道上多路复用若干逻辑流
（控制、输入、剪贴板、文件、通知、音频、屏幕）。

- 线格式与信封来自 [`sglink-proto`](../sglink-proto/README.md)；具体传输（WebRTC / WS / TCP）
  抽象在 `Transport` 后，本 crate 保持平台无关、可单测。

## 主要类型

| 类型 | 职责 |
|---|---|
| `StreamKind` | 逻辑流：`Ctrl` / `Input` / `Clipboard` / `Files` / `Notify` / `Audio` / `Screen` |
| `SessionFrame` | 带流 ID / flags / payload 的复用帧 |
| `HelloPayload` / `AuthMessage` | 握手 hello 与认证消息（交互授权或票据） |
| `SessionState` / `SessionError` | 会话状态机与错误 |
| `Transport` / `TransportError` | 注入的字节传输抽象（`LoopTransport` 等用于测试） |
| `Session<T>` | 会话状态机：hello、授权、收发帧、请求/响应与心跳 |

## 测试

```bash
cargo test -p sglink-session
```

`src/lib.rs` 单测 6 个；`tests/loopback.rs` 2 个：票据认证的会话交换帧、过期票据被拒绝。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
