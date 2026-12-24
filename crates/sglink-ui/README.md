<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-ui

SgLink 桌面界面（Rust + Slint）：远程 / 互联 / 镜像 / 设置。

## 远程连接（ID 模式）— `sglink-flow` + `sglink-stream` 接线（WP7i / WP7p）

- **设备 ID**：`local_id` 显示形如 `BD9 360 3B6`；canonical device ID = 去空白/连字符、
  转大写后的 9 位 `[A-Z0-9]`（`BD93603B6`），用于 `sglink-flow` 的 `register` / `connect_peer`。
  显示仍可保留三段格式；旧 `link_service` / IP 直连仍使用完整 `id_hex`。
- **输入校验**：ID 模式要求 canonical 9 位（错误提示「设备 ID 需要 9 位字母或数字」）；
  连接码仍按现有 6 位校验（握手暂未接线）。
- **连接流程**（`on_connect_remote` → `main.rs::spawn_flow_connect`）：
  `Endpoint::new(server, local_id).connect().await` → `FlowClient` →
  `connect_peer_as_offerer(remote_id).await` → 四级回落（L1 未实现 → L2 P2P → L3 TCP 中继
  → L4 TURN）。控制端**强制作为 offerer**，与被控端的 `FlowClient::accept_incoming` 配对，
  与两端 `device_id` 字典序无关（`connect_peer` 的自动选举只适合双方都主动的对等旧端）。
- **成功**：`connected=true`、`transport=conn.transport_label()`、结果
  `已连接：<层级>（尝试 N 级）`（N = `last_report().attempts.len()`）。
- **失败**：`ConnectFailed` 展开每级 attempts / 失败原因（detail 截断 80 字符）；其它错误用
  `Display`。
- **数据面（控制端，WP7p）**：建连成功后用 `sglink_stream::ControllerSession::new(connection)`
  接管连接，循环 `recv_frame_timeout(500ms)`：
  `DecodedFrame.yuv`（I420）→ `frame::yuv420_to_rgba`（BT.601 limited-range）→
  `frame::to_image` → `MirrorWindow.set_frame`；同时 `set_mirroring(true)`、`set_stat`
  （`WxH · 远程流`）、`set_fps`（`NN fps · 远程`，每秒统计一次）、`set_latency`
  （本机 YUV→RGBA→Slint 图像耗时，ms），第一帧到达时才 `mirror.show()`。
  超时继续循环；`Ok(None)`（对端关闭）/其它错误 → 断开；取消时退出并清理输入通道。
  本会话显示过画面时，结束/取消会隐藏镜像窗口（避免残留旧画面或回退测试图案）。
  镜像窗口的本地测试图案定时器在 flow 已连接期间让路，不会覆盖远程帧。
- **输入（WP7p）**：`MirrorWindow` 的 `frame-tap(x, y)` → `InputEvent::Tap { x, y }`
  （归一化坐标，钳制到 `0.0..=1.0`）；`frame-key(code)` → 成对的
  `InputEvent::Key { code, down: true/false }`（只发 down 会让对端一直按住按键）。
  事件经 `remote_session::FlowInputChannel`（`Arc<Mutex<Option<UnboundedSender<InputEvent>>>>`）
  从 UI 线程进入控制端会话任务，在两次 `recv_frame_timeout` 之间用
  `ControllerSession::send_input` 串行发出；无 flow 控制会话时回退旧
  `LinkService::send_input_tap/send_input_key`。
- **被控端（WP7p）**：`remote_flow::spawn_presence(server, canonical_id, state, log)` 注册在线后
  循环 `FlowClient::accept_incoming(500ms)`（空闲每 15s ping，保持 NAT 映射；信令断开 5s 重连）。
  收到 `IncomingConnection { peer_id, connection }` → 顺序跑一次
  `remote_session::run_host_session`：`XcapFrameSource::with_target_size(0, 1280, 720)` +
  `StreamSender`（`VideoSettings` 720p30 → 4 Mbps 目标 / 5 Mbps 上限）+ `HostSession::new(..., screen_size)`
  → `HostSession::run()`（tokio task 内 await；读 `InputEvent` → 映射 → 注入），结束后关闭连接、
  继续 accept。`EnigoInjector::new()` 成功就用；无辅助功能权限/后端不可用 → 记日志
  `输入注入不可用：…；画面仍可传输` 并降级 `remote_session::NoopInjector`（不放弃画面）。
  `screen_size`（输入映射坐标系）取 `EnigoInjector::screen_size()`，失败时回退
  `sglink_media::capture::list_monitors()`，再回退 1280×720。被控状态写入日志与
  `RemoteFlowState.host_peer`；`refresh` 在没有本地 flow 会话时显示
  `transport = "被控端 · 来自 <peer>"`、`connected = true`，`remote_connect_result` 在
  被控开始/结束时更新为 `被控中：来自 <peer>` / `被控会话已结束`（不覆盖本地发起的连接文案）。
- **取消/断开**：新连接 / IP 直连 / 旧中继会取消上一本地会话（`RemoteFlowState` 会话代号
  防迟到覆盖）；对端关闭、错误或取消后 `connected=false`、`transport="未连接"`。
- **启动注册**：`spawn_presence` 同时负责在线保活与被控接入（见上）。旧的
  `LinkService::register_to_server` / `spawn_registration_keepalive`（`sglink-relay` HTTP
  目录）与新 Rust 服务器不兼容，已不再调用（方法保留，旧测试仍可用）。
- **IP 模式**：保留旧 `LinkService::connect_direct` 路径（失败仍走旧 P2P / 中继回落），
  不走 flow。
- `RemoteFlowState` 让 400ms 的 UI 定时刷新优先显示 flow 状态（否则旧 `LinkService`
  快照会把 `connected` / `transport` 覆盖回「未连接」）；`slint::invoke_from_event_loop`
  负责跨线程写 Slint 属性。

### 文件

- `src/remote_flow.rs`：ID 规范化/显示、成功/失败文案、`connect_flow`、会话状态/取消、
  `RemoteFlowState.host_peer`、`spawn_presence`（`accept_incoming` 循环）+ 单测。
- `src/remote_session.rs`（WP7p）：`FlowInputChannel`、`NoopInjector`/`HostInjector`、
  `run_host_session`（Xcap + HostSession）、`tap_event`/`key_events` + 单测。
- `src/frame.rs`：RGBA → Slint 图像、`FpsCounter`、**BT.601 limited-range I420 → RGBA**
  （`yuv420_to_rgba` / `i420_to_rgba`，纯色/尺寸/三原色单测）。
- `src/main.rs`：`on_connect_remote`、`spawn_flow_connect`（`ControllerSession` 收帧 +
  镜像窗口渲染 + 输入通道）、`update_remote_ui`、`refresh`、被控状态展示。
- `src/link_service.rs`：旧互联 / 直连 / 中继实现（API 未改，旧测试仍用）。
- `examples/flow_pair_smoke.rs`：无 GUI 冒烟（真实 server + `spawn_presence` +
  `connect_flow` + `ControllerSession` 收帧/发输入；需要本机屏幕录制权限）。

### 限制 / 遗留

- **被控端顺序处理**：`accept_incoming` 与 `HostSession::run` 在同一个 presence 循环里
  await，被控会话期间不再接受新入站连接；会话结束（对端关闭/采集错误）后才继续 accept。
  无并发多被控、无会话抢占/切换。
- **采集性能**：xcap 是同步整帧采集（`sglink-media` README 实测 2560×1440 约 0.5s），
  已降到 **1280×720** 仍远低于 30fps；`HostSession::run` 直接同步采集/编码（未 `spawn_blocking`），
  实际帧率取决于机器与采集耗时。真实屏幕采集/编码/发送已在本机冒烟（1280×720，首帧关键帧，
  后续增量帧）；帧率/跨机/弱网未验证。
- **真实输入注入未验证**：本机无辅助功能权限，`EnigoInjector::new()` 返回
  `PermissionDenied`，已按设计降级 `NoopInjector`（画面照常、输入被忽略并记日志）。
  授权后的 enigo 注入路径由 `sglink-input` 单测/示例覆盖，未做真机点击验证。
- **按键 187（最近）**：镜像窗口的「最近」发送 `Key { code: 187 }`，`sglink-input` 的
  Android keycode 映射目前不包含 187（被忽略）；返回(4)/主页(3) 可映射为 Esc/Home。
- **聊天仍走旧 `LinkService`**：flow 数据面目前只接视频 + `InputEvent`；`Chat` 等消息
  未改走 `ControllerSession::send_link_message`。
- **对端角色**：控制端强制 offerer；若对端仍是旧版只调用 `connect_peer`（字典序自动选举），
  只有对端 ID 更大（它是 answerer）时才能配对；推荐对端使用 `accept_incoming`。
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

最近一次结果（2026-12-25，WP7p）：`cargo test -p sglink-ui` → **26 unit + 7 integration
passed, 0 failed**（unit 新增：`frame` YUV→RGBA 4 个、`remote_session` 5 个、`remote_flow`
host 状态 1 个）；`cargo build -p sglink-ui --bins` 通过；clippy `-D warnings` 无 Rust lint
（仅既有 slint `padding` build-script 警告）；fmt 干净。

无 GUI 冒烟（`cargo run -p sglink-ui --example flow_pair_smoke`，真实 server + xcap）：
`spawn_presence` 注册 → `connect_flow` 强制 offerer 建连（L2 超时后 `TCP 中继（尝试 3 级）`）
→ 被控端 `accept_incoming` → `HostSession` 开始发送 1280×720@30（`输入注入不可用：…；
画面仍可传输`）→ 控制端 `ControllerSession` 收到 3 帧（1280×720，关键帧 + 增量帧，PTS
0/33/66）→ YUV→RGBA 3,686,400 字节 → 发送 Tap（29 B）+ Key down/up（31 B each）→ 正常退出。
