<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-ui

SgLink 桌面界面（Rust + Slint）：远程 / 互联 / 镜像 / 设置。

## 远程连接（ID 模式 + IP/LAN 模式）— `sglink-flow` + `sglink-stream` 接线（WP7i / WP7p / WP7u）

- **设备 ID**：`local_id` 显示形如 `BD9 360 3B6`；canonical device ID = 去空白/连字符、
  转大写后的 9 位 `[A-Z0-9]`（`BD93603B6`），用于 `sglink-flow` 的 `register` / `connect_peer`。
  显示仍可保留三段格式；flow（ID 模式）与 L1 局域网直连（IP 模式）都使用 canonical
  device ID；旧 `link_service` 仍使用完整 `id_hex`。
- **输入校验**：ID 模式要求 canonical 9 位（错误提示「设备 ID 需要 9 位字母或数字」）；
  ID 模式连接码做 6 位格式校验（`connect_peer` 的 flow 握手暂不使用连接码）；IP 模式
  要求「IP:端口」且 6 位连接码必填（L1 局域网握手用）。
- **连接流程**（`on_connect_remote` → `app/remote.rs::spawn_flow_connect`）：
  `Endpoint::new(server, local_id).connect().await` → `FlowClient` →
  `connect_peer_as_offerer(remote_id).await` → 回落（ID 模式未配置 LAN 目标 → L2 P2P →
  L3 TCP 中继 → L4 TURN；L1 局域网直连由 IP 模式单独走）。控制端**强制作为 offerer**，
  与被控端的 `FlowClient::accept_incoming` 配对，
  与两端 `device_id` 字典序无关（`connect_peer` 的自动选举只适合双方都主动的对等旧端）。
- **成功**：`connected=true`、`transport=conn.transport_label()`、结果
  `已连接：<层级>（尝试 N 级）`（N = `last_report().attempts.len()`）。
- **失败**：`ConnectFailed` 展开每级 attempts / 失败原因（detail 截断 80 字符）；其它错误用
  `Display`。
- **IP 模式 = L1 局域网直连（WP7u，9587/TCP）**：`connect_from_input` 的 IP 分支校验
  「IP:端口」+ `identity_store::is_valid_code` 6 位连接码 → `spawn_lan_connect`（后台线程 +
  tokio current-thread）→ `sglink_flow::lan_connect(target, code, canonical_local_id,
  "SgLink 电脑")`（9587/TCP + 连接码握手；**不再走旧 `LinkService::connect_direct` /
  P2P / 中继回落**，失败即报错不回落）。成功 → `state.mark_connected(&token, "局域网直连")`
  → `connected=true`、`transport="局域网直连"`、结果 `已连接：局域网直连（<target>）` →
  调用与 ID 模式**同一份** `app/session.rs::run_controller_session`（`ControllerSession` 收帧 +
  镜像窗口 + 输入通道；LAN 的 `client=None`，无 `/ws` 保活）。失败 →
  `remote_flow::format_lan_failure`：错码 `局域网连接失败：连接码不对或对端未开启`、
  超时 `…连接超时（请检查 IP/端口与防火墙）`、连不上 `…无法连接（请检查 IP/端口与对端是否开启）`。
  取消/新连接/断线共用 `RemoteFlowState` token/代际、`FlowInputChannel` 清理与镜像窗口关闭。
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
- **被控端 9587 `LanListener`（WP7u）**：启动时在 `spawn_presence` 旁调用
  `remote_flow::spawn_lan_listener(access_code, canonical_local_id, remote_state, log)` →
  独立线程 + tokio current-thread：`LanListener::bind("0.0.0.0:9587", 本机连接码, id,
  "SgLink 电脑")` → 循环 `accept()` → `LanAccept { peer_id, connection }` →
  `state.mark_host_connected(&peer_id)` → `remote_session::run_host_session(connection,
  &peer_id, &log)`（同一套 `host_session_config` / Xcap 1280×720@30 / `HostSession` 输入注入）
  → 结束后 `mark_host_disconnected()` 并继续 accept。连接码 = 启动时 `load_or_create_code`
  得到的 `access_code`（与 `window.set_local_password` 同一值）；UI「重新生成连接码」成功时
  `LanListenerHandle::update_code` 让监听循环用新码重新绑定 9587（旧码立即失效）。绑定失败
  （端口占用/权限）只记日志 `[LAN] 监听 0.0.0.0:9587 失败：…` 并每 5s 重试，不致命；与 ID
  信令 `spawn_presence` 是两个独立线程/循环，可并存。
- **启动注册**：`spawn_presence` 同时负责在线保活与被控接入（见上）。旧的
  `LinkService::register_to_server` / `spawn_registration_keepalive`（`sglink-relay` HTTP
  目录）与新 Rust 服务器不兼容，已不再调用（方法保留，旧测试仍可用）。
- **IP 页本机地址**：`local-address` 在 `app/mod.rs` 启动时写为 `local_lan_ip():9587`
  （`link_service::local_lan_ip` 已公开，UDP `connect` 取路由本地地址、不发包）；
  `ui/main.slint` 默认值与 IP 页示例/占位符同步为 9587。旧 `LinkService` 的 19222 仍服务
  「互联」页 / 聊天 / 旧测试，不再用于 IP 连接。
- `RemoteFlowState` 让 400ms 的 UI 定时刷新优先显示 flow 状态（否则旧 `LinkService`
  快照会把 `connected` / `transport` 覆盖回「未连接」）；`slint::invoke_from_event_loop`
  负责跨线程写 Slint 属性。

### 文件

- `src/remote_flow.rs`：ID 规范化/显示、成功/失败文案、`connect_flow`、会话状态/取消、
  `RemoteFlowState.host_peer`、`spawn_presence`（`accept_incoming` 循环）、LAN 文案
  （`format_lan_success` / `format_lan_failure` / `lan_local_address`）、`spawn_lan_listener`
  （9587 `LanListener` + `accept` → `run_host_session`；`LanListenerHandle::update_code`）+
  单测。
- `src/remote_session.rs`（WP7p）：`FlowInputChannel`、`NoopInjector`/`HostInjector`、
  `run_host_session`（Xcap + HostSession）、`tap_event`/`key_events` + 单测。
- `src/frame.rs`：RGBA → Slint 图像、`FpsCounter`、**BT.601 limited-range I420 → RGBA**
  （`yuv420_to_rgba` / `i420_to_rgba`，纯色/尺寸/三原色单测）。
- `src/app/remote.rs`（原 `src/main.rs` 已拆分）：`on_connect_remote` / `connect_from_input`（与设备「连接」共用）、
  `spawn_flow_connect`（ID 模式：建连 + 成功写最近连接）、`spawn_lan_connect`（IP 模式：
  `lan_connect` + 失败文案）、**公共** `run_controller_session`（`ControllerSession` 收帧 +
  镜像窗口渲染 + 输入通道 + 断开清理，ID 与 LAN 共用）、`refresh_devices` / 设备页回调、
  `update_remote_ui`、`refresh`、被控状态展示。
- `src/devices.rs`（WP5b）：`DeviceArchive`（加载 / 过滤分页 / `record_connection`
  写最近连接）、`DeviceView` 映射、`format_last_seen` 相对时间、`infer_kind`、
  名称/ID/备注搜索 + 单测（临时目录隔离）。
- `src/link_service.rs`：旧互联 / 直连 / 中继实现（API 未改，旧测试仍用）。
- `src/logging.rs`（WP18a）：文件日志 —— 目录候选（`$SGLINK_LOG_DIR` → exe 同级
  `logs/` → macOS `Contents/Resources/logs` → 平台日志目录 → 临时目录）、
  `sglink-ui-YYYYMMDD.log` 追加写、`log_info!/log_warn!/log_error!`（同时写 stderr）、
  panic hook、`redact_code` / `redact_device_id` + 单测（目录顺序 / 文件名 / 脱敏 /
  `init()` 幂等 / 不可写候选回退）。
- `examples/flow_pair_smoke.rs`：无 GUI 冒烟（真实 server + `spawn_presence` +
  `connect_flow` + `ControllerSession` 收帧/发输入；需要本机屏幕录制权限）。
- `examples/lan_pair_smoke.rs`：无 GUI 冒烟（WP7u）：真实 `spawn_lan_listener`（0.0.0.0:9587）
  + `lan_connect("127.0.0.1:9587", …)` + `ControllerSession` 收帧/发输入（需要屏幕录制权限、
  9587 空闲）。

### 限制 / 遗留

- **被控端串行/并发**：ID 信令的 `accept_incoming` 与 `HostSession::run` 在同一个 presence
  循环里 await，信令侧被控会话期间不再接受新的信令入站连接；L1 LAN 是另一个独立监听循环，
  可同时接受一条 LAN 会话（即最多同时各一条：信令 1 + LAN 1）。`RemoteFlowState.host_peer`
  只有一个槽位：显示最近开始的会话，任一会话结束都会清空它（不影响会话本身）；无并发上限、
  无会话抢占/切换。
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
- **L1 局域网直连（9587/TCP）已实现（WP7u）**：仅 **mDNS/UDP 发现未做**——IP 模式必须手输
  `对方IP:9587`（不自动补全端口、不做网段扫描）；固定监听 `0.0.0.0:9587`，需防火墙放行
  TCP 9587；无端口转发 / NAT 穿透（跨网请用 ID 模式）。IP 模式失败不回落 L2/L3/L4。
- L2 真实 STUN / L4 真实 TURN 未验证（本机无 STUN 时按计划回落到 L3 TCP 中继）。
- 仅明文 `ws://`（`sglink-flow` 当前限制），公网需 nginx 终止 TLS。
- **连接码**：ID 模式的 flow 回落（L2/L3/L4）握手暂不使用 6 位连接码（仍只做格式校验）；
  只有 L1 LAN 握手校验 6 位连接码（BLAKE3 challenge-response）。
- IP 模式不写「我的设备」最近连接（仅本地发起的 ID 连接写档案）。

## 设置 → 网络（WP19g）

设置页（`page == 3`）顶部新增「网络 / 通用」两个 tab，**默认「网络」**（「通用」保留原有的
传输方式占位、安全、日志目录）。网络页可运行时编辑信令服务器、连接方式与 P2P 穿透等待时间，
持久化到 `<config_dir>/settings.json`（与 `identity.key` / `access.code` / `devices.json`
同目录；`$SGLINK_CONFIG_DIR` 可隔离测试）。

**字段映射（对照 mxpyrd 截图，只照结构不照抄协议）**

| mxpyrd 截图字段 | 我们 | 说明 |
| --- | --- | --- |
| 连接方式（下拉 4 档） | ✅ `net-connect-mode` 0..3 | 自动 / 仅局域网 / 仅 P2P / 仅服务器中转 → `ConnectConfig`（见下） |
| 服务器（默认 `api.sglink.jdouzi.net:9585`） | ✅ 可编辑 `net-server-address` | 默认不变；启动时 `SGLINK_SERVER_ADDRESS`（非空）仍可覆盖；保存后新的 ID 连接立即用新地址 |
| 本机 ID（9 位数字） | ✅ 只读 `local-id` | 我们由设备密钥派生（9 位字母数字，如 `BD9 360 3B6`），不能手改 |
| 配对凭据（16 位+） | ✅ 只读 `local-password` | 我们的 6 位连接码（access code）；在「远程」页可重新生成 |
| 额外 STUN | 灰显「暂未支持」 | STUN 主机由信令服务器主机名推导，无自定义 STUN |
| 服务器密钥（准入密钥） | 灰显「暂未支持」 | 当前没有服务器准入密钥机制 |
| P2P 穿透最多等（默认 12 秒） | ✅ `net-p2p-timeout-secs` | 文本输入，校验 1–120 秒 → `ConnectConfig::with_timeout(Level::P2p, …)` |
| 局域网端口（9527） | ✅ 只读 `9587` | 固定 9587（`remote_flow::LAN_PORT` / `LAN_LISTEN_ADDR`） |
| 被控/控制时画面走 UDP + 纠错码（两个开关） | 灰显「暂未支持」 | UDP 媒体 + FEC 未实现 → **不放可点的假开关** |
| 配置文件：`<路径>` | ✅ `net-config-path` | `<config_dir>/settings.json` |
| 取消 / 保存 | ✅ `net-cancel()` / `net-save()` | 取消恢复已保存值；保存校验 + 原子写 + 应用 |

**存储（`src/settings.rs`）**

- `NetworkSettings { server_address: String, connect_mode: Auto|LanOnly|P2pOnly|RelayOnly,
  p2p_timeout_secs: u32 }`；默认 `api.sglink.jdouzi.net:9585` / `Auto` / `12`。
- `settings_path(config_dir)` → `<config_dir>/settings.json`；`NetworkSettings::load`：
  文件不存在 → 默认值（**不创建**）；读取失败 / JSON 损坏 → 默认值 + `log_warn!`；
  单字段非法（服务器地址无效、连接方式未知、超时越界 / 类型不对）→ **该字段**回退默认值
  + `log_warn!`，合法字段保留；原文件不静默覆盖（下次保存才替换）。`save` 先
  `validate()` 再原子写（同目录唯一临时文件 + `sync_all` + `rename`；失败清理临时文件；
  非法值不写盘）。
- 服务器地址校验复用 `sglink_link::SignalClient::new`（`Endpoint::new` → `Endpoint::connect`
  的同一个解析器）：`host:port` / `ws://` / `wss://` / `http://` / `https://`，端口必填，
  不能带路径/查询（末尾 `/ws` 会被接受并去掉）；保存规范化 endpoint（明文 `host:port`，
  TLS `wss://host:port`）。
- 启动（`main.rs`）：`NetworkSettings::load` → `effective_server_address`（
  `SGLINK_SERVER_ADDRESS` 非空则覆盖，否则 settings 值）→ `window.set_relay_address`
  + 表单初值（`net-server-address` / `net-connect-mode` / `net-p2p-timeout-secs` /
  `net-config-path`）；运行时生效值放在 `Arc<Mutex<NetworkSettings>>`。
- 保存（`on_net_save`）：校验服务器地址 + P2P 超时（1..=120 整数）+ 连接方式（0..=3）→
  `settings.json` 原子写 → 更新运行时设置 + `relay-address` + 规范化后的表单值 +
  `net-save-result`（成功绿色 / 失败红色，`net-save-ok`）。任何校验 / 写盘失败都只记
  `log_warn!` + 红字提示，**不落盘、不应用**。
- 取消（`on_net_cancel`）：从运行时已保存值恢复表单（服务器 / 连接方式 / P2P 超时），
  关闭下拉并清掉错误状态。
- 连接（`connect_from_input` 的 ID 分支）：读运行时设置 → `FlowPrefs { connect_mode,
  p2p_timeout_secs }` → `remote_flow::connect_flow_with(server, local, remote, code, &prefs)`
  → `FlowConfig::connect = prefs.connect_config()`。表单草稿不参与连接（保存后才生效）。

**连接方式 → `ConnectConfig`（`remote_flow::FlowPrefs::connect_config`，纯函数 + 单测）**

- `Auto`：`Level::ALL`（L1→L4；L1 仅在 `FlowConfig::lan_target` 已配置时真实尝试，
  ID 模式未配置 → L1 快速失败后回落 L2）。
- `LanOnly`：只允许 L1（`disable(P2p)` / `disable(TcpRelay)` / `disable(Turn)`）→
  ID 模式没有 LAN 目标时会失败（ID 连接仍会先连信令做在线查找）；仅局域网请用
  「远程 → IP 连接」（IP 模式不走 `ConnectConfig`，始终是 L1 局域网直连）。
  注意：应用启动时的在线保活 `spawn_presence` 始终连接信令服务器，不随本设置关闭；
  「不连服务器」当前只保证**数据面不回落服务器中转**，不是全应用断网。
- `P2pOnly`：L1 + L2（disable L3/L4，不回落到服务器中转）。
- `RelayOnly`：L3 + L4（disable L1/L2）。
- 所有模式都 `with_timeout(Level::P2p, p2p_timeout_secs)`（绕过校验的 0 秒被钳到 1 秒）。
- **只影响控制端新建的 ID 连接**：被控端 `spawn_presence` / `accept_incoming` / LAN
  监听仍用默认 `FlowConfig`，接受所有层级（`RelayOnly` 的对端照常可协商 L3/L4）。

**生效时机 / 遗留**

- 新的 ID 连接立即使用保存值（server / connect_mode / p2p_timeout）。
- **在线保活 / 被控接入线程 `spawn_presence` 在启动时绑定服务器**：切换信令服务器后
  需重启客户端才会在新服务器上注册（控制端新连接已用新地址；设置页底部有这句提示）。
- 未实现：额外 STUN、服务器密钥、UDP 媒体 + FEC（只灰显说明，不提供假开关）。
- 没有迁移旧配置（此前没有 settings 文件）；没有多套服务器 profile / 连接方式热切换。
- 自动化：`SGLINK_OPEN_SETTINGS=1` 启动即打开「设置 → 网络」；`SGLINK_CONFIG_DIR` 可指向
  临时目录隔离 `settings.json`（不影响真实 `~/.config/sglink`）。

**测试**：`src/settings.rs` 8 个单测（默认值、缺失文件、roundtrip、损坏回退、非法值
逐字段回退、服务器地址解析/规范化、P2P 超时范围与拒绝写盘、连接方式索引往返）+
`remote_flow.rs` 5 个（Auto / LanOnly / P2pOnly / RelayOnly 的 `plan()` 与 L2 超时断言、
`FlowPrefs` 默认值与 `NetworkSettings` 转换）。

## 「我的设备」本机设备档案 — `sglink-devices` 接线（WP5b）

- **启动加载**：`DeviceArchive::load_default()`（`src/devices.rs`）经
  `identity_store::config_dir()` 定位 `<config_dir>/devices.json`，优先级
  `$SGLINK_CONFIG_DIR` → `$XDG_CONFIG_HOME/sglink` → `$HOME/.config/sglink` →
  `%APPDATA%\SgLink` → `./.sglink`（与 `sglink-devices::default_config_dir` 一致）。
  **只读加载，不创建/不改写** `~/.config`：文件不存在 = 空档案（空态，**不注入 demo
  列表**）；`SGLINK_CONFIG_DIR` 可指向临时目录做隔离测试/演示。
- **加载失败不覆盖**：损坏 JSON / 未来版本 / 读失败 → 空档案 + 空态显示原因
  （`device-load-error`）；原文件保持原样，`record_connection` 拒绝写入，不会把坏
  档案静默覆盖成空列表。
- **映射**（`devices::device_view` → Slint `DeviceRecord`）：`name` 直接用档案名称
  （空白已由 store 回退为设备 ID）；`device-id` 用 `DeviceRecord::display_id()`
  （9 位字母数字 → `621 359 144`，其它原样）；`group` 空串 → `未分组`；`trusted`
  原样；`last-seen` = `last_connected` 相对当前时间（`刚刚` / `N 分钟前` /
  `N 小时前` / `昨天` / `N 天前` / `上周` / `N 周前` / `N 个月前` / `N 年前`；
  从未连接 → `从未连接`）；`kind`（头像）由名称猜（手机 0 / 桌面 1 / 笔记本 2 /
  平板 3；档案没有类型字段，仅展示）。
- **过滤与搜索（Rust 侧真实生效）**：`device-filter` chips（0 全部 / 1 已信任 /
  2 办公 / 3 家里 / 4 未分组）+ `device-search-query` 在 `refresh_devices` 里调用
  `DeviceArchive::page(filter, query, now)`：搜索匹配 **名称 / 设备 ID / 备注**
  （忽略大小写与全部空白，`621 359 144` 与 `621359144` 等价），分组与指纹不参与
  搜索；过滤 + 搜索可叠加；排序沿用 `DeviceStore::list()`（最近连接降序，从未连接
  最后）。Slint 新增回调 `device-filter-changed(int)` / `device-search-changed(string)`
  → Rust 重算并 `ui.set_device_records(VecModel)`。`device-records` 只含**当前命中**
  的设备；`device-total-count`（全部档案数）与 `trusted-device-count`（已信任数）由
  整份档案计算，不受过滤/搜索影响（chips 与页头计数用它们；有过滤时页头追加
  「当前显示 X」）。
- **连接**：`device-connect(i)` 从当前 `device-records` 模型第 i 行取 `device_id`
  （不缓存索引，过滤后不会错位）→ 写入 `remote-id-input`、切到「ID 连接」tab →
  调用与「连接」按钮**同一份** `connect_from_input`（`ConnectContext` 共享；校验
  9 位 canonical ID / 非本机 / 6 位连接码 → `spawn_flow_connect`；IP 模式走 L1 局域网
  直连 `spawn_lan_connect`）。缺少 6 位连接码时与按钮一致：提示「请输入对方显示的 6 位
  连接码」，停在 ID 连接页，填码后点「连接」即可继续。
- **最近连接**：ID 模式 `connect_flow` 成功且 `RemoteFlowState::mark_connected`
  生效后，`DeviceArchive::record_connection(remote_device_id, now)` →
  `DeviceStore::record_connection`（已有设备保留名称/分组/信任/备注并更新
  `last_connected`/`updated_at`；档案里没有则自动补一条 name = canonical 设备 ID 的
  最小记录）+ `save()` 原子写；随后 `invoke_from_event_loop` → `refresh_devices`
  重排列表（刚连的排最前）。写盘失败只记日志（`[设备] …`），不影响已建立的连接。
  **仅本地发起的 ID 连接**会记录；被控端入站会话、IP 直连不写档案。
- **`device-more(i)`**（WP7ab）：单击切换该设备的 `trusted`（`DeviceArchive::toggle_trusted`
  → `DeviceStore::set_trusted` + 原子 `save()`；保存失败回滚内存标记并提示）→ `refresh_devices`
  同时刷新「我的设备」与「屏幕墙」→ `device-notice` + 日志。重命名 / 分组 / 新增表单仍未接。
- **`add-device`**：仍只写页内提示 + 日志（添加表单后续接）。
- **列表滚动与空态**：真实档案可能超过 4 台，设备列表用 `Flickable` 滚动；空档案
  显示「还没有设备档案」+ 路径，命中为空显示「没有匹配的设备」；档案路径动态显示
  `device-store-path`（`$HOME` 下缩成 `~/…`）。相对时间每 30s 重算一次（「我的设备」或
  「屏幕墙」页可见时），筛选/搜索/连接成功/信任切换也会立即重算。
- **自动化**：`SGLINK_OPEN_DEVICES=1` 启动即打开「远程 → 我的设备」；`SGLINK_OPEN_WALL=1`
  （或 `2` = 只看已信任）启动即打开「远程 → 屏幕墙」（截图/冒烟用）。

## 「屏幕墙」真实设备档案驱动（WP7ab）

- **模型**：`screen-wall-tiles` 默认 `[]`（不再是 5 条静态 demo）；启动与每次
  `refresh_devices` 都经 `refresh_screen_wall` 由 `DeviceArchive::wall(filter, now)` 生成
  `VecModel<ScreenWallTile>`。字段映射（`devices::wall_tile_view`）：
  `name` = 档案名称；`device-id` = 展示 ID（`621 359 144`）；`group` = 分组标签（空 → `未分组`）；
  `trusted` = 档案信任标记；`kind` = `infer_kind(name)`（手机 0 / 桌面 1 / 笔记本 2 / 平板 3）；
  `tint` = 按 `kind` 的占位画面色调（手机浅黄 / 桌面浅蓝 / 笔记本浅紫 / 平板浅绿）。
  排序沿用 store 的最近连接降序。
- **不伪造会话字段**：档案里没有在线 / 链路 / 时延 / 只读，`ScreenWallTile` 已去掉
  `online/read-only/link/quality`；卡片只显示「已信任 / 未信任」「档案设备 · 未建立会话」
  「档案预览」占位画面，不宣称在线，也没有「N 台只读」。
- **指标**：`screen-wall-status` = `N 台档案 · M 台已信任`（顶部胶囊，绿色只表示档案已加载，
  不表示在线）；`screen-wall-metrics` = `N 台档案 · M 台已信任 · K 台从未连接`（K =
  `last_connected == None` 的档案数）；`screen-wall-readonly-count` 已删除。
- **筛选**：`screen-wall-filter(int)` 由工具栏「全部设备 ▾ / 已信任 ▾」循环切换 0 ↔ 1；
  `screen-wall-tiles` 只含命中设备，指标始终是整份档案的数。未知值按全部处理。
- **打开设备**：`screen-wall-tile-open(i)` 从**当前模型**第 i 行取 `device-id`（不缓存索引）→
  `canonical_device_id`（去空格/大写；`BD9 360 3B6` → `BD93603B6`）→ 写入 `remote-id-input`、
  切到「ID 连接」tab、`screen-wall-notice` 提示 → 调用与「连接」按钮 / 「我的设备 → 连接」
  同一份 `connect_from_input`。缺 6 位连接码时同样停在 ID 连接页提示补码；填码后点「连接」。
- **空态**：档案为空 → 「还没有设备 · 去「我的设备」添加」+ 档案路径 + 右侧「添加设备」卡；
  加载失败 → 「设备档案读取失败」+ 错误原因（不覆盖原文件）；「已信任」筛选无命中有独立文案。
- **网格**：每行 3 张（固定 322×196、列步进 334、行步进 208）。最多显示 6 台；超过 6 台在网格
  下方提示「还有 N 台档案未在屏幕墙展示 · 全部 M 台可在「我的设备」查看」。档案 ≤ 5 台时在
  网格下方给出行内「＋ 添加设备」入口。工具栏另有「＋ 添加设备」主按钮。
- **占位工具**：`screen-wall-compact` / `screen-wall-fullscreen` / `screen-wall-select` 只写
  `screen-wall-notice` 提示（暂无实时会话可精简/全屏/多选）。
- **状态胶囊**：顶部胶囊从「已连接 N 台 · M 台只读」改为档案数（不宣称在线）。

**遗留 / 边界**：档案只在启动时加载一次（外部手改 `devices.json` 需重启生效）；本页暂不提供
重命名 / 分组 / 新增表单（`add-device` 只写页内提示 + 日志）；仅本地发起的 ID 连接写最近连接
（被控端入站会话、IP 模式不写）；屏幕墙前 6 台之外的设备不在网格显示（有提示条）；
精简 / 全屏 / 选择 / 卡片右上「…」只是占位；不展示实时画面 / 在线状态 / 链路 / 时延。

## 日志（WP18a，安装后实机验证用）

桌面端把运行日志写到**安装目录的 `logs/`**，用户安装后遇到问题可直接把 `logs`
目录打包发回（设置页底部也会显示 `logs 目录：<路径>`）。

- **目录优先级**（每一项都要「建目录 + 打开当天日志文件」都成功才采用，失败继续下一个）：
  1. `$SGLINK_LOG_DIR`（仅调试/测试注入；正常安装不会设置）
  2. **可执行文件所在目录/logs** — Windows `%LOCALAPPDATA%\SgLink\logs`（per-user 安装的
     exe 同级）、Linux/zip 解压目录；macOS 就是 `SgLink.app/Contents/MacOS/logs`
  3. 仅 macOS app bundle：`SgLink.app/Contents/Resources/logs`（`Contents/MacOS` 不可写时）
  4. 平台兜底：macOS `~/Library/Logs/SgLink`、Windows `%LOCALAPPDATA%\SgLink\logs`、
     Linux `$XDG_STATE_HOME/sglink/logs` → `~/.local/state/sglink/logs`
  5. 最后 `<临时目录>/SgLink/logs`（只在前面的都不可写时才用）

  不会写 `target/`、`~/.config/sglink/logs` 或当前工作目录。`$SGLINK_LOG_DIR` 指向的
  目录不可写时同样会继续后面的候选，日志不会因此丢失（最差落到临时目录）。
- **文件名**：`sglink-ui-YYYYMMDD.log`（**本地日期**，例如 `sglink-ui-20261227.log`）。
  追加写、按天分文件、**不自动清理**；一天一个文件，进程启动时打开当天文件。
- **内容**：每行 `本地时间 级别 内容`（级别 `INFO` / `WARN` / `ERROR`），例如：

  ```
  2026-12-27 09:31:02.418 INFO  [身份] 已加载设备身份：/Users/me/.config/sglink/identity.key
  2026-12-27 09:31:02.421 INFO  启动 sglink-ui 0.1.0（macos aarch64）；设备 ID：BD93603B6；配置目录：/Users/me/.config/sglink；日志：/Applications/SgLink.app/Contents/MacOS/logs/sglink-ui-20261227.log
  2026-12-27 09:31:03.007 INFO  [信令] 已注册在线：BD93603B6 @ api.sglink.jdouzi.net:9585
  2026-12-27 09:31:20.515 INFO  [远程] 开始 ID 连接：BD93603B6 → 246813579（服务器 api.sglink.jdouzi.net:9585；回落 L1 局域网 → L2 P2P → L3 TCP 中继 → L4 TURN 中继）
  2026-12-27 09:31:23.902 INFO  [远程] 连接成功：目标 246813579，已连接：TCP 中继（尝试 3 级），建连耗时 3387 ms
  2026-12-27 09:34:05.117 INFO  [远程] 连接已断开：对端已关闭连接（对端 246 813 579，会话时长 161.2 秒，收到 4837 帧）
  ```

  同一行也会写 stderr（保持原有控制台可见性；GUI 进程没有控制台时静默）。
- **安全**：日志**绝不写连接码 / 密码 / token**（`logging::redact_code()` 提供占位辅助）；
  设备 ID 可以记录（需要展示时可用 `logging::redact_device_id()` 脱敏为前 3 位 + `***`）。
  聊天/剪贴板内容也不会进日志文件（只留在 UI 日志面板）。
- **panic**：安装 `std::panic::set_hook`，把 `message + 文件:行:列` 先写入日志
  （`ERROR [panic] …`），再调用默认 hook，保留原有崩溃输出。
- **观测点**（只加日志，不改业务逻辑）：启动（版本/OS/日志路径/配置目录/canonical 设备 ID）
  → 身份读取失败 → 信令在线注册 → 入站接受（ID 信令 / L1 LAN）→ 连接开始（ID/IP 模式、
  目标、回落层级）→ 每级失败原因（`ConnectFailed` 展开）→ 连接成功（最终层级 + 建连耗时）
  → 被控会话开始/结束 → 断开（原因 + 会话时长 + 收帧数）→ 错误（运行时/线程/解码器）。
- **清理**：直接删 `logs/` 里的旧 `sglink-ui-*.log` 即可（程序只在启动时打开当天文件，
  不持有旧文件）；磁盘占用 = 单次运行日志量 × 保留天数，没有上限，长期使用建议定期清理。
- **`log_path()`**：`packages/ui/sglink-ui/src/logging.rs` 提供 `log_dir()` / `log_path()` /
  `log_dir_label()` 供 UI 与启动日志显示；`init()` 幂等（重复调用不会重复打开文件）。

## 验证

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-ui
cargo build -p sglink-ui --bins
cargo clippy -p sglink-ui --all-targets -- -D warnings
cargo fmt -p sglink-ui -- --check
```

最近一次结果（2026-12-27，WP19g 设置 → 网络）：`cargo test -p sglink-ui` → **74 unit + 7
integration passed, 0 failed**（unit 在 61 个基础上新增 13 个：`settings` 8 个 —— 默认值 /
缺失文件 / roundtrip / 损坏回退 / 非法值逐字段回退 / 服务器地址解析与规范化 / P2P 超时范围
与 UI 文本输入 / 连接方式索引往返；`remote_flow` 5 个 —— Auto / LanOnly / P2pOnly / RelayOnly
的 `plan()` 与 L2 超时断言、`FlowPrefs` 默认值与 `NetworkSettings` 转换）；
`cargo build -p sglink-ui --bins` 通过；`cargo clippy -p sglink-ui --all-targets -- -D warnings`
干净（仅既有 Slint `padding` build-script 警告）；`cargo fmt -p sglink-ui -- --check` 干净。
设置页用 TestingBackend（软件渲染、mock time；`/tmp` 临时 harness）截图：默认「网络」tab
（`docs/design/live/90-ui-settings-network.png`，1280×800）、下拉展开态（4 档全显示、不溢出）
与「通用」tab 均正常渲染；网络表单的「保存 / 取消」回调与真实 `settings.json` 写入仅由
`cargo check/test` 编译 + `settings` 单测覆盖（**未做**真实 GUI 进程点击保存 / 取消的端到端验证）。

历史结果（2026-12-27，WP18a 文件日志）：`cargo test -p sglink-ui` → **61 unit +
7 integration passed, 0 failed**（unit 在 51 个基础上新增 `logging` 10 个单测：
`candidates_put_the_env_override_first_and_the_exe_logs_dir_next`、
`candidates_end_with_the_temp_directory_when_nothing_else_is_usable`、
`macos_app_bundle_uses_contents_macos_then_contents_resources`、
`platform_fallback_is_documented_order`、`open_log_file_skips_candidates_that_cannot_be_created`、
`log_file_name_is_the_local_date_with_yyyy_mm_dd`、`redact_code_hides_the_secret`、
`redact_device_id_keeps_only_the_first_three_characters`、
`init_is_idempotent_and_appends_single_line_records`（含 panic hook 落盘断言）、
`redact_helpers_are_stable_for_log_lines`）；`cargo build -p sglink-ui --bins` 通过；
`cargo clippy -p sglink-ui --all-targets -- -D warnings` 干净；`cargo fmt -p sglink-ui --
--check` 干净。

WP18a 真机验证（本机 macOS x86_64，`target/debug/sglink-ui`，运行约 5–8 秒后 SIGTERM）：
默认路径落在 **exe 同级 `logs/`**（`target/debug/logs/sglink-ui-20261227.log`），
`SGLINK_LOG_DIR=/tmp/sglink-log-evidence` 时落到该目录；同一行同时出现在 stderr。真实日志
（最后一次运行，`target/debug/logs/sglink-ui-20261227.log`）：

```
2026-12-27 10:07:49.479 INFO  [身份] 已加载设备身份：/Users/…/.config/sglink/identity.key
2026-12-27 10:07:49.788 INFO  启动 sglink-ui 0.1.0（macos x86_64）；设备 ID：7A49D8420；配置目录：/Users/…/.config/sglink；日志：/…/target/debug/logs/sglink-ui-20261227.log
2026-12-27 10:07:49.788 INFO  [身份] 已加载连接码：/Users/…/.config/sglink/access.code（值不写日志）
2026-12-27 10:07:50.439 INFO  [LAN] 监听 0.0.0.0:9587 失败：i/o error: Address already in use (os error 48)；5 秒后重试（不影响 ID 信令）
2026-12-27 10:07:50.695 INFO  [信令] 启动在线保活与入站接入：api.sglink.jdouzi.net:9585（设备 ID 7A49D8420）
2026-12-27 10:07:53.723 INFO  [信令] 注册/保持在线失败（api.sglink.jdouzi.net:9585）：link error: websocket error: WebSocket protocol error: Handshake not finished；5 秒后重试
```

（该次运行时本机 9587 已被另一个进程占用（`Address already in use`，是错误日志路径的实证，
监听循环按设计 5 秒后重试、不影响 ID 信令）；公共服务器 WebSocket 握手未完成 → 记了一条重试
日志，属环境/服务器侧，不是日志模块问题。）
**未做**：安装包（dmg/msi）内的日志路径与「设置页 log-dir 文案」的真实 GUI 截图验证
（slint 编译通过、`set_log_dir` 已接线；设置页渲染未截图）。

历史结果（2026-12-25，WP7u）：`cargo test -p sglink-ui` → **40 unit + 7 integration
passed, 0 failed**（unit 在 WP5b 的 36 个基础上新增 `remote_flow` 4 个 LAN 单测：
`lan_address_uses_the_9587_port`、`lan_failure_messages_are_actionable`、
`lan_success_message_contains_transport_and_target`、
`lan_listener_handle_updates_the_code_for_rebinding`）；`cargo build -p sglink-ui --bins`
通过；`cargo clippy -p sglink-ui --all-targets -- -D warnings` 干净（仅既有 slint `padding`
build-script 警告）；`cargo fmt -p sglink-ui -- --check` 干净。

WP7ab（2026-12-26，屏幕墙真实档案驱动）：`cargo test -p sglink-ui` → **45 unit + 7 integration
passed, 0 failed**（unit 在 40 个基础上新增 `devices` 5 个屏幕墙单测：
`wall_tiles_map_real_archive_records_to_screen_wall_fields`、
`wall_page_is_empty_for_missing_archive_and_metrics_stay_zero`、
`wall_page_counts_and_filters_real_records_without_fake_link_metrics`、
`toggle_trusted_flips_persists_and_drives_wall_counts`、
`toggle_trusted_refuses_corrupt_archive_without_overwriting_it`）；
`cargo build -p sglink-ui --bins` 通过；`cargo clippy -p sglink-ui --all-targets -- -D warnings`
干净；`cargo fmt -p sglink-ui -- --check` 干净。屏幕墙用 TestingBackend 探针
（`/tmp/ui-wall-shot`，复用 `sglink_ui::devices::DeviceArchive::wall` + 与 `main.rs`
同形的模型映射，完整 `MainWindow` 软件渲染 1280×800）验证：7 台 / 4 已信任档案 → 6 张卡片 +
「还有 1 台档案未在屏幕墙展示」提示 + 胶囊「7 台档案 · 4 台已信任」+ 指标「… · 2 台从未连接」；
`filter=1` → 4 张已信任卡片；空档案 → 「还没有设备 · 去「我的设备」添加」；损坏档案 → 错误原因；
5 台 → 5 张卡片 + 行内「＋ 添加设备」；`toggle_trusted` 两次落盘后 `trusted` 由 4 → 6 且
`devices.json` 重新加载后一致。**未验证**：真实 GUI 进程里鼠标点击卡片/筛选/信任切换的端到端
（回调层仅编译 + 纯函数单测 + 渲染探针覆盖）。

「我的设备」页面用 TestingBackend（软件渲染、mock time；`/tmp` 下临时 harness）验证：
真实 `devices.json`（7 台 / 4 已信任）→ 页头「7 台 · 4 已信任」、chip「全部 7 /
已信任 4」、列表按最近连接排序（`2 分钟前` / `N 分钟前` / `昨天` / `3 天前`）；
`device-filter=2` →「当前显示 2」+ 办公两台；搜索 `办公室` → 名称 + 备注命中两台
（书房主机 / 办公室电脑）；空档案 →「还没有设备档案」空态 + 路径；4 行以上出现
「共 N 台 · 滚动查看全部」提示。TestingBackend 模拟滚轮（`PointerScrolled`）后
列表从第 1 行滚到第 3 行（出现 `客厅平板` / `上周`、`iPad Air` / `BD9 360 3B6` /
`从未连接` 等后续行，列表区域像素变化）→ `Flickable` 滚动真实生效。截图未入库（本轮交付说明里的
`/tmp/ui-devices-shot/{real,empty,filter-office,search-note}.png`；真实 GUI 进程在
本机当前 Space 未显示出窗口，改用 TestingBackend 渲染）。

无 GUI 冒烟（`cargo run -p sglink-ui --example flow_pair_smoke`，真实 server + xcap）：
`spawn_presence` 注册 → `connect_flow` 强制 offerer 建连（L2 超时后 `TCP 中继（尝试 3 级）`）
→ 被控端 `accept_incoming` → `HostSession` 开始发送 1280×720@30（`输入注入不可用：…；
画面仍可传输`）→ 控制端 `ControllerSession` 收到 3 帧（1280×720，关键帧 + 增量帧，PTS
0/33/66）→ YUV→RGBA 3,686,400 字节 → 发送 Tap（29 B）+ Key down/up（31 B each）→ 正常退出。

无 GUI 冒烟（WP7u，`cargo run -p sglink-ui --example lan_pair_smoke`，真实 xcap 采集，
9587 空闲）：`spawn_lan_listener("ABC234", "BOB000001", …)` → `[LAN] 正在监听
0.0.0.0:9587（6 位连接码握手）` → 控制端 `lan_connect("127.0.0.1:9587", "ABC234",
"ALICE0001", "SgLink 电脑")` 返回 `局域网直连` → `[LAN] 接受来自 ALICE0001 的局域网连接
（局域网直连）` → `[被控] 开始向 ALICE0001 发送画面（局域网直连，1280×720@30，输入映射
2560×1440）` → `ControllerSession` 收到 3 帧（1280×720，seq 0/1/2，PTS 0/33/66，首帧关键帧）
→ YUV→RGBA 3,686,400 字节 → Tap（29 B）+ Key down/up（31 B each）→ 关闭后 `host_peer=None`
且监听循环继续。控制端直接关闭连接时被控侧会记一条 `会话异常结束：… Broken pipe`（预期，
控制端已收够帧退出）。**未验证**：真实 GUI 进程里点「IP 连接」按钮（该回调 →
`spawn_lan_connect` 与冒烟共用 `lan_connect` / `run_controller_session`，UI 层仅由
`cargo test` / `cargo build` 编译验证）；两台真机跨设备 LAN、防火墙放行、连接码重新生成后
的 9587 重绑仅由 watch 单测覆盖。
