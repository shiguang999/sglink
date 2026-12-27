# crates/ — SgLink Rust 工作区（24 个库/应用 crate + `apps/android/rust`）

> 分层、依赖方向、命名与「新代码放哪」见 [docs/架构总览与目录规范.md](../docs/架构总览与目录规范.md)
> （ADR：[0005](../docs/adr/0005-工作区目录与命名规范.md)）。本文件只做速查表。
> 24 个共享 crate 的 `[lints] workspace = true`；`apps/android/rust`（`sglink-android`）因 NativeActivity
> `#[unsafe(no_mangle)]` 入口为 L4 例外（crate 级 `#![deny(unsafe_code)]` + 入口定点 allow）。

## v8 目录分组（2026-12-27 已执行）

目录形如 `crates/<group>/sglink-<domain>`；包名、`use sglink_*` 与产物名不变。组规则见 [架构总览 §2.1](../docs/架构总览与目录规范.md)。

| 组目录 | 数量 | crates |
|---|---|---|
| `crates/core/` | 14 | `proto` `identity` `authz` `session` `interconnect` `transport` `connect` `link` `rtc` `flow` `media` `audio` `input` `stream` |
| `crates/platform/` | 3 | `ffi` `napi` `ble` |
| `crates/domain/` | 3 | `devices` `control` `server` |
| `crates/ui/` | 1 | `ui` |
| `crates/tools/` | 1 | `cli` |
| `crates/frozen/` | 2 | `p2p` `relay` |

> 下面按 **L0–L4 层**速查；层是依赖方向，组是目录归属（两者不同）。

## L0 · 核心（无平台/网络传输依赖）

| crate | 职责 |
|---|---|
| `sglink-identity` | Ed25519 设备身份、DeviceId、配对记录、6 位连接码 challenge-response（BLAKE3） |
| `sglink-proto` | 分帧、CBOR 信封、消息类型、能力协商、配对 URI（MPL-2.0 派生，文件级） |
| `sglink-authz` | 宿端签名限时票据、Scope、会话授权、审计 |
| `sglink-session` | 会话状态机、流多路复用、抽象 Transport |
| `sglink-interconnect` | 互联/远程消息（`LinkMessage`/`MediaPacket`/`InputEvent`/`ChatMessage`）、`Link` 握手、连接码握手 |
| `sglink-devices` | 「我的设备」档案：别名/分组/信任/最近连接，原子 JSON 持久化 |
| `sglink-transport` | 传输抽象（旧 M1 基础，主实现已迁移到 `sglink-rtc`/`sglink-flow`） |

## L1 · 连接与传输

| crate | 职责 |
|---|---|
| `sglink-connect` | 四级回落引擎（L1 LanDirect → L2 P2p → L3 TcpRelay → L4 Turn）：超时/降级/重连/强制/禁用/Web 预设 |
| `sglink-rtc` | WebRTC（webrtc-rs 0.21.5）：ICE/STUN/TURN、DataChannel、H.264/Opus `SampleTrack`（L2/L4 主实现） |
| `sglink-link` | 信令客户端（WS `/ws`）、自研 TCP 中继客户端（`/relay`）、relay token、连接码握手、TLS |
| `sglink-flow` | 端到端连接编排：`connect_peer` / `connect_peer_as_offerer` / `accept_incoming` / `lan_connect`（L1 LAN 9587） |
| `sglink-p2p` | 旧 QUIC+ICE 打洞（**冻结**，不再新增运行时引用；L2 主实现已改 WebRTC） |
| `sglink-relay` | 旧 HTTP 目录 + 旧 relay 客户端（**冻结**，`sglink-ui` legacy 路径仍引用，只减不增） |
| `sglink-ble` | 蓝牙发现/传输（旧，未接主流程） |

## L2 · 媒体 / 输入

| crate | 职责 |
|---|---|
| `sglink-media` | 画质档位/CrossDesk 码率表、QoS 自适应、OpenH264 编解码、xcap 屏幕采集（RGBA→I420） |
| `sglink-audio` | Opus 编解码（libopus）、cpal 采集/播放、重采样/队列/AudioPipe |
| `sglink-input` | 桌面输入模型 + enigo 注入 + `InputEvent` 映射（Tap/Swipe/Key/Text） |
| `sglink-stream` | 媒体/音频/输入帧经 flow `Connection` 传输；`HostSession` / `ControllerSession` 会话循环 |

## L3 · 应用 / 服务

| crate | 职责 |
|---|---|
| `sglink-server` | Rust 服务端：9585 信令 WS + `/relay` + 账号/SQLite/设备 + 9588 管理台 + 9589 Web 客户端 + TURN 凭据 |
| `sglink-ui` | Slint 桌面客户端（4 Tab 远程页 / 镜像窗口 / 我的设备档案 / 远程控制接线） |
| `sglink-ffi` | C ABI（身份/版本/会话）；旧 Android shell 已删除（WP19h），新 Android 直接 Rust 不依赖它 |
| `sglink-napi` | Node/NAPI 绑定（旧 M1） |
| `sglink-cli` | 命令行：身份、邀请票据、控制面 |
| `sglink-control` | 控制面 HTTP/JSON（M1 旧） |

## L4 · 平台应用（`apps/`，不在 `crates/`）

- `apps/android/rust` — `sglink-android`：**Rust + Slint** Android 客户端（android-activity NativeActivity；Gradle 只打包）。见 [apps/android/README.md](../apps/android/README.md)、[ADR-0004](../docs/adr/0004-Android-Rust路线.md)。
- `apps/web-v7/` — 9589 Web 客户端（原生 JS + WebCodecs）。
- 已删除（2026-12-27，WP19h）：`apps/android-shell/`（Java 旧壳）、`apps/web/`（旧 CrossDesk Web）— 见 [目录清理清单](../docs/调研-目录清理清单.md) §0.2。

## 构建 / 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test --workspace          # 全部 Rust 测试
cargo build -p sglink-ui --bins # 桌面 UI
cargo run -p sglink-server      # 服务端
./scripts/check-conventions.sh  # 目录/命名/SPDX 等规范检查（只读）
```

> `cargo test --workspace` 不构建 Android 交叉目标（需 `./scripts/build-android-rust.sh` + NDK）。
