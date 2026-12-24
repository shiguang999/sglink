<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-ui

SgLink 桌面界面（Rust + Slint）：远程 / 互联 / 镜像 / 设置。

## 远程连接（ID 模式）— `sglink-flow` 接线（WP7i）

- **设备 ID**：`local_id` 显示形如 `BD9 360 3B6`；canonical device ID = 去空白/连字符、
  转大写后的 9 位 `[A-Z0-9]`（`BD93603B6`），用于 `sglink-flow` 的 `register` / `connect_peer`。
  显示仍可保留三段格式；旧 `link_service` / IP 直连仍使用完整 `id_hex`。
- **输入校验**：ID 模式要求 canonical 9 位（错误提示「设备 ID 需要 9 位字母或数字」）；
  连接码仍按现有 6 位校验（握手暂未接线）。
- **连接流程**（`on_connect_remote` → `main.rs::spawn_flow_connect`）：
  `Endpoint::new(server, local_id).connect().await` → `FlowClient` →
  `connect_peer(remote_id).await` → 四级回落（L1 未实现 → L2 P2P → L3 TCP 中继 → L4 TURN）。
- **成功**：`connected=true`、`transport=conn.transport_label()`、结果
  `已连接：<层级>（尝试 N 级）`（N = `last_report().attempts.len()`）。
- **失败**：`ConnectFailed` 展开每级 attempts / 失败原因（detail 截断 80 字符）；其它错误用
  `Display`。
- **连接保活**：连接线程持有 `FlowClient` + `Connection`，每 500ms `recv_timeout` 读消息 /
  等断线；对端关闭、错误或取消后 `connected=false`、`transport="未连接"`。
  新连接 / IP 直连 / 旧中继会取消上一会话（`RemoteFlowState` 会话代号防迟到覆盖）。
- **启动注册**：`remote_flow::spawn_presence(server, canonical_id, log)` 用 `/ws` 信令
  `register` 保持在线（断线 5s 重试，空闲 15s ping）。旧的
  `LinkService::register_to_server` / `spawn_registration_keepalive`（`sglink-relay` HTTP
  目录）与新 Rust 服务器不兼容，已不再调用（方法保留，旧测试仍可用）。
- **IP 模式**：保留旧 `LinkService::connect_direct` 路径（失败仍走旧 P2P / 中继回落），
  不走 flow。
- `RemoteFlowState` 让 400ms 的 UI 定时刷新优先显示 flow 状态（否则旧 `LinkService`
  快照会把 `connected` / `transport` 覆盖回「未连接」）；`slint::invoke_from_event_loop`
  负责跨线程写 Slint 属性。

### 文件

- `src/remote_flow.rs`：ID 规范化/显示、成功/失败文案、`connect_flow`、会话状态/取消、
  `spawn_presence` + 单测。
- `src/main.rs`：`on_connect_remote`、`spawn_flow_connect`、`update_remote_ui`、`refresh`。
- `src/link_service.rs`：旧互联 / 直连 / 中继实现（API 未改，旧测试仍用）。

### 限制 / 遗留

- **只做发起方**（`connect_peer`）：UI 尚未提供 flow 应答侧；对端需并发 `connect_peer`
  （如手机端 / Web 端），否则会走满回落超时。
- **数据面未接 flow**：聊天 / 镜像 / 控制仍走旧 `LinkService` 互联链路；flow 连接只接
  连接状态，`recv_timeout` 收到的 `Message` 目前丢弃。
- L1（9587/mDNS）在 `sglink-flow` 尚未实现；L2 真实 STUN / L4 真实 TURN 未验证（本机无
  STUN 时按计划回落到 L3 TCP 中继）。
- 仅明文 `ws://`（`sglink-flow` 当前限制），公网需 nginx 终止 TLS。
- 连接码握手暂未接入 flow（仍只做 6 位格式校验）。

## 验证

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-ui
cargo build -p sglink-ui --bins
cargo clippy -p sglink-ui --all-targets -- -D warnings
cargo fmt -p sglink-ui -- --check
```

最近一次结果（2026-12-24）：`cargo test -p sglink-ui` → 16 unit（其中 `remote_flow` 新增
11 个）+ 7 integration passed, 0 failed；`cargo build -p sglink-ui --bins` 通过；
clippy 无 Rust lint（仅既有 slint `padding` build-script 警告）；
本机 `sglink-server` 冒烟：`spawn_presence` 注册 + `connect_flow` 并发 `connect_peer` →
`已连接：TCP 中继（尝试 3 级）`（L2 超时后回落 L3）。
