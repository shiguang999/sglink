# packages/ — SgLink Rust 工作区

24 个共享 Rust 包（库 / 服务端 / 桌面 UI / FFI / CLI），外加 `apps/android/rust` 这个 L4 平台入口
（包名 `sglink-android`）。2026-12-27（WP19j）目录由 `crates` 改名为 `packages/`，分组与包名不变；
历史计划里的旧路径见 [计划 v8 · 目录分层](../docs/ai/计划-v8-目录分层.md)。

- 分层、依赖方向、命名与「新代码放哪」：见 [架构总览与目录规范](../docs/dev/架构总览与目录规范.md)、[ADR-0005](../docs/dev/adr/0005-工作区目录与命名规范.md)。
- 24 个共享包继承 `[lints] workspace = true`；`apps/android/rust` 是 L4 例外（NativeActivity 入口，
  crate 级 `#![deny(unsafe_code)]` + 入口定点 allow）。
- 包名仍是 `sglink-<domain>`：`use sglink_*`、C ABI/NAPI 符号、产物名都不变，只是目录多了一层分组。

## 分组

| 组目录 | 数量 | 定位 |
|---|---|---|
| `packages/core/` | 15 | 平台无关的协议、身份、连接、媒体、输入、会话实现 |
| `packages/platform/` | 3 | 绑定与平台专用 API（FFI / NAPI / BLE） |
| `packages/domain/` | 3 | 设备档案、控制面、服务端 |
| `packages/ui/` | 1 | Slint 桌面客户端 |
| `packages/tools/` | 1 | 命令行工具 |
| `packages/frozen/` | 1 | M1 遗留冻结包（`sglink-p2p`），只减不增 |

## 包总表（24）

状态口径：**活跃** = v7 远程控制主链路在用；**辅助** = 独立边界/工具或旁路，主链路不依赖；
**旧契约** = M1 旧链路仍在被引用、只修不扩；**冻结** = 不再新增引用，待退役。
括号内只列 `sglink-*` 包之间的 `[dependencies]` 引用（不含 dev / 示例）。

### core（15）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-proto` | 线协议 v0：CBOR 信封、长度前缀分帧、消息表、配对 URI（MPL-2.0，唯一非 AGPL 包） | 旧契约（session / ffi 引用） |
| `sglink-identity` | Ed25519 设备身份、DeviceId、配对记录、6 位连接码 challenge-response | 活跃（flow / link / session / ui / ffi 等 11 个包） |
| `sglink-authz` | 宿端签名限时票据、Scope、会话授权、审计 | 辅助（session / ffi / napi / cli / control 引用；v7 主链路未接入） |
| `sglink-session` | 会话状态机、流多路复用、抽象 `Transport` | 旧契约（仅 ffi 引用） |
| `sglink-interconnect` | 互联消息类型（`LinkMessage` / `MediaPacket` / `InputEvent` / `ChatMessage`）与 `Link` 握手 | 活跃（flow / link / stream / input / ui / Android 等引用；互联功能暂停） |
| `sglink-transport` | QUIC（quinn）传输：互联帧经 QUIC 双向流 | 旧契约（仅 ffi 的 `cfg(unix)` 引用） |
| `sglink-connect` | 四级回落引擎：L1→L4 顺序、超时、降级、重连 | 活跃（flow / link / ui 引用） |
| `sglink-link` | `/ws` 信令客户端、L3 自研 TCP 中继客户端、relay token、TLS | 活跃（flow / ui 引用） |
| `sglink-rtc` | WebRTC（webrtc-rs）：ICE / STUN / TURN、DataChannel、H.264 / Opus 媒体轨 | 活跃（flow 引用；L2/L4 主实现） |
| `sglink-flow` | 端到端连接编排：`connect_peer` / `connect_peer_as_offerer` / `accept_incoming` / `lan_connect` | 活跃（stream / ui / Android 引用） |
| `sglink-media` | 画质档位、码率 / QoS、OpenH264 编解码、xcap 屏幕采集 | 活跃（stream / ui / Android 引用） |
| `sglink-audio` | Opus 编解码、cpal 采集 / 播放、重采样 / 队列 / AEC | 活跃（stream 引用） |
| `sglink-input` | 桌面输入模型、enigo 注入、`InputEvent` 映射 | 活跃（stream / ui 引用） |
| `sglink-stream` | 视频 / 音频 / 输入帧经 flow `Connection` 传输；`HostSession` / `ControllerSession` | 活跃（ui / Android 引用） |
| `sglink-relay` | mxpyrd 原生 TCP 中继协议（9585/TCP 同端口复用）+ 旧 M1 独立中继 / 目录 | 活跃（`sglink-server` 用 mxpyrd 中继；旧 M1 部分冻结）。目录仍在 `frozen/`，是历史分组名 |

### platform（3）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-ffi` | C ABI：身份、票据、会话与互联 / 链路编解码 | 辅助边界（旧 Android 壳已删；新 Android 直接用 Rust，不依赖它） |
| `sglink-napi` | Node / ArkTS 的 NAPI 绑定 | 辅助边界（M1 绑定；无内部引用） |
| `sglink-ble` | BLE 广播发现 / 配对 / 唤醒 | 辅助（ui 只读 availability；未接主流程） |

### domain（3）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-devices` | 「我的设备」档案：别名 / 分组 / 信任 / 最近连接，原子 JSON 持久化 | 活跃（ui 引用） |
| `sglink-control` | M1 控制面 HTTP/JSON：设备登记、票据记录、审计 | 旧契约（无内部引用，独立二进制） |
| `sglink-server` | 服务端：9585 信令 WS + 中继、9588 管理台、9589 Web 客户端、TURN 凭据、SQLite | 活跃（服务端二进制） |

### ui（1）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-ui` | Slint 桌面客户端：远程 / 镜像 / 我的设备 / 设置 | 活跃 |

### tools（1）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-cli` | 命令行：身份、邀请票据、控制面 API | 辅助 CLI（非主链路） |

### frozen（1）

| 包 | 做什么 | 状态 |
|---|---|---|
| `sglink-p2p` | M1 旧 QUIC + ICE 打洞 | 冻结（ui 旧 `link_service` 与 ffi 仍引用；L2 已改 `sglink-rtc`） |

## L4 · 平台应用（`apps/`，不在 `packages/`）

- `apps/android/rust` — `sglink-android`：**Rust + Slint** Android 客户端（android-activity NativeActivity；Gradle 只打包）。见 [apps/android/README.md](../apps/android/README.md)、[ADR-0004](../docs/dev/adr/0004-Android-Rust路线.md)。
- `apps/web-v7/` — 9589 Web 客户端（原生 JS + WebCodecs）。
- `apps/desktop/` — 桌面安装包资源（NSIS 脚本），不是 workspace member。
- 已删除（2026-12-27，WP19h）：`apps/android-shell/`（Java 旧壳）、`apps/web/`（旧 CrossDesk Web）— 见 [目录清理清单](../docs/ai/调研-目录清理清单.md) §0.2。

## 构建 / 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test --workspace          # 全部 Rust 测试
cargo build -p sglink-ui --bins # 桌面 UI
cargo run -p sglink-server      # 服务端
./scripts/check-conventions.sh  # 目录/命名/SPDX 等规范检查（只读）
```

> `cargo test --workspace` 不构建 Android 交叉目标（需 `./scripts/build-android-rust.sh` + NDK）。
