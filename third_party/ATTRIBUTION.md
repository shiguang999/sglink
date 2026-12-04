# 第三方代码与归属

本项目直接复用若干开源项目的代码。**每个文件保留其原始许可证与版权声明**，
本文件汇总归属信息。

---

## third_party/nectarlink-protocol

| 项 | 内容 |
|---|---|
| 来源 | https://github.com/thtbee/nectarlink |
| 路径 | `core/nectarlink-protocol`（上游）→ `third_party/nectarlink-protocol`（本项目） |
| 许可证 | **MPL-2.0**（文件级弱著佐权） |
| 版权 | Copyright (C) 2026 The NectarLink contributors |
| 复用的文件 | `src/envelope.rs`、`src/error.rs`、`src/frame.rs`、`src/id.rs`、`src/lib.rs`、`src/messages.rs`、`src/pairing.rs`、`src/video.rs` |

### MPL-2.0 义务

MPL-2.0 是**文件级**弱著佐权，允许在闭源项目中使用，前提是：

1. 保留原始版权与许可证声明（每个源文件顶部的 `SPDX-License-Identifier: MPL-2.0` 已保留）；
2. 对本项目**修改过的** MPL 文件，需以 MPL-2.0 公开该文件的修改版本；
3. 不得移除许可证文本（`MPL-2.0.txt` 已随附）。

**未修改**的文件无需额外动作。**修改过**的文件在文件头追加：

```rust
// Modified by the SgLink contributors, 2026. Original: NectarLink.
```

### 与上游的差异

本项目在复用时会修改以下文件（修改后须遵守上述第 2 条）：

| 文件 | 计划修改 |
|---|---|
| `src/messages.rs` | 增加远程控制、文件、剪贴板相关消息类型 |
| `src/lib.rs` | 调整 ALPN 标识为本项目使用 |

其余文件原样使用。

---

## 其它参考（未直接复用代码）

以下项目**仅作设计参考**，未复制代码：

| 项目 | 许可证 | 参考内容 |
|---|---|---|
| [RustDesk](https://github.com/rustdesk/rustdesk) | AGPL-3.0 | 信令/中继分层、打洞回退流程、码率模型、文件传输三段式、剪贴板回环抑制 |
| [RustDesk Server](https://github.com/rustdesk/rustdesk-server) | AGPL-3.0 | hbbs/hbbr 职责划分、中继带宽策略 |
| [PiuLink](https://github.com/ATIpiu/PiuLink-Community) | GPL-3.0 / PolyForm NC | 媒体管线分层、自适应码率思路 |
| [Sunshine](https://github.com/LizardByte/Sunshine) | GPL-3.0 | 采集/编码配置项、FEC 参数 |
| [Moonlight](https://github.com/moonlight-stream/moonlight-common-c) | GPL-3.0 | 控制流与媒体流分离 |
| [LocalSend](https://github.com/localsend/protocol) | MIT | 文件传输协议、局域网发现 |
| [KDE Connect](https://github.com/KDE/kdeconnect-kde) | GPL-2.0+ | 插件化能力声明模型 |

> AGPL-3.0 与 GPL-3.0 具有传染性，**不能复制其代码**到本项目。上表仅记录设计思路的来源。

---

## 依赖库许可证

Rust 依赖的许可证在 `Cargo.lock` 与各 crate 的 `Cargo.toml` 中声明。主要依赖：

| crate | 许可证 |
|---|---|
| `iroh` | MIT OR Apache-2.0 |
| `tokio` | MIT |
| `serde` / `ciborium` | MIT OR Apache-2.0 |
| `ed25519-dalek` | BSD-3-Clause |
| `blake3` | CC0-1.0 OR Apache-2.0 |
| `rustls` | Apache-2.0 OR ISC OR MIT |
| `scrap`（若采用） | MIT |
| `enigo`（若采用） | MIT |

发布前应运行 `cargo deny check licenses` 复核（配置见 `deny.toml`）。
