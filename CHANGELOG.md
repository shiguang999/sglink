## [Unreleased] — 2026-12-31：按三家对比回退 TURN 端口段（回到单端口；主路径 = STUN 打洞 + TCP 中继）

### Changed
- **不需要 TURN 端口段**（按 [调研-端口对比-三家与SgLink.md](docs/ai/调研-端口对比-三家与SgLink.md)：只有 CrossDesk(WebRTC) 要 TURN 段；
  RustDesk 21116/UDP 打洞 + 21117/TCP 中继、mxpyrd 9528/UDP STUN 打洞 + 9528/TCP 中继 —— 都是「**一个 UDP 打洞 + TCP 中继**」）。
  SgLink 对应：**L2 = 9585/UDP STUN 打洞**（v0.4.3 gather 修复后可用）+ **L3 = 9585/TCP 自研中继**；L4 TURN 仅可选兜底。
- 回退 `deploy/docker-entrypoint.server.sh` / `deploy/compose.remote.yaml` 的端口段改动：恢复 `--multiplex-peer --multiplex-peer-port=9586`
  与 `9586:9586/udp`（单端口）。远端容器已重建（healthy，coturn 参数确认 --multiplex-peer）。
  （`--multiplex-peer` 不支持两端 relay-only → L4 在单端口下不可用，文档已写明；要 L4 才需端口段。）
- 用户只需放开：**9585/UDP（STUN/TURN 控制 + 打洞）+ 9585/TCP（信令/自研中继）**（9586/UDP 单端口保留为可选）。

## [Unreleased] — 2026-12-31：TURN 中继改端口段（去 multiplex-peer）

### Fixed
- **L4 TURN relay-only 两端不通的根因**：`--multiplex-peer` 让所有 TURN allocation 共用同一个中继地址（公网 IP:9586）→
  两端都走 TURN 时 relay 候选相同（文档早有记载：coturn `400 Peer address already used by another multiplex-peer allocation`）。
  `deploy/docker-entrypoint.server.sh` 去掉 `--multiplex-peer/--multiplex-peer-port`，改 `--min-port=9586 --max-port=9596`（11 个端口，够 ~5 路 L4 并发；按需调大）；
  `deploy/compose.remote.yaml` 端口发布改 `9586-9596:9586-9596/udp`。远端容器已用新 entrypoint 重建（healthy，已发布 9586–9686/UDP）。
  **路由器/防火墙还需放行 UDP 9586–9596**（原来只放 9586）。
- 说明：本次用 `docker compose up -d` 重建 + `docker cp` 新 entrypoint 生效；镜像里 entrypoint 仍是旧的，下次构建镜像（v0.8.0）会带上。

## [Unreleased] — 2027-01-02：v0.4.7 WebRTC 大消息分片（连不上修复）+ Windows 界面修正

### Fixed
- **WebRTC（L2/L4）大消息发送失败 → 会话异常结束**：`flow error: webrtc error: outbound packet larger than maximum message size`
  （SCTP DataChannel 单条消息上限 64 KiB；v0.4.6 升 1080p 后 H.264 关键帧经常超过）。新增 `sglink-flow/src/rtc_frag.rs`：
  二进制消息按 **32 KiB 分片**（`0x00||整条` / `0x01||total(u32 BE)||offset(u32 BE)||payload`），`RtcConnection` 发送分片、
  接收端 `RtcReassembler` 重组（收满 total 才交付 `Message::Bytes`）；单测 3 个（小消息整条 / 200 KiB 分 7 片重组 / 乱序报协议错）。
- **Windows 启动多弹一个黑色控制台窗口**：`sglink-ui/src/main.rs` 加 `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`
  （debug 构建仍保留控制台）。
- **Windows 页面右侧/底部大片空白**：两列加 `vertical-stretch` 等高；内容 VerticalLayout `height: max(视口高, preferred)` +
  各 tab `vertical-stretch: 1` + 页脚前 spacer（页脚压到最底）。

### Changed
- **公网连接卡压缩为两行**：`公网连接 ● 已在线 … [网络设置] [停止/启动]` + 服务器地址一行。
- **右上角状态**：原来是「未连接」；现在显示 `已连接（+传输）` / **已在线 · 局域网** / 连接中… / 仅局域网。
- **本机 IP 下拉新增「所有网卡（0.0.0.0）」**：选它 = `lan_select_ip("-")` → 监听全部网卡。原因：Mac 的 `settings.json`
  里 `lan_listen_ip` 之前被设成了 `10.37.129.2`（虚拟网卡）→ 只监听那个 IP → Windows 连不到 → 日志
  `L1 局域网直连=超时（2000 ms）` → 回落 L2。默认/推荐选「所有网卡」。
- **密码图标按钮收紧**：4 个 40×30 → **26×26**、间距 4 → 2、图标 16 → 14（x 偏移 6）。

## [Unreleased] — 2027-01-02：v0.4.6 远程页精简 + 顶部固定 + LAN 流错位修复（卡顿/花屏根因）+ 1080p

### Fixed
- **局域网远程卡顿 / 花屏的根因**：`Connection::recv_timeout` 用 `tokio::time::timeout(conn.recv())` 包 LAN 的 `read_exact` 逐字段读——
  超时打断会丢掉已读的帧头字节 → 后续把 payload 当长度解析 → `LAN frame length 27418996 exceeds max 16777216`
  （实机日志，25.5s 后断流；另有「收到 0 帧」的 9s 会话）。**修复**：`LanConnection` 的读端改为 `LanReader { stream, buf }`：
  只通过取消安全的 `read` 往 `buf` 追加（读成功后才 extend，超时不会留下 0 填充）、从缓冲解析完整帧 →
  `recv_timeout` 超时不再丢半帧。新增回归测试 `lan_recv_timeout_is_cancel_safe`（200 KB 帧 + 5ms 超时轮询 + 后续文本帧）。
- **清晰度**：被控端采集/编码分辨率按主显示器宽度选择 —— ≥1920 用 **1920×1080@30**（预算 8.5 Mbps / 上限 10 Mbps），
  否则 1280×720@30；`choose_capture_resolution` + 单测。

### Changed
- **远程页精简（参考 mxpyrd）**：删除冗长说明——连接设备卡的长描述、固定密码说明、「连接提示」三行块、连接按钮下的默认提示
  （`remote-connect-result` 只在非空时显示）。
- **顶部固定 / 下方滚动**：页头（标题 + 连接状态）与 Tab 栏移出 `Flickable`，只有内容滚动。

## [Unreleased] — 2027-01-02：v0.4.5 界面改造（远程页对称 / 公网连接开关 / IP 下拉 / toast / 可缩放窗口）

### Changed
- **远程页左右对称、不留空白**：左列 `本机` 卡改为 `horizontal-stretch: 1`（与右列等宽，各 50%）；
  左列新增 **`公网连接` 卡**（启动/停止 + 在线状态胶囊 + 服务器地址 + 网络设置入口），与右列上下对齐；
  右列 `连接设备` 卡底部用 **「连接提示」** 三行替代空占位。远程页内容放进 `Flickable`（窗口变小时可滚动）。
- **公网连接 = 启动/停止（判断本机 ID 连接是否可用）**：`PresenceHandle` 新增 `enabled` watch 通道 +
  `set_enabled/is_enabled`；`run_presence` 在停止时退出本轮、外层循环等待重新启动（不注册信令、不接受 ID 入站；
  局域网 / IP 直连不受影响）。`RemoteFlowState` 增 `presence_enabled/presence_online`；UI `public-enabled/public-online`
  + `toggle-public` 回调 + 每 400ms 刷新状态（已在线 / 连接中 / 未启动）。
- **IP 连接：本机 IP 下拉选择**（参考 CrossDesk）：原来的网卡单选列表改为下拉框（显示已选 IP，点开列出本机所有网卡 IP，
  点选 → `lan-select-ip` 并收起）；`ip-dropdown-open` 状态。
- **提示改 toast（tips）**：`copy-notice` / `lan-save-result` 不再内联显示（去掉占版面的内联 Text），
  改由 `changed` 处理器写入 `toast-text`，底部居中的浮层显示，`Timer` 2.6 秒自动消失。
- **窗口缩小 + 自由缩放**：`MainWindow` `width/height` → `preferred-width: 1180px / preferred-height: 740px`
  （Slint 用 width/height 会把窗口锁死），`min-width: 900px / min-height: 560px`；`MirrorWindow` 同样改 `preferred-*`
  （min 640×400）可自由缩放。移除远程页 `min-width: parent.width - 216px` 的固定窗口 hack；屏幕墙网格列数随窗口宽度自适应
  （`screen-wall-columns`，1–3 列），空态 `EmptyWallState` 也改自适应宽度。
- **版本号动态显示**：侧栏 / 设置页不再硬编码 `SgLink 0.2.0`，改 `app-version`（Rust 用 `CARGO_PKG_VERSION` 填）。
- 自动化：`SGLINK_OPEN_REMOTE_TAB=1` 启动即打开「远程 → IP 连接」（截图用）。

## [Unreleased] — 2026-12-31：v0.4.4 被控端系统声音 loopback（虚拟声卡设备选择 `SGLINK_AUDIO_INPUT`）

### Added
- **系统声音 loopback（经虚拟声卡）**：被控端音频输入支持 `SGLINK_AUDIO_INPUT=<设备名或 ID>`（`sglink-audio::CaptureConfig.device`）：
  把系统输出路由到虚拟声卡（macOS BlackHole 2ch / Windows VB-CABLE / Linux PulseAudio/PipeWire monitor 源），
  再让被控端以该设备为输入 → 声音经 Opus 发给控制端播放。未设置 = 系统默认输入（麦克风，原对讲行为）。
- 打开失败时日志列出**可用输入设备**（`enumerate_inputs`）帮助选择；成功时日志写设备名与来源（`SGLINK_AUDIO_INPUT 指定` / `默认输入设备`）。
- 单测：`audio_input_device_from`（trim / 空串 → 默认）。

### Not done
- **原生 loopback API**（Windows WASAPI loopback、macOS ScreenCaptureKit audio）未实现 —— 现在靠虚拟声卡设备（不依赖平台 API，三平台一致）。

## [Unreleased] — 2026-12-31：v0.4.3 L2 P2P 打通率（ICE gathering 超时降级 + L2 gather 预算 2.5s）

### Fixed
- **L2 P2P 打不通（`create_offer` 10s 超时 `timed out waiting for ICE gathering to complete after 10s`）**：
  实测 webrtc-rs 0.21.5 的 gathering 只在「所有 STUN 事务都有结果（响应或超时）」后才 Complete；多网卡 / VPN TUN 下
  只有部分接口能收到 STUN 响应（本机：198.18.0.1 收到 srflx；10.37.129.2 / 192.168.1.238 / 10.211.55.2 无响应）→ 等满 10s 被 sglink-rtc 的
  `gather_timeout` 判失败 → L2 必失败、落 L3。**修复**：`wait_for_gathering` 超时不再返回 `GatherTimeout` 错误，而是 log::warn 后
  **带着已收集到的候选（host + 可达接口的 srflx）继续**；`RtcConfig::l2` / `l2_url` 的 `gather_timeout` 10s → **2.5s**（L2 预算 12s 内）。
- 实测（真实 STUN `api.sglink.jdouzi.net:9585`，本机两 peer）：`gather_timeout=2.5s` 时 offer 2.09s / answer 2.16s →
  connected 0.29s → DataChannel open → text received；总 4.76s（改前：10s 超时直接失败）。SDP 含 host + srflx。
- 新增 `sglink-rtc/examples/stun_probe.rs`（真实 STUN 探针：gather 用时 / SDP 候选 / connected / 文本收发；`SGLINK_RUST_LOG=webrtc|rtc_ice` 可看 webrtc-rs 日志，
  `SGLINK_GATHER_SECS` 调超时）与 `tests/gather_fallback.rs`（STUN 不可达 → 降级 host 候选仍连通）；`sglink-rtc` 增加 `log` 依赖。
- 说明：STUN 本身已正常（此前 TURN 401 是测试脚本 txid bug）；L2 失败是 gathering 超时处理问题。

## [Unreleased] — 2026-12-31：TURN 401 修复（测试脚本 txid 匹配 bug）+ TURN 公网中继地址

### Fixed
- `scripts/check-turn-alloc.py`：两次 `recvfrom` 改为按事务 ID（`data[8:20] == txid`）匹配 —— coturn 会重传 401 challenge，
  旧脚本把重传的 401 当成第二次响应 → 长期误报 `Allocate FAILED code=401`。修后 `Allocate OK type=0x0103 relayed=… lifetime=600s`
  （LAN / 域名 / 公网三条路径均通过）；coturn `--verbose` 日志也显示 `ALLOCATE processed, success`。
- `SGLINK_TURN_EXTERNAL_IP`（`.env.remote`）由 `192.168.1.100` 改为公网 `124.126.140.176` 并重新部署 → relayed 地址为
  `124.126.140.176:9586`（公网客户端可用）。服务端镜像仍 v0.7.0，entrypoint 未改（`stateless-nonce` 默认开即可）。

## [Unreleased] — 2026-12-31：v0.4.2 录制 MP4（P2-6 完成）

### Added
- **P2-6 录制 MP4**：新 `sglink-ui/src/record.rs`（`mp4` crate `Mp4Writer`）：
  `split_annexb` / `annexb_to_avcc` / `find_sps_pps`（SPS=7/PPS=8）/ `contains_idr`；`Mp4Recorder::create/push_annexb/finish`
  （timescale 1000，样本时长 1000/fps，is_sync=IDR）。
- 控制端 `run_controller_session`：录制请求（`record::is_record_requested()`）时用 OpenH264 重编码当前解码帧 →
  `Mp4Recorder`（默认写系统临时目录 `sglink-record-<unix秒>.mp4`，日志 `[远程] 开始录制：<path>` / `录制结束：N 帧`）；停止或会话断开收尾。
- 远程画面窗口顶栏新增「录制 / 停止录制」按钮（`recording` 属性 + `frame-record(bool)` 回调）。

## [Unreleased] — 2026-12-31：v0.4.1 音频对讲（P2-4 首版，麦克风 → 扬声器）

### Added
- **P2-4 音频（对讲）**：被控端 `MicAudioSource`（`sglink_audio::MicCapture` 适配 `sglink_stream::AudioSource`）→
  `HostSession::with_audio_source` + `HostSessionConfig.audio = Some(HostAudioConfig::default())`（默认 48kHz 立体声 20ms Opus）；
  控制端 `Incoming::Audio` → `OpusDecoder::decode` → `PcmFrame::new` → `SpeakerPlayback::enqueue_frame`。
  麦克风/扬声器不可用时自动跳过并写日志（不影响画面）；`sglink-ui` 新增 `sglink-audio` 依赖。
- 说明：这是**麦克风对讲**（被控端麦克风 → 控制端扬声器）；「被控端系统声音（loopback）」仍未做（缺平台采集源）。

## [Unreleased] — 2026-12-30：v0.4.0 多显示器切换（P2-2）

### Added
- **P2-2 多显示器**：`DisplayInfo` + `LinkMessage::Displays(Vec<DisplayInfo>)`（被控端会话开始发显示器列表）；
  `InputEvent::SelectDisplay { index }` → `HostSession::handle_input` → `FrameSource::select_display`（新默认方法，
  `XcapFrameSource` 实现：按同目标尺寸新建 `ScreenCapture`、丢弃旧 worker、重启抓帧）；`Box<T>` 委托。
- 远程画面窗口顶栏新增「显示器 n/N」按钮：收到列表后显示数量，点按循环 → `frame-display(index)` → `InputEvent::SelectDisplay`。
- `sglink-input` 映射对 `SelectDisplay` 返回空（非桌面输入）。

## [Unreleased] — 2026-12-30：v0.3.6 `sglink-ui/src/main.rs` 拆分（P0-2 收尾）

### Changed
- **P0-2 最后一项**：`packages/ui/sglink-ui/src/main.rs`（3081 行）→ `src/app/`（mod/identity/settings/interconnect/accounts/remote/session/mirror/devices，
  13 个入口 `src/main.rs` + 3291 行模块）；纯重构、行为不变；`cargo test -p sglink-ui` 105 passed。
  `docs/dev/计划-v10` 的 P0-2 全部完成（flow.rs / admin.rs / db.rs / main.rs）。

## [Unreleased] — 2026-12-30：v0.3.5 截图到剪贴板（P2-6 首版）

### Added
- **截图到剪贴板**：远程画面窗口顶栏「截图」按钮 → 取当前画面（Slint Image → `to_rgba8()`）→ `arboard::Clipboard::set_image`
  写入本机剪贴板（日志 `[远程] 已截图到剪贴板（WxH）`）。无画面时打日志提示。

## [Unreleased] — 2026-12-30：v0.3.4 相对鼠标（P1-6）

### Added
- `InputEvent::MoveRel { dx, dy }`（归一化到远端屏幕宽高的相对增量）；`DesktopInput::MouseMoveRel { dx, dy }`（像素）；
  `sglink-input` 映射（clamp ±1 × 屏幕宽高）→ `EnigoInjector` 用 `move_mouse(dx, dy, Coordinate::Rel)` 相对注入。
- 远程画面窗口顶栏新增「相对鼠标」开关：开启后指针移动发相对位移（按画面区实际绘制宽高归一化），点击/右键/滚轮不变；
  适合游戏/相对模式（Slint 无指针锁定，本地光标仍会到窗口边缘）。

### Changed
- **P0-2 拆分第三项**：`sglink-server/src/db.rs`（1114 行）→ `src/db/`（9 文件：mod/types/schema/store/users/devices/announcements/risk/admin）；
  `cargo test -p sglink-server` 56 passed。

## [Unreleased] — 2026-12-30：v0.3.3 画质档位（P2-1 首版）+ 全屏（P1-3）

### Added
- **P2-1 画质调节（首版）**：`InputEvent::VideoSettings { fps, bitrate_bps }`（0=不变）；`HostSession::handle_input` 收到后
  运行时改编码器 `set_fps` / `set_bitrate`（失败保留旧配置）；帧间隔改为每帧按当前编码器 fps 重算，改 fps 立即生效。
  远程画面窗口顶栏新增画质按钮循环：**流畅 15fps/1.5Mbps → 均衡 30fps/4Mbps → 高清 30fps/8Mbps**。
- **P1-3 全屏**：远程画面窗口顶栏「全屏 / 退出全屏」按钮（Slint Window `full-screen`）；全屏时 FocusScope 键盘捕获照常。

## [Unreleased] — 2026-12-30：v0.3.2 反向剪贴板 + flow.rs 拆分（P0-2 第一项）

### Added
- **P1-5 反向剪贴板（被控端 → 控制端）**：`ClipboardBridge::get_text`（默认 `None`）；`HostSession::run` 每 500ms 读本机剪贴板，
  文本变化 → `LinkMessage::Event(InterconnectEvent::ClipboardText)`；`last_clipboard` 防回声（收到控制端文本时也记下）。
  `sglink-ui` 的 `ArboardClipboard::get_text`（arboard）；控制端 `run_controller_session` 改用 `next_message_timeout` 处理
  `Incoming::Other(LinkMessage::Event(ClipboardText))` → 写本机剪贴板。剪贴板文本同步现为**双向**。

### Changed
- **P0-2 大文件拆分（第一项）**：`sglink-flow/src/flow.rs`（1859 行）→ `src/flow/` 目录模块（mod.rs / types / client / connect / accept /
  lan / rtc / relay / signals / tests）；对外 API 与行为不变；`cargo test -p sglink-flow` 全绿（58 unit + 各 e2e）。

## [Unreleased] — 2026-12-30：v0.3.1 剪贴板文本同步（P1-5，控制端 → 被控端）

### Added
- `InputEvent::Clipboard { text }`（sglink-interconnect）；`sglink-input` 映射不产生桌面输入。
- `sglink-stream`：`ClipboardBridge` trait（`set_text`）+ `HostSession::with_clipboard(Box<dyn ClipboardBridge>)`；
  `HostSession::handle_input` 收到 `Clipboard` 时写本机剪贴板（不注入输入）。
- `sglink-ui`：`ArboardClipboard`（arboard）接进被控端 `HostSession`；控制端 `run_controller_session` 每 500ms 轮询本机剪贴板，
  文本变化 → `InputEvent::Clipboard`（走 input 通道，「仅观看」自动丢弃）。
- 方向：**控制端 → 被控端**（本机复制 → 远端可直接粘贴）。反向（被控端 → 控制端）尚未做（需控制端处理 `LinkMessage::Event`）。

## [Unreleased] — 2026-12-30：TURN 401 排查（未修）

- `docs/ai/调研-TURN-401-Docker端口转发.md`：排除凭据/secret/realm/coturn 参数；`--stateless-nonce=false` 无效（已撤回）；
  容器内认证通过、经 Docker 端口发布 401 → 疑 UDP userland proxy 源地址/端口问题。L4 TURN 仍不可用。

## [Unreleased] — 2026-12-30：v0.3.0 输入完整性（P1）

### Added
- **鼠标右键 / 中键**：远程画面窗口 `pointer-event` 支持 right/middle → `InputEvent::Button { button: 1|2 }`（被控端右键菜单/中键可用）。
- **滚轮**：`InputEvent::Wheel { delta_x, delta_y }`（刻度）；Slint `scroll-event` 像素增量按 40px≈1 刻度换算 → 被控端 enigo 滚动。
- **键盘**：`InputEvent::KeyName { name, down }`（DOM 风格键名 `KeyA`/`Digit1`/`Enter`/`Escape`/`ArrowUp`/`ControlLeft`…）+
  `sglink-input::named_key_from_name`；远程画面窗口 `FocusScope`（`key-pressed`/`key-released`）→
  - 可打印字符 → `InputEvent::Text`（支持中文/输入法）；
  - 控制字符（`\n` `\t` `\u{8}` `\u{1b}` …）→ KeyName；
  - Ctrl/Alt/Meta 快捷键 → 合成「修饰键 down → 键 down/up → 修饰键 up」（如 Ctrl+C）。
- 计划-v10 状态：P1-1（右键/中键/滚轮）、P1-2（键盘基础）、P1-4（文本）首版完成。

## [Unreleased] — 2026-12-30：架构规范（ADR-0006）+ 功能对齐计划 v10 + 注释中文化

### Added
- `docs/ai/计划-v10-功能对齐.md`：对标 crossdesk / mxpyrd / rustdesk 的完整功能矩阵 + 阶段 P0–P6 + WP 验收 + 里程碑。
- `docs/dev/adr/0006-包与模块结构-高内聚低耦合.md` + `docs/ai/调研-参考项目架构与我们的结构.md`：保留 `packages/`；包内按能力分子目录
  `src/<capability>/mod.rs`；依赖规则 / 何时拆 / 迁移步骤。架构总览 §3.2/§4.2 增补。

### Changed
- 全仓代码注释中文化（`packages/**`、`apps/**` 的 .rs/.slint/.js；SPDX/代码围栏/协议记号除外）。
- `apps/web-v7` 确认在用（9589 内嵌）且已提交，保留；`apps/web/` 本地副本 gitignore。

## [Unreleased] — 2026-12-29 晚：v0.2.1 修复（L1 Windows 候选 / 界面 / 拖动）

### Fixed
- **L1 局域网直连在 Windows 被控端永远失败**：`lan_local_ipv4_addresses()` 的 `#[cfg(not(unix))]` 分支直接返回空列表 →
  Windows 的 `lan_candidate.ips = []` → 控制端拿不到候选，L1 必失败回落 TCP 中继。新增 Windows 枚举（UDP 路由探测 +
  `ipconfig` IPv4 token 解析，语言无关；过滤 255.x 掩码），`sglink-ui/lan_ifaces.rs` 在 Windows 也改用同一枚举。
- **连接成功日志增加逐级结果**：`连接成功：…；各级：L1 局域网直连=失败（…）；L2 P2P 直连=超时；L3 TCP 中继=成功`。
- **拖动**：新增 `InputEvent::Move` / `InputEvent::Button`（`sglink-interconnect`）+ `sglink-input` 映射；远程画面窗口
  指针按下/移动/抬起 → Move + 左键 Button down / Move / Button up（被控端 enigo 可拖动窗口、选中文字）；旧链路仍回退 Tap。
- **界面**（`sglink-ui`）：
  - 侧栏「未登录 · 点此登录」点不动：`TouchArea` 在 `HorizontalLayout` 里被压成 0 宽 → 外层改 `Rectangle` + 铺满的 TouchArea，走 `open-account-page`。
  - 输入框文字不垂直居中：所有 `TextInput` 加 `vertical-alignment: center; height: parent.height; y: 0`。
  - 本机卡片下方大片空白：去掉两张卡片的固定高度（按内容自适应）。
  - IP 连接页按 crossdesk：大字段显示**选中的本机 IP:端口** + 复制图标；下方网卡单选列表（切换 IP）；修改端口 + 应用端口。
  - 复制 / 隐藏-查看 / 刷新 / 编辑 全部换成 SVG 图标（`ui/icons/*.svg`）；新增 `copy-local-address`。
  - 「设备 … 菜单」的关闭/动作/提交、以及「添加设备」表单的关闭/提交回调在 Slint 里有声明但 **Rust 从未接线** → 弹窗关不掉；
    本轮在 `main.rs` 接线（重命名 / 改分组 / 信任 / 删除 / 添加设备 均落到设备档案并刷新列表）。

## [Unreleased] — 2026-12-29：v0.2.0 收口（远程页 v2 / 局域网 L1 直连 / 账号登录）

### Added
- **局域网 L1 直连**（`sglink-flow`）：`Level::LanDirect` 实现。控制端 `/ws` 发 `lan_candidate_request` → 对端回
  `lan_candidate`（本机 LAN IPv4 列表 + 端口）→ 控制端对候选 `lan_connect`（9587/TCP + 6 位连接码）；失败按原 L2→L3→L4 回落。
  新增 `lan_local_ipv4_addresses()`（多网卡枚举/过滤/排序）、`FlowConfig::with_lan_listen_port` / `with_lan_candidate_ips`。
- **固定密码 + 临时密码**：`FlowConfig::with_connection_codes([fixed, temp])`；`access.code`（固定、可编辑）与
  `access.temp`（临时、刷新即换）任一通过认证。
- **远程页 v2**（Slint）：本机 ID 复制；密码 固定/临时 切换、复制、隐藏/查看、刷新、编辑（弹层，固定码可自定义）；
  「仅观看」开关（`only_view` 持久化 + `FlowInputChannel::set_only_view`）；近期连接来自真实设备档案，点击卡片直接带出目标连接；
  IP 连接：**多网卡列表**（`lan_ifaces.rs`）切换监听 IP、**修改监听端口**（`settings.json` 的 `lan_port` / `lan_listen_ip`）。
- **账号登录**（`sglink-ui/src/account.rs`）：`POST /api/auth/register|login`、`GET /api/auth/me`、`POST /api/auth/logout`、
  `GET /api/devices`；token 存 `account.json`（0600），登录后 `POST /api/devices` 上报本机；账号页（page 4）真实登录/注册表单 +
  「我的设备（账号）」列表（刷新 / 连接 / 退出登录）。

### Changed
- `Cargo.toml` workspace version → **0.2.0**（日志「启动 sglink-ui 0.2.0」与界面版本一致；此前日志一直打印 0.1.0）。
- `sglink-server` v0.7.0：管理台 7 页 + 登录（Cookie+CSRF）/ 新 API；Web 客户端改版 v1；镜像 v0.7.0 已部署。
- 客户端 v0.1.3 → v0.1.5：会话诊断日志（等待首帧/收到首帧/会话结束）、被控端「断开被控」按钮、远程画面窗口改为「电脑被控端」界面
  （真实链路/分辨率/fps/渲染耗时，去掉手机镜像占位），画面区点击映射到远程画面（contain 留边换算）。
- 文档：`docs/ai/计划-v9-收口.md`（本计划）；`docs/dev/近期变更.md` 2026-12-29 条目。

### Fixed
- `sglink-ui` 单元测试：HTTP mock 读完整请求体（修偶发 `Invalid argument (os error 22)`）；`lan_ifaces` fixture 空白；近期连接 id 小写断言。
- 已知未解：TURN Allocate 公网 401（coturn 4.19.2 `stateless-nonce`，计划 §43 待办）；键盘输入到电脑被控端未做。

## [Unreleased] — 2026-12-28：服务端 v0.6.0 单容器 / 安装包 v0.1.2 / docs 四类重组

### Changed / Added
- 服务端镜像 **v0.6.0**：coturn 4.19.2 并入 `sglink-server` 单容器（一个镜像、一个 compose service）；compose 发布 `9585/tcp` + `9585/udp` + `9586/udp`；旧独立 `sglink-coturn-multiplex` 已停并删除；详见 `deploy/README.md` §1.10。
- 默认服务器 **`api.sglink.jdouzi.net:9585`**；`sglink.jdouzi.net` = Web 页面（HTTPS 反代 9589）；TURN 凭据 URL 同用 api 域名。
- 9585/TCP 新增 `GET /mxpyrd` WS 载具；Web 端 L3 默认 `/mxpyrd`，失败回退旧 `/relay`；`?l3proto=mxpyrd|legacy` 可指定。
- 桌面安装包 **v0.1.2**：macOS x86_64 + arm64、Windows x64（Setup exe / portable zip）+ SHA256SUMS。
- 文档：`docs/` 重组为 `dev/`（开发）、`deploy/`（部署）、`usage/`（使用）、`ai/`（AI 开发，含计划/调研/参考/归档）；新增 `docs/usage/使用指南.md`、`docs/dev/近期变更.md`；`client/` 的 ignored 残留已删除。详见 `docs/dev/近期变更.md`。

### Fixed
- `sglink-flow`：`accept_incoming` 改为并发尝试（`JoinSet`，先成功者胜；有尝试在途时继续收后续候选）→ 慢 L2 不再堵住随后的 `relay_token`；新增 2 个回归测试（commit `4522968`）。
- `sglink-flow`：TURN URL 选择只认 `turn:` / `turns:`（`stun:` 不再被当成 TURN URL）→ 修 L4 `Relay-only ICE ... no TURN servers`。

## [Unreleased] — v8 远程控制主线 S0–S15（2026-12-25/26）

> 本阶段把「远程控制」从文档/原型推进到**可运行、可验证的全栈实现**：Rust 服务端（信令 + 自研 TCP 中继 + 管理台 + Web）、
> 四级回落连接引擎（L1 LAN / L2 P2P / L3 TCP 中继 / L4 TURN）、6 位连接码认证、H.264 屏幕传输、桌面输入注入、
> 音频（Opus + AEC/NS/AGC）、Slint 桌面客户端、Web 客户端（WebCodecs + L3 WebSocket 兜底）、Android（Rust + Slint）控制端与被控端探针。
> 每个阶段均提交并推送 GitHub + Gitee（`dsh-1.0`）。

### Added — 服务端（`sglink-server`）
- 7 端点信号面：`/ws` 信令（register/lookup/signal/relay_token/turn_credentials + ping）、`/relay` 自研 TCP 中继（token 配对）、
  `/health`、`/api/relay-token`、`/api/turn-credentials`（HMAC 短期凭据）、管理台（admin token + 登录/设备/会话/审计页）、Web 客户端（9589）
- 角色 `signal/relay/all`、SQLite 设备档案/会话/审计、TLS（`wss/https` + `SGLINK_TLS_EXTRA_CA`）

### Added — 连接（`sglink-connect` / `sglink-flow` / `sglink-link` / `sglink-rtc` / `sglink-lan`）
- 四级回落引擎（`ConnectPlan`、超时/失败原因/报告、L2 失败自动落 L3、L3 relay token 预取）
- **D09=B 连接码认证**：L1 LAN 握手内置 6 位码；L2/L3/L4 建连后 `AuthChallenge/AuthResponse`（challenge-response、绑定双方 device_id、单次 nonce、5s 超时、错码→该级失败继续回落、无效码 `ConnectionCode`）
- WebRTC（webrtc-rs）：DataChannel + H.264/Opus 媒体轨、loopback/真实 STUN/TURN（coturn）联调、TLS 信令、mock TURN 测试

### Added — 媒体（`sglink-media` / `sglink-stream` / `sglink-audio`）
- 采集（xcap；**后台线程连续抓帧只留最新帧**，720p 7→11 fps、会话可服务音频/输入 374–433 次/秒）、`HostSession`/`ControllerSession`
- H.264 编解码（OpenH264）、编码基准（720p 低熵 8.8ms/114fps；噪声 48.8ms）、VideoToolbox 硬编探测（本机可用；crate 需 Swift 5.9 未接入）
- 桌面输入注入（mouse_move/left/right、wheel、key down/up）+ `DesktopInput` 计数闭环
- 音频：Opus 编解码/PLC/FEC、cpal 采集播放、`AudioPipe`、20ms 分帧/队列/重采样；**AEC/NS/AGC**（WebRTC APM，可选 feature `aec`，43+ 测试）

### Added — 客户端
- **Slint 桌面 UI（`sglink-ui`）**：远程页 4 Tab（ID/IP/屏幕墙/我的设备）、镜像窗口、输入、聊天、连接码展示；
  IP 模式接 L1 LAN（9587 + 6 位码）、被控端 9587 `LanListener`；**屏幕墙接真实设备档案**（tiles/空态/筛选/toggle trusted）
- **Web 客户端（`apps/web-v7`）**：登录/设备/WebRTC（flow 协议）、**L2 → L3（WebSocket `/relay`）→ L4 顺序回落**、WebCodecs 解码 canvas、输入（鼠标/键盘）；
  Chrome↔Rust 端到端（L2 30/30、L3 44/44）
- **Android（Rust + Slint）**：控制端（连接页/连接码/H.264 远控画面/触摸/返回主页断开，L3 e2e 800 帧 8.7fps）；
  **被控端探针**（HostAgent 透明 Activity → MediaProjection → VirtualDisplay → ImageReader → PNG 帧；MediaCodec H.264 探针 11 帧/321kbps）

### Added — 部署与工程
- `deploy/`：nginx TLS 反代模板（`/ws`、`/relay` upgrade、1h 超时、不缓冲）、coturn 配置、compose；**Docker nginx 实测** wss 信令 + wss L3 中继 + https API + Chrome 页面 15/15
- 规范：`check-conventions.sh --strict` **ERROR 0 / WARN 0**、`verify-all.sh --strict`、SPDX 全覆盖、13 个 crate README、截图统一归档 `docs/design/live`（05–87）
- **CI**：`.github/workflows/workspace-ci.yml`（ubuntu）**实跑全绿**（fmt/clippy/test 716/conventions --strict，9m25s，run 51925849365）

### Verified — 三平台 CI（2026-12-26，S17）
- `workspace-ci` 扩成 **ubuntu + windows + macos 三平台矩阵**；run **51955535866**（commit `7ff900c`）**三个 job 全绿**（fmt / clippy / 722 tests / conventions --strict）
- Windows 由「仅交叉编译」提档为**全量测试通过（CI）**；期间修掉 6 个只在非 macOS 平台暴露的问题（Windows 专属 cast、0.0.0.0 打洞、固定端口、macOS bash 3.2 全角变量、CI 调度抖动）

### Verified（证据摘要）
- macOS 本机：`cargo test --workspace` → **722 passed, 0 failed**；clippy `--workspace --all-targets -D warnings` 干净；fmt 通过
- GitHub Actions：**ubuntu / windows / macos 三平台全绿**（run 51955535866）
- 端到端：L1 LAN（9587 码握手）、L2 P2P（loopback/真实 STUN）、L3 TCP 中继（Rust↔Rust、Chrome↔Rust、Android↔Rust）、L4 TURN（coturn mock/实机）
- 截图：`docs/design/live/05–87`（桌面 Slint、Web L2/L3、Android 控制端/被控端、nginx TLS、屏幕墙）

### Known gaps（未完成，见 `docs/ai/计划-v8-实施计划.md` §35）
- Android 被控端**编码帧→Rust→网络推流**未接（当前 PNG 帧/MediaCodec 探针/码流文件）；无障碍注入未做
- 硬编（VideoToolbox）未接入（工具链 Swift 5.9 门禁）；Windows 全量未验证（纯 Rust crate check 见 `docs/ai/调研-跨平台验证.md`）
- 公网真实 CA、arm64 真机、鸿蒙未验证

## [Unreleased] — Android P2P 失败自动回落中继（2026-12-10）

### Added
- `LinkService` 把 P2P 失败原因作为 `p2p-failed:` 事件上报
- Android 收到 `p2p-failed:` 后自动改走服务器中继（提示「P2P 打洞失败：原因，自动回落服务器中继」）

### Verified
- 模拟器实测完整回落链路：
  `自动 P2P 打洞 → P2P 会话已启动 handle=2000 → P2P 打洞失败：等待对端候选超时，自动回落服务器中继 → 服务器连接成功 fd=97`
  中继侧 `房间 fbroom 配对成功`，PC 端 `relay_probe` 收到电量事件
- 证据：`docs/design/live/35-android-fallback.png`（状态显示「已连接（服务器）· 10.0.2.2:19090」）

## [Unreleased] — Android P2P 入口（FFI/JNI/UI）（2026-12-10）

### Added
- FFI `p2p_abi` 模块：`sglink_p2p_listen` / `sglink_p2p_poll` / `sglink_p2p_send_chat` /
  `sglink_p2p_send_input` / `sglink_p2p_close`（事件轮询语义与 `sglink_link_poll` 一致）
- JNI：`p2pListenNative` / `p2pPollNative` / `p2pSendChatNative` / `p2pCloseNative`
- Android：`LinkService.startP2P/stopP2P/sendChatP2P/isP2PActive`，远程页新增
  「经 P2P 打洞连接（点对点直连）」入口；支持 `am start -e p2p true` 自动发起
- 示例 `p2p_peer`（PC 侧主叫方，用于与手机联调）

### Verified
- Android 端 P2P 会话可启动（handle=2000），经中继信箱双向交换候选成功：
  手机取到电脑候选 `124.126.140.59:61825`，电脑取到手机候选 `124.126.140.59:57674`
- 打洞在「模拟器 ↔ 本机」场景失败（两者共用同一 NAT，不支持 hairpin），属预期；
  真实跨网测试需要两个不同网络

### Fixed
- `sglink.h` 中新增声明曾被追加到 `#endif /* SGLINK_H */` 之后，导致 C++ 侧符号被 name mangling
  （`_Z17sglink_p2p_listen...`），已移入 `extern "C"` 块内

## [Unreleased] — P2P 打洞会话端到端验证（经中继信令）（2026-12-10）

### Changed
- 中继信令信箱协议改为显式命名信箱：`SGLINK-SIGNAL <PUT|TAKE> <房间> <信箱名> [JSON]`
  （双方各用自己的信箱，取对端的信箱，彻底避免 put/take 交替导致的错位）
- `LinkService::connect_p2p` 候选交换改为**双向轮询**：先 PUT 自己候选，再循环 TAKE 对端（8 秒超时）

### Verified
- 新增测试 `p2p_session`（**完整 P2P 会话**）：
  中继作信令 → 双方交换候选 → 打洞 → QUIC 隧道 → 互联握手 → 连发两条聊天
  → 手机端完整收到 `["hello-p2p-1", "hello-p2p-2"]` ✅
- `cargo test -p sglink-relay`：5 项（信令信箱语义 + 转发 + 目录）
- `cargo test -p sglink-p2p`：14 项

### Not verified
- 真实跨 NAT（4G ↔ 家庭宽带）打洞：需要两端在不同网络 + 公网 STUN 才能验证

## [Unreleased] — 直连→P2P→中继 三级回落接线（2026-12-10）

### Changed
- `serve_connection` 泛型化为 `impl Read`，TCP 与 P2P 流共用同一会话循环
- 写端槽位改为 `Box<dyn Write + Send>`：TCP clone 与 P2P 写半边都能放进去
- 连接流程：**局域网直连 → P2P 打洞（STUN+候选交换+QUIC）→ 服务器中继** 三级回落
- `LinkService` 增加 `transport_label`，快照暴露 `transport`，界面状态显示
  「直连（P2P）」/「中继」/「未连接」
- P2P 握手用临时 `ReadWritePair` 把读/写两半组合后完成握手，随后拆开分别使用

## [Unreleased] — 互联协议直接跑在 P2P 直连上（关键验证）（2026-12-10）

### Added
- `sglink-p2p::tunnel`：`P2pTunnel::connect/accept` 在打洞 socket 上建 QUIC 并开双向流，
  `into_stream()` 返回 `Read + Write` 的 `DuplexStream`
- `sglink-p2p::duplex`：把 QUIC 流的读写半边包装成阻塞式 `Read`/`Write`（上层协议零改动）
- `quic::open_bidirectional` / `accept_bidirectional`

### Verified
- 新增测试 `p2p_interconnect`（**最关键的验证**）：
  两个 UDP socket 打洞 → 各自建 QUIC → 双向流 →
  用 **sglink-interconnect 的握手和聊天帧** 收发
  → 手机端收到「hello over p2p quic」✅
  说明：现有互联协议**无需任何修改**即可跑在 P2P 打洞链路上。

## [Unreleased] — 打洞后的 QUIC 承载（P2P 数据通道打通）（2026-12-10）

### Added
- `sglink-p2p::quic`：在**打洞成功的 UDP socket 上**直接建 QUIC（复用同一 socket，避免重绑导致换 NAT 映射）
  - `endpoint_over_socket(socket, server)`：`quinn::Endpoint::new(config, server_config, udp_socket, runtime)`
  - `connect` / `accept` / `send` / `receive`（阻塞封装，内部共享多线程 tokio runtime）
  - `close_connection` / `close_endpoint`：必须在 runtime 上下文释放 quinn 对象
  - 自签证书 + `SkipVerify`（指纹在信令阶段校验）；ALPN `sglink-p2p/1`

### Verified
- 新增测试 `quic_over_punch`：两个 UDP socket 打洞 → 各自建 QUIC 端点 → 连接 → 单向流发送
  `hello-over-p2p-quic` → 对端完整收到 ✅
- `cargo test -p sglink-p2p`：14 项全过

## [Unreleased] — STUN 取公网候选 + UDP 打洞（2026-12-10）

### Added
- `sglink-p2p::stun`：最小 STUN（RFC 5389）Binding 客户端
  - `build_binding_request` / `parse_binding_response`（XOR-MAPPED-ADDRESS + MAPPED-ADDRESS 回退）
  - `query()` 阻塞查询；`default_servers()` 内置公共 STUN 列表
- `sglink-p2p::punch`：UDP 打洞
  - `probe_packet` / `parse_probe`（魔数 + 16 字节令牌，防误判）
  - `punch()`：向对端候选地址重复发探测包，收到同令牌探测即成功；超时判定失败（回落中继）
  - `bind_socket()`；`PunchConfig{timeout, interval}`
- 示例 `stun_probe`：查询真实 STUN 服务器

### Verified
- **真实 STUN**：`stun.l.google.com:19302` 返回公网映射 `124.126.140.59:50540`（srflx 候选可用）
- `cargo test -p sglink-p2p`：13 项通过
  - STUN 编解码 4 项（含 XOR/plain 地址、非法消息）
  - 打洞 3 项（双端互打成功、错误令牌不生效、包格式）
  - 连接决策 6 项（直连优先/relay 兜底/失败回落/信令编解码）

### Not implemented
- 打洞成功后的 QUIC 承载（`sglink-transport` 已有 quinn，待接线）
- 对称 NAT 场景需要 TURN 兜底（当前回落 sglink-relay 转发）

## [Unreleased] — P2P 打洞基础层（ICE 候选 + 信令转发）（2026-12-10）

### Added
- 新 crate `sglink-p2p`（参考 PiuLink 的 `services/rendezvous` + `engines/rust/tunnel`）：
  - `Candidate`：ICE 候选（host / srflx / relay）+ 优先级（host 126 > srflx 100 > relay 0）
  - `SignalMessage`：Offer / Answer / Trickle / Close 的 JSON 编解码
  - `decide()`：有 host/srflx → P2P 直连（取最高优先级）；只有 relay → 中继；无候选 → 不可达
  - `fallback_after_failure()`：直连失败后回落中继的判定
- 中继新增 **ICE 信令信箱** `SGLINK-SIGNAL <房间> <put|take> <JSON>`：双方各一个信箱，
  投递时取走对端留言（服务器只转发，不解析内容）

### Verified
- `cargo test -p sglink-p2p`：6 项通过（候选优先级、srflx 兜底、relay-only、空候选、失败回落、信令编解码）
- `cargo test -p sglink-relay`：5 项通过（新增信令转交 + 房间隔离）

### Not implemented
- 真实 UDP 打洞（STUN 绑定 + 打洞包）与 QUIC over 打洞路径：需要 STUN/TURN 服务器与真实 NAT 环境验证

## [Unreleased] — 蓝牙辅助通道（BLE Beacon 编解码 + 可用性探测）（2026-12-10）

### Added
- 新 crate `sglink-ble`：
  - `BleBeacon`：24 字节广播载荷（版本/标志/连接码/局域网端口/设备ID前12字节）编解码
  - 标志位：电脑端 / 手机端 / 请求唤醒 / 已完成配对
  - `availability()`：Linux（/sys/class/bluetooth）、macOS（system_profiler）、Windows（Get-PnpDevice）轻量探测
  - `radio` 模块：BLE 广播/扫描后端接入点（README 说明用 btleplug 接入方式）
- 设置页蓝牙卡片显示真实状态：`可用` / `已关闭` / `不可用（无蓝牙支持）`
- 传输方式卡片文案改为「自动（优先局域网）/ 仅局域网 / 蓝牙（配对/唤醒）」

### Verified
- `cargo test -p sglink-ble`：4 项通过（编解码往返、唤醒标志、异常长度/版本、可用性探测）
- 容器内实测：设置页蓝牙卡片显示「状态 不可用（无蓝牙支持）（不承载视频）」—— 容器无蓝牙，符合预期
- 证据：`docs/design/live/33-settings-ble.png`

### Not implemented
- 真实 BLE 广播/扫描 I/O（需 btleplug + 蓝牙硬件，CI 无法验证，留待有硬件的机器接入）

## [Unreleased] — 设备目录（ID 连接自动寻址）（2026-12-10）

### Added
- 中继新增设备目录命令：`SGLINK-REGISTER <设备ID> <局域网地址>`、`SGLINK-LOOKUP <设备ID>`
- Rust 客户端 API：`sglink_relay::register_device` / `lookup_device`
- `LinkService.register_to_server` / `lookup_device`：启动时登记本机 ID+局域网地址，ID 连接时先查地址
- 桌面端「ID 连接」流程：查服务器地址 → 局域网直连 → 失败自动走中继
- 测试 `directory_register_and_lookup` ✅（未登记返回空、登记后可查到）

## [Unreleased] — 传输方式自动判断（去掉独立「服务器」模式）（2026-12-10）

### Changed
- 远程页恢复两种模式（ID 连接 / IP 连接），不再有第三个「服务器」页签
- 「连接」按钮统一为 **「连接（自动直连/服务器）」**：先尝试局域网直连，失败自动改走 sglink 服务器
- 页面直接显示本机 **6 位连接码**（685674 样式），跨网时手机填此码
- 设置页传输方式首项改为「自动（优先局域网）」

### Fixed
- `LinkService.start_via_relay` 改为后台线程执行（原实现阻塞 UI 线程 / 测试会卡住）
- 新增 `LinkService.connect_direct`（作为发起方直连并进入会话循环）
- 新增集成测试 `relay_session`（经中继收帧 + 连接状态断言）✅；工作区 39 个测试套件全绿

## [Unreleased] — 服务器部署（信令 + 中继）配套文件（2026-12-10）

### Added
- `deploy/sglink-relay.service`：systemd 单元（开机自启/自动重启/LimitNOFILE）
- `deploy/README.md`：编译、安装、端口放行、Nginx stream TLS、客户端填法、状态检查

## [Unreleased] — 传输方式统一为「局域网 / 服务器」（2026-12-10）

### Changed
- 桌面远程页模式改为：ID 连接 / IP 连接 / **服务器**（跨网经 sglink.jdouzi.net 中继）
- 「房间号」改为用户可理解的 **6 位连接码**（由本机设备 ID 派生并显示，手机端填同一个）
- 设置页传输方式文案：局域网直连 / **服务器中继（跨网）** / 蓝牙
- 中继不再单独暴露为功能入口：它就是远程与互联的「服务器」通道
- 文档补充 sglink.jdouzi.net 上部署 sglink-relay 与 Nginx stream TLS 示例

## [Unreleased] — 中继跨网串流实测通过（2026-12-10）

### Verified
- 模拟器经中继连接 PC：`中继连接成功 fd=93，房间 roomB`；中继日志 `房间 roomB 配对成功` → `上行转发`
- 镜像帧穿过中继：PC 端收到 614×1264 关键帧并解码成功，首帧 PNG 内容即手机屏幕（画面显示「已连接（中继）· 10.0.2.2:19091」）
- 证据：`docs/design/live/29-relay-mirror.jpg`

### Added
- `video::write_png`（自包含最小 PNG 编码，供联调取证）
- `examples/relay_probe` 保存首帧 PNG 到 `/tmp/relay-first-frame.png`

# 变更日志

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [SemVer](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### Added
- 技术框架 v1.1（决策确认稿）：总体架构、逐项选型、平台能力矩阵、许可证策略、里程碑、决策状态
- 参考项目清单（demo 5 项目 + 上游参考，含版本/许可/复用矩阵）
- 开源组件清单（2026-12-05 官方核实的最新稳定版、许可白/黑名单、版本规则）
- 开发规范、包结构设计（开发前冻结）
- 技术验证清单（11 个 Spike + Go/No-Go 门禁）
- 项目工程文件：LICENSE（AGPL-3.0）、CONTRIBUTING、SECURITY、CODE_OF_CONDUCT、ADR 模板与 ADR-0001

### Changed
- 技术决策确认：AGPL-3.0 开源、个人多设备优先、Android 被控进首版、先自签名、开源优先/最新稳定版

## [Unreleased] — M1 验收报告更新（2026-12-07）

### Docs
- 验收报告补充：协议 golden 向量、控制面 HTTP 测试、交付物清单、多设备验证位置

## [Unreleased] — 系统按键注入（返回/主页/最近）（2026-12-10）

### Added
- Android：`globalActionFor()` 把 Android keycode 映射为无障碍全局动作（4=返回、3=主页、187=最近、83=通知）
- 桌面镜像窗口：新增「电脑键盘 → 手机」三个按键（返回/主页/最近）→ `LinkService.send_input_key`
- 新增示例 `key_peer`（PC 角色依次发送三种系统按键）

### Verified
- 模拟器实测：PC 发 返回/主页/最近 → 手机日志 `global action 1 => true` / `2 => true` / `3 => true`，
  且 `mCurrentFocus` 从 SgLink 变为系统桌面（HOME 生效）
- 证据：`docs/design/live/26-system-keys.png`

## [Unreleased] — 反向控制（PC 键鼠 → 手机手势注入）（2026-12-10）

### Added
- 协议：`InputEvent`（Tap/Swipe/Key/Text）+ `LinkMessage::Input` / `Inbound::Input` / `send_input()`
- FFI：`sglink_link_send_input`（unix/windows 双实现）；`link_poll` 返回 kind=5 输入事件
- Android：无障碍服务 `SgLinkAccessibilityService` + `InputInjector`（`dispatchGesture` 注入点击/滑动），
  归一化坐标按屏幕尺寸转像素；Manifest 声明 BIND_ACCESSIBILITY_SERVICE + `res/xml` 配置
- 桌面：镜像窗口画面点击 → 归一化坐标 → 链路输入事件（`LinkService.send_input_tap/swipe`）
- 新增示例 `input_peer`（PC 角色发点击）；测试 `input_delivery`（双向投递）
- 构建脚本：aapt2 编译 `res/` 并把 `res/*` 打进 APK（否则无障碍配置解析不到）

### Verified
- 模拟器实测：PC 发 Tap(0.25, 0.75) → 手机 `tap(270.0, 1615.5) => true`（1080×2154 屏幕），无障碍服务绑定 capabilities=32（可执行手势）
- 桌面端 `LinkService` 发送点击/滑动、收到控制事件均记录日志；`input_delivery` 测试通过

## [Unreleased] — 镜像窗口接入真实网络帧（2026-12-10）

### Changed
- 镜像窗口优先使用对端上传的 H.264 帧（独立网络解码器，避免与本地演示流混用）；收到过网络帧后不再回退本地测试图案
- 帧率标签改为按「收到的网络帧」统计（`15 fps · 网络镜像`），不再依赖解码成功与否
- 分辨率状态改为 `320x568 · 网络流`
- `examples/media_probe` 改为每 2 秒一个关键帧（与 Android `IFRAME_INTERVAL` 一致）

### Verified
- 容器实测：`media_probe` 推流 → 镜像窗口显示网络帧，状态栏 `320x568 · 网络流 · 15 fps · 网络镜像`
- 证据：`docs/design/live/24-mirror-network-frames.png`

## [Unreleased] — 会话缩略图（会话结束抓帧落盘 + 远程页展示）（2026-12-10）

### Added
- `frame::write_png`（无第三方依赖的最小 PNG 编码，复用于测试与缩略图）
- `LinkService`：会话结束时把最后一帧 H.264 解码并保存为 PNG（`~/.cache/SgLink/thumbs/session-*.png`，
  Windows 为 `%LOCALAPPDATA%\SgLink\thumbs`），最多保留 3 条
- 远程页「近期连接」卡片改为模型渲染，显示真实会话缩略图；无会话时展示占位
- 新增测试 `session_thumb`（推帧 → 断开 → 断言生成 PNG 且为合法 PNG 文件）

### Verified
- `cargo test -p sglink-ui --test session_thumb` ✅
- 桌面 UI 占位态截图：`docs/design/live/23-session-thumbnails.png`（容器内自动点击不稳定，真实缩略图展示待 Windows 包验证）

## [Unreleased] — Android 聊天收发打通（2026-12-10）

### Added
- FFI：`sglink_link_send_chat`（unix/windows 双实现）；`link_poll` / `link_quic_poll` 新增 kind=4 聊天事件
- Android：`SgLinkNative.sendChatNative`、`LinkService.sendChat`/`disconnect`；聊天 Tab 双向显示（电脑/我）
- 新增示例 `chat_peer`（PC 角色监听并主动发消息）

### Verified
- 模拟器实测：PC → 手机「电脑发来的聊天测试」显示为「电脑：…」，手机回复「reply_from_phone」显示为「我：…」
- 证据：`docs/design/live/22-android-chat.png`

## [Unreleased] — 聊天（纯文本）链路与桌面聊天 Tab（2026-12-10）

### Added
- 协议：`LinkMessage::Chat(ChatMessage)`、`Inbound::Chat`、`send_chat()`（纯文本，随互联链路走）
- `sglink-ui`：互联页新增「聊天」Tab（气泡列表 + 输入框 + 发送），发送走已建立的链路；
  `LinkService` 保存双向聊天记录与写端复制流，支持 `send_chat()`
- 新增测试 `chat_roundtrip`（PC→手机、手机→PC 双向）；新增示例 `chat_probe`
- 实测：手机端探针发「你好，这是手机的聊天测试」→ PC 聊天页实时显示气泡（截图 docs/design/live/19-chat-tab.png）

## [Unreleased] — 修复 Windows 启动即退出（互斥量递归加锁）（2026-12-10）

### Fixed
- `link.cpp`：`AppendInterconnectLog` 在已持有 `g_status_mutex` 时又调用 `SetStatus`（再次加锁），
  MSVC 的 `std::mutex` 会抛 `std::system_error: resource deadlock would occur`，异常从监听线程冒出导致进程退出
  → 表现为「防火墙弹窗点完之后没有反应」
- 改为在同一把锁内直接写 `g_last_event/g_last_error`，不再嵌套加锁

## [Unreleased] — 手机画面镜像到电脑（端到端跑通）（2026-12-10）

### Added
- Android `ScreenCaptureService`：MediaProjection 采集 → MediaCodec(H.264 硬编，输入 Surface 零拷贝) → `LinkService.sendMedia` 发送
- Android 界面新增「开始镜像（发送手机画面）」/「停止镜像」，含录屏授权（MediaProjection 回调注册，Android 14 必需）
- Manifest：`FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_MEDIA_PROJECTION` / `POST_NOTIFICATIONS` + 前台服务声明
- JNI：`SgLinkNative.sendMediaNative` → Rust `sglink_link_send_media`
- 新增 `examples/media_sink`（PC 侧接收 → openh264 解码 → 写 PNG，用于链路自检）

### Verified
- 模拟器（Android 14 x86_64）实测：连接 PC → 开始镜像 → PC 端 `media_sink` 收到关键帧 614x1264、解码出 PNG，**像素内容即手机屏幕**
- 证据：`docs/design/live/14-android-mirror-received.jpg`

## [Unreleased] — 镜像媒体帧链路（协议 + PC 接收）（2026-12-10）

### Added
- `sglink-interconnect`：新增 `MediaPacket` 与 `LinkMessage::Media`、`Inbound::Media`、`send_media()`，媒体帧走现有帧通道（CBOR，≤256KB/帧）
- `sglink-ui`：`LinkService` 增加媒体帧槽位与 `take_media()`；镜像窗口优先显示网络收到的帧（解码后上屏），无网络帧时回退本地测试图案
- `sglink-ui` 拆分为 lib + bin，便于测试；新增 `examples/media_probe.rs`（模拟手机推流）
- 新增两项测试：`media_link`（协议帧投递）、`link_service_media`（服务接收并取出帧，payload 一致）

### Verified
- `cargo test -p sglink-ui`：5 个测试全绿（含 openh264 编解码闭环）
- `linux-ci`（d904fdd，含 openh264 源码编译）✅

## [Unreleased] — 新界面 Rust + Slint 骨架跑通（2026-12-09）

### Added
- 新增 `packages/ui/sglink-ui`（Rust + Slint 1.17）：设备首页 / 互联页两屏，按 `docs/design/mockups` 设计稿实现
- 真实设备 ID 由 `sglink-identity` 生成并展示；「启动/停止互联」「放行防火墙」按钮已接回调（P1 先做状态与日志）
- Linux 容器内实测渲染通过，截图 `dist/design/05-rust-ui-live.png`

### Notes
- 容器 rust 1.92 不支持 Slint 1.19（MSRV 1.95），已在容器安装 rust 1.100.1 工具链；crate 侧统一 Slint 1.17
- 下一步 P2：把「镜像画面」接 Android 采集 → H.264 → QUIC → PC 解码显示

## [Unreleased] — 公网 DDNS 端口探测（2026-12-11）

### Findings
- `shiguang512.x3322.net` 解析到 `124.126.140.59`（典型家宽动态 IP，非本地/机房地址）
- 该主机 9090/80/443/22/9080/9091/8443 全部 TCP 可连，但 9090 上的 HTTP/TLS 握手异常：
  - `https://`: curl 报 `SSL_ERROR_SYSCALL`，openssl 报 `unexpected eof while reading`
  - `http://`: 连接建立但 3.5s 无响应（code=000）
  - → 结论：**该端口上不是 SgLink 信令服务**，或中间设备只做了端口转发而无有效服务
- 本地 SgLink 服务器仍在 `192.168.1.238:9090`（容器 sglink-server），`/stats`、`/admin` 正常

## [Unreleased] — 默认信令域名切换到自建服务（2026-12-09）

### Changed
- 桌面端（Windows/Linux/macOS）默认信令：`api.crossdesk.cn` → **`sglink.jdouzi.net`**（端口仍 9099）
- Web 客户端 `config.local.js`：`SGLINK_SIGNALING_URL` → `wss://sglink.jdouzi.net:9099`
- 文档 `docs/deploy/远程与信令配置.md` 重写：明确服务端为 `services/server`（9099，WSS）、TLS 证书要求、配置文件位置、验证命令

## [Unreleased] — macOS 本地构建（方案 A）进展（2026-12-09）

### Fixed（本机构建环境）
- cargo 镜像不可达：xmake/slint 编译改用 `CARGO_HOME=/tmp/cargo-home`
- xmake 内置 meson 缺 `mesonbuild`：设置 `PYTHONPATH` 指向 xmake meson 包
- ninja 不在 PATH：加入 PATH
- glib 2.84.1 手工 `ninja install` 到 xmake 包 prefix（1049 targets 全过），xmake 后续依赖已能识别

### Status
- 依赖链继续推进中：glib ✅ → gssdp/gupnp/libnice/libdatachannel/slint/SDL3 …
- 未产出 macOS 包


### Notes
- 本机 Intel Mac + Xcode 13.4.1：`xmake f -a arm64 -p macosx` 不支持（系统包交叉编译受限）；改 `-a x86_64` 可配置
- 依赖编译踩坑与绕过（meson 找不到、ninja 不在 PATH、cargo 镜像不可达），glib 已手工编译成功
- 未产出 macOS 包：glib 安装路径落到 `/usr/local`，xmake 包缓存路径需修复后再重试
## [Unreleased] — 托盘「互联」入口（2026-12-08）

### Added
- 托盘右键菜单新增「互联 / Interconnect」，与主界面按钮共用 `GuiApplication::OpenInterconnectWindow()`
- Windows（WinTray）与 Linux（LinuxTray）同步支持

## [Unreleased] — Windows 互联 GUI 实证（2026-12-08）

### Fixed
- `link.cpp`：`SetStatus` 被包在 POSIX 守卫内，Windows 编译失败（C3861）

### Verified
- Windows CI 构建成功（含互联窗口 + 「互联」按钮 + 包内防火墙脚本/使用说明），artifact `sglink-windows-x64`（114.9 MB）

## [Unreleased] — Windows 互联窗口与主界面入口（2026-12-08）

### Added
- 独立「SgLink 互联」窗口（`interconnect_window.slint`）：监听状态 / 端口 / 已连接 / 事件计数 / 最近 50 条日志 / 启动停止监听 / 一键放行防火墙 / 使用说明
- 主窗口工具栏新增「互联」按钮（ID mode / IP mode / DeskHub 同一行），与「远程」并列
- `gui_application.cpp`：互联窗口生命周期与回调绑定；`SGLINK_OPEN_INTERCONNECT=1` 可启动即打开

### Verified
- Linux 构建通过，容器内窗口渲染正常（截图 `dist/ui-interconnect-panel.png`）

## [Unreleased] — 互联/远程双入口起步（2026-12-08）

### Added
- PC：启动时自动尝试放行 Windows 防火墙 TCP 19222（失败则写入日志提示）；默认监听 19222
- PC：新增 `InterconnectStatus` / `GetInterconnectLog()` / `EnsureFirewallAllowed()` 供 UI 使用
- Android：顶部「互联 | 远程」双 Tab（互联可用；远程页说明完整客户端需求与端口）
- Windows CI 打包内附 `scripts/windows/enable-firewall.ps1`、`docs/ai/archive/互联快速上手.md`、`使用说明.txt`

### Fixed
- Windows workflow PowerShell 这里字符串破坏 YAML（改用数组写文件）
- Android APK 构建：d8 对匿名内部类崩溃（改为普通 TextView）

## [Unreleased] — GitHub Actions 全平台工作流（2026-12-08）

### Added
- `.github/workflows/linux-ci.yml`：fmt/clippy/测试 + NAPI 冒烟（+手动 Linux Docker 构建）
- `.github/workflows/android-apk.yml`：ubuntu + Android SDK/NDK + Rust 双目标 → APK artifact
- `.github/workflows/macos-ios.yml`：macos-14 + iOS 静态库 → xcframework + Swift 编译
- `docs/ai/archive/GitHub-Actions指南.md`：免费额度、Gitee→GitHub 镜像步骤、触发与下载、注意点

## [Unreleased] — Windows 全平台构建指南 + PowerShell 版 Android 构建（2026-12-08）

### Added
- `docs/ai/archive/Windows全平台构建指南.md`：Windows 机器从零构建 exe/DLL/APK/（可选）HAP 的完整步骤
- `scripts/build-android-apk.ps1`：Windows PowerShell 版 Android 双 ABI APK 构建

## [Unreleased] — Windows CI 工作流 + 参考 RustDesk 结论（2026-12-08）

### Added
- `.github/workflows/windows-build.yml`：windows-2022 runner 构建 exe + DLL，上传 artifact
- 文档记录：RustDesk 的 Windows 客户端同样在 Windows runner 构建（Docker 只用于 Linux）

## [Unreleased] — 鸿蒙自签脚本 + Windows 构建指南（2026-12-08）

### Added
- `scripts/sign-harmony-hap.sh`：免华为账号的 HAP 自签（generate-keypair → CSR → app cert → profile → sign-app → verify）
- `docs/ai/archive/鸿蒙签名步骤.md`：命令行自签 + DevEco 自动签名两条路径、UDID 获取、常见问题
- `scripts/build-windows.ps1` + `docs/ai/archive/Windows构建指南.md`：Windows 客户端/Rust DLL/NSIS 打包一条命令
- `dist/mobile` 新增签名 HAP（`sglink-harmony-signed.hap`，verify-app success）

### Notes
- Windows 产物需在 Windows 机器上构建（macOS 无法交叉编译 MSVC/Slint 桌面）
- 鸿蒙 debug profile 绑定 UDID，换设备需重新签名

## [Unreleased] — QUIC 接入 Android 壳（2026-12-08）

### Added
- FFI QUIC id 注册表 ABI：`sglink_quic_open/accept/handshake/send_clipboard/send_battery/send_notification/poll/close`
- JNI：`linkQuicOpen/Handshake/Send*/Poll/Close`；Android 壳「QUIC 连接 (UDP 19223)」按钮
- `scripts/build-android-apk.sh`：双 ABI APK + NDK 编译器包装（cc-rs 需要 `<triple>-clang/ar`）

### Verified
- 模拟器实测：Android ↔ macOS QUIC 握手成功，双向电量/剪贴板/通知互通
- `sglink-ffi` 新增 QUIC ABI 往返测试；verify-all 全绿

## [Unreleased] — QUIC 传输（2026-12-08）

### Added
- `packages/core/sglink-transport`：quinn 0.11 + rustls 0.23 端点、`QuicStream`（QUIC 流适配 Read/Write）、握手助手
- `examples/quic_probe.rs`（listen/connect 手动验证）
- `tests/quic_link.rs`：QUIC 握手 + 剪贴板 + 64KB 文件 + 回电量/通知，端到端通过

### Notes
- PC/Android/鸿蒙壳仍走 TCP；QUIC 已验证协议层可替换，接入壳为下一步

## [Unreleased] — 鸿蒙 HAP 命令行构建打通（2026-12-08）

### Added
- `scripts/build-harmony-hap.sh`：用 DevEco Studio 自带 hvigor/node/jbr/SDK 无 IDE 构建 HAP
- 工程配置对齐 hvigor 6.26（modelVersion 5.0.0、build-profile、ArkTS 严格类型 Index.ets）

### Verified
- `assembleHap` BUILD SUCCESSFUL；HAP 含 `libs/arm64-v8a/libsglink_napi.so`、`libc++_shared.so`
- 未签名（无 signingConfigs），设备安装待签名

## [Unreleased] — iOS 模拟器真机运行（2026-12-07）

### Added
- `bindings/ios/app`（UIKit 最小 App：身份/链路/剪贴板/电量/通知）、`build-app.sh`、`run-simulator.sh`

### Verified
- iPhone 11 / iOS 15.5 模拟器：App 启动即 `connect=1`，收到电量/剪贴板/通知/文件事件；
  PC 侧收到 iOS App 的 `battery 66%`、`clipboard from iOS simulator`、`notification iOS|SgLink`

## [Unreleased] — iOS 绑定落地验证（2026-12-07）

### Added
- `bindings/ios/`：SgLinkCore-Bridging-Header.h、SgLinkDemo.swift（身份/链路/剪贴板/电量/通知）、build.sh、README
- `xcodebuild -create-xcframework` 双切片（arm64 设备 + x86_64 模拟器）

### Verified
- Xcode 13.4.1 / iOS SDK 15.5：静态库编译、xcframework 生成、Swift 对模拟器切片编译链接成功
- macOS 宿主 Swift↔Rust 运行时互通：身份创建、连接 PC 监听端口、双向电量/剪贴板/通知

## [Unreleased] — 互联能力总览（2026-12-07 收尾）

### Docs
- `docs/ai/archive/互联能力总览.md`：能力矩阵、架构、实测证据、复现命令、未完成项与文档索引

## [Unreleased] — iOS 绑定方案 + NAPI 平台探测（2026-12-07）

### Added
- `docs/ai/archive/iOS-绑定方案.md`：FFI 静态库/xcframework 构建步骤、Swift 接口草案、iOS 通道能力边界（通知镜像受限）、里程碑与当前阻塞（无 Xcode）
- `sglink-napi`：`showPlatform()`（ohos/android/ios/desktop）

## [Unreleased] — PC 监听模式（手机主动连入）（2026-12-07）

### Added
- `SGLINK_LINK_LISTEN=1` + `SGLINK_LINK_PORT`：PC 监听 TCP 等待手机连入
- FFI `sglink_link_handshake_responder`（应答方握手）+ C++ 桥 `LinkHandshakeResponder`

### Verified
- 手机端探针连入 PC 监听端口：握手成功，双向剪贴板/通知/文件均通

## [Unreleased] — 断线自动重连（2026-12-07）

### Fixed
- Rust `sglink_link_poll` 对端关闭时返回 rc=2（原与“无事件”同为 1，导致 PC 侧无法感知断开）
- PC 侧链路改为 ServeOnce + 退避重连循环（2s→30s）

### Verified
- 假手机 12s 后断开 → PC 自动重连成功并恢复收电量/剪贴板/通知/文件

## [Unreleased] — PC 链路断线重连 + 鸿蒙工程壳（2026-12-07）

### Added
- PC 侧链路自动重连：`ServeOnce` + 指数退避（2s→30s），断线后自动恢复
- `bindings/harmony/app/` DevEco Stage 工程骨架（AppScope/entry/EntryAbility/Index.ets/资源）
- `bindings/harmony/README.md` 构建与验证说明

## [Unreleased] — 鸿蒙 NAPI 互联 API + ArkTS 示例（2026-12-07）

### Added
- `sglink-napi`：linkOpen/linkHandshake/linkSendClipboard/linkSendNotification/linkSendBattery/linkSendFile/linkPoll/linkClose（链路用整数 id 注册表，不暴露 OS fd）
- ArkTS 示例 `bindings/harmony/Index.ets`、类型 `index.d.ts`
- 本机 Node E2E 脚本 `bindings/harmony/test-link.js`

### Verified
- OHOS 7.0 aarch64 NAPI 交叉编译通过；Node E2E：握手 + 电量/剪贴板/通知/文件双向互通

## [Unreleased] — Android 壳通知镜像/剪贴板/文件（2026-12-07）

### Added
- `LinkService`：单例后台链路 + 轮询线程；系统剪贴板双向
- `SgLinkNotificationListener`：通知监听 → 镜像到 PC（需 adb 授权通知访问）
- 文件发送按钮（`sglink_link_send_file`）
- JNI：linkSendNotification / linkSendFile；header 补 send_file/recv_file 声明

### Verified
- 模拟器实测：PC 收到安卓电量 77%、剪贴板、通知（Shell | SgLinkTest）、文件 android_demo.txt(38B)

## [Unreleased] — Android 壳 APK + JNI 最小闭环（2026-12-07）

### Added
- `apps/android-shell`：Java 壳（身份/签名 + 互联链路按钮）+ JNI facade
- JNI 新增 linkOpen/linkHandshake/linkSendClipboard/linkSendBattery/linkPoll/linkClose
- Rust FFI 新增 `sglink_link_open/close`
- `scripts/build-android-shell.sh`：无 Gradle 构建 APK（Rust+JNI+javac/d8/aapt2/apksigner）

### Verified
- 模拟器安装运行：JNI 身份 0.2.0、linkOpen fd=96、handshake rc=0；收电量/剪贴板/通知/文件；PC 侧收到安卓电量与剪贴板

## [Unreleased] — Android 模拟器 ↔ PC 双向互通（事件+文件）（2026-12-07）

### Added
- `channel::receive_inbound`：统一收包（文件自动组装/校验，跳过控制消息）
- `link_probe` 支持发文件/收文件/两种角色

### Verified
- Android 模拟器 ↔ PC：剪贴板、通知、电量、文件（25B/30B/100KB）双向互通，文件内容核对一致

## [Unreleased] — 文件互传实测 + 控制面互联视图（2026-12-07）

### Added
- FFI `sglink_link_send_file` / `sglink_link_recv_file`（fd + 大小/BLAKE3 校验）
- C++ link：`SGLINK_FILE_SEND` / `SGLINK_FILE_RECV_DIR`
- 控制面 `GET /v1/interconnect` + 管理台「互联」面板

### Verified
- PC→手机 27B 文本文件、手机→PC 200000B 二进制（4 块，BLAKE3 校验）双向成功

## [Unreleased] — 文件传输事件 + Android 模拟器互通（2026-12-07）

### Added
- 互联事件：FileStart/FileChunk/FileEnd/FileCancel + `FileReceiver`（BLAKE3/大小校验）
- `channel::send_file` / `receive_file` 助手 + 测试
- `packages/tools/sglink-cli/examples/link_probe`（PC/手机两种角色的链路探针）
- Android 模拟器（Android 14 x86_64，已有 AVD）运行探针，与 PC 完成握手/剪贴板/电量/通知互通

## [Unreleased] — 发现自动建链 + 通知镜像（2026-12-07）

### Added
- `SGLINK_AUTOLINK=1`：发现手机后自动 TCP 建链（用 announcement.port/addr）
- 手机通知事件 → PC 日志 + 控制面审计 `phone_notification`
- 剪贴板回环抑制（应用远端文本作为本地基线）
- 假手机 tcp_phone 现在广播发现并发送电量/剪贴板/通知

### Verified
- 实测：PC 发现→自动连接→握手→电量/剪贴板/通知全部到达；审计记录 phone_notification

## [Unreleased] — 互联一键演示脚本（2026-12-07）

### Added
- `scripts/e2e/interconnect-demo.sh`：启动假手机、PC 建链、改系统剪贴板、打印双端日志
- 文档补充「如何自己看/复现」与 VNC/日志查看方式

## [Unreleased] — PC↔手机互联链路实测（2026-12-07）

### Added
- FFI link ABI（调用方持有 socket fd）：handshake / send clipboard / notification / battery / poll
- C++ `sglink/link.{h,cpp}`：`SGLINK_LINK_PEER=host:port` 建链并收发事件；`tcp_phone` 假手机对端示例
- 实测：PC 握手成功、发送剪贴板+通知被手机接收、手机电量事件被 PC 记录

## [Unreleased] — 互联链路通道 + TCP 端到端（2026-12-07）

### Added
- `channel` 模块：LEB128+CBOR 帧、`LinkMessage`、`Link::handshake/handshake_responder`、按能力门控发事件
- `tests/tcp_link.rs`：真实 TCP 客户端/服务端握手，剪贴板/文件/电量/通知事件双向往返
- 互联测试 10 个（含 TCP E2E）

## [Unreleased] — PC 侧 LAN 发现服务与互通实测（2026-12-07）

### Added
- `SGLINK_DISCOVERY=1` 启用 PC 侧发现服务（UDP 1716 广播 + 识别手机/PC announcement，日志输出）
- `discovery_peer` 示例作为假手机探针；C++ 桥新增 hello/discovery 编解码

### Verified
- PC 与假手机在同一网络命名空间互发现：`found aabbccdd... 'fake-phone' (role=phone, port=19176)`

## [Unreleased] — UDP 发现 Socket（2026-12-07）

### Added
- `DiscoverySocket`：bind/announce/poll（非阻塞），CBOR announcement，loopback 测试通过
- 互联测试 7 个；verify-all 全绿

## [Unreleased] — 互联发现与 FFI 暴露（2026-12-07）

### Added
- `DiscoveryAnnouncement`（UDP 1716，版本 1：role/device_id/name/port/settings/phone）
- FFI：`sglink_interconnect_encode/decode_hello`、`encode/decode_discovery`（含 C 头文件）
- FFI 12 测试；verify-all 全绿

## [Unreleased] — 互联握手模型（2026-12-07）

### Added
- `sglink-interconnect`：`InterconnectHello`（role/device_id/name/settings/phone，version=1）与 `CapabilityUpdate`
- 参考项目克隆至 demo/（kdeconnect-kde/android/ios、localsend，不入库）
- `docs/ai/archive/互联能力方案.md`：参考架构分析、SgLink 方案、能力矩阵、代码落点与里程碑

## [Unreleased] — 鸿蒙 OHOS 交叉编译验证（2026-12-07）

### Added
- `bindings/harmony/build.sh`：用 OpenHarmony SDK 7.0-Release 交叉编译 Rust 核心与 NAPI 模块
- 产物：`libsglink_ffi.so`、`libsglink_napi.so`（ELF64 AArch64，后者导出 napi_register_module_v1）
- SDK 校验：sha256 `391d76cb...` 一致

## [Unreleased] — 控制面 HTTP 层测试（2026-12-07）

### Added
- `packages/domain/sglink-control/tests/http.rs`：health/注册/在线/审计/404 的 HTTP 层集成测试（tower oneshot）

## [Unreleased] — Golden 协议向量（2026-12-07）

### Added
- `docs/dev/protocol/golden/v0.json`：分帧/envelope/视频包头跨实现测试向量
- `packages/core/sglink-proto/examples/golden.rs` 生成器 + `tests/golden.rs` 逐字节校验
- verify-all 全绿

## [Unreleased] — 细粒度能力位门控（文件/剪贴板）（2026-12-07）

### Added
- `GuiRuntime::SgLinkAllows(remote, bit)`：按 ticket scope 门控
- 文件传输检查 bit2、剪贴板检查 bit3；无票/旧连接保持兼容
- 回归：view-only 票据连接正常（active=1，输入屏蔽）

## [Unreleased] — 多设备端到端验证（2026-12-07）

### Verified
- 第二台虚拟被控设备 964051121（容器 sglink-test）与主机同时在线，Web 控制端成功观看（1280x800@30fps）
- 新增 scripts/e2e/second-device.sh 复现脚本

## [Unreleased] — v0.1.0-m1 已发布（2026-12-07）

### Released
- Gitee Release `v0.1.0-m1`：Linux x86_64 包 + sha256 已上传
- README 增加下载入口；发布记录写入 docs/ai/archive/发布流程.md

## [Unreleased] — M1 预览发行包（2026-12-07）

### Added
- `scripts/package-release.sh`：Linux 发行包（客户端/CLI/服务端/控制面/票据工具/FFI 库/文档）
- `docs/ai/archive/发布流程.md`：构建→打包→打标签→Gitee Releases 流程
- 产物 `dist/sglink-v0.1.0-m1-linux-x86_64.tar.gz`（51 MB，含 sha256）

## [Unreleased] — 控制面内置管理台（2026-12-07）

### Added
- `sglink-control` 提供 `GET /` 单页管理台：设备/在线/票据概览、设备与票据撤销、审计列表，15s 自动刷新

## [Unreleased] — 准入撤销校验 fail-closed（2026-12-07）

### Changed
- 控制面配置存在但撤销缓存未就绪时，实时查询；不可达即拒绝（audit: revocation unavailable），不再盲放行

### Verified
- 控制面停止 → 票据被拒（active=0）；恢复后同一票据放行（active=1，view-only）

## [Unreleased] — 票据 Scope 强制执行（2026-12-07）

### Added
- 准入后把票据 scope 写入 GuiRuntime；`IsAuthorizedController` 拒绝无 control 位的控制器（输入/文件/剪贴板屏蔽，仅观看）
- 日志 `view-only ticket, input disabled`

### Verified
- view-only 票据：active_connection=1、画面 1280x800@30fps、输入被屏蔽；过期票据被拒

## [Unreleased] — 宿主侧票据准入（JOIN proof 强制）（2026-12-07）

### Added
- FFI `sglink_ticket_verify_bearer`（bearer 票据：签名/有效期/scope/ticket id/peer id）
- C++ 桥 `VerifyTicketBearer`、`DecodeBase64`
- 宿主 `OnSignalExchange` 准入：无票据/验签失败/撤销命中 → 回 `disconnect_peer` 拒绝；通过则记 `ticket_accepted` 审计

### Verified
- Web 实测：无票据拒绝、他人票据拒绝、宿主票据放行（active_connection 0/0/1），控制面审计含 ticket_accepted + session_start

## [Unreleased] — 邀请票据透传（2026-12-07）

### Added
- 服务端 `join_transmission` 接受可选 `ticket` 并原样转发给宿主（≤8192 字节，含转发日志）
- Web 控制端新增"邀请票据（可选）"输入并随 join 发送
- 服务端 C++ 测试：在线宿主 join 转发保留 ticket（test_rc=0）

### Verified
- Web 携带 528 字节票据 → 服务端日志 `Forwarding join with invite ticket to host, size=528`，连接正常（active_connection=1）

## [Unreleased] — 撤销下发与客户端缓存（2026-12-07）

### Added
- 控制面 `GET /v1/revocations?since=`（tickets/devices + revoked_at 时间戳）
- 客户端撤销缓存与轮询（`SGLINK_REVOCATION_SECONDS`），console `ticket-verify` 优先走缓存

## [Unreleased] — 全量验证脚本 + Gitee CI 门禁（2026-12-06）

### Added
- `scripts/verify-all.sh`：fmt + clippy(-D warnings) + 测试 + 控制面冒烟 + NAPI/Node 冒烟，一条命令全绿
- `.workflow/sglink-ci.yml`：Gitee Go 的 fmt/clippy/test 门禁

### Changed
- 清理 51 条 clippy 告警（FFI 安全文档、私有接口可见性、索引 loop、Debug 实现等）

## [Unreleased] — 会话审计上报（2026-12-06）

### Added
- 控制面 `POST /v1/audit`（kind/subject/detail）
- 客户端 `ReportSessionAudit`：连接建立上报 session_start、断开上报 session_end
- 实测：Web 连入后控制面出现 `session_start`（subject=web-98622768）

## [Unreleased] — NAPI 绑定实编 + Node 验证（2026-12-06）

### Added
- `packages/platform/sglink-napi`：Rust NAPI 模块（getVersion/createDevice/deviceFromSeed/sign/issueTicket）
- `bindings/harmony/test-napi.js` 冒烟测试；macOS Node 22 实测通过（签名 128 hex、票据 CBOR 生成）
- 鸿蒙侧待 DevEco/OHOS SDK 交叉编译（同 crate，`--target aarch64-unknown-linux-ohos`）

## [Unreleased] — Android 绑定实编验证（2026-12-06）

### Added
- `bindings/android/build.sh`：NDK 交叉编译脚本（Rust aarch64 静态库 + JNI 桥）
- 实测 libsglink_jni.so（ARM aarch64，8.9MB），导出 Java_com_sglink_ffi_SgLinkFfi_* 符号

### Noted
- 鸿蒙 OHOS target 可装但缺 SDK sysroot，待 DevEco 环境

## [Unreleased] — 宿端票据授权（console 签发/验签/撤销校验）（2026-12-06）

### Added
- FFI `sglink_ticket_verify`（scope bits/expiry/ticket id 输出）+ 头文件声明 + 测试
- C++ 桥 `IssueTicket/VerifyTicket`；控制面客户端 `CheckTicketRevoked`
- headless console 命令 `ticket-issue` / `ticket-verify`
- 实测：签发 view,control 票据 → 宿端 VALID → 控制面记录 → 撤销后 REVOKED；错误受众被拒

## [Unreleased] — 票据状态查询与撤销校验（2026-12-06）

### Added
- 控制面 `GET /v1/tickets`、`GET /v1/tickets/{id}`（含 revoked 状态）
- CLI `ticket-status <url> <ticket-id>`；实测撤销前后 revoked false→true

## [Unreleased] — 客户端注册控制面 + 心跳（2026-12-06）

### Added
- 桌面客户端 `control_plane.{h,cpp}`：`SGLINK_CONTROL_URL` 时用 Rust 身份注册控制面，30s 心跳，失败降级
- 控制面：`last_seen_at`、重复注册心跳语义、`GET /v1/devices/online`、`heartbeat` 审计事件
- 实测：客户端注册成功（1652fb9b...），在线列表与 last_seen_at 刷新，信令链路设备仍在线

## [Unreleased] — CLI 接入控制面（2026-12-06）

### Added
- `sglink register/submit-ticket/audit/revoke-ticket`：通过 HTTP/JSON 与控制面 `sglink-control` 联调
- 实测：注册 → 签发 view,control 票据 → 控制面验签记录 → 审计查询 → 撤销，全链路通过

## [Unreleased] — 互联事件 ABI 扩展（文件/通知）（2026-12-06）

### Added
- FFI：file offer（名称/大小/BLAKE3）与 notification（应用/标题/正文/时间）CBOR 编解码
- C++ 启动自检扩展为剪贴板 + 文件卡片两类事件往返；实测 `SgLink interconnect: ok`，设备在线

## [Unreleased] — 移动端/鸿蒙绑定骨架（2026-12-06）

### Added
- `bindings/android`：JNI 桥（version/createDevice/deviceFromSeed/deviceSeed/sign）+ Kotlin 封装 + NDK CMake
- `bindings/harmony`：NAPI shim（getVersion/createDevice）+ ArkTS 类型声明 + oh-package 与 CMake 骨架
- `bindings/README.md`：构建顺序与状态说明（本机无 NDK/OH SDK，未编译验证；桌面端同 ABI 已实测）

## [Unreleased] — Rust 控制面 sglink-control（2026-12-06）

### Added
- `packages/domain/sglink-control`：设备注册（id 必须由公钥派生）、宿端签名票据记录与验签、票据/设备撤销、审计日志、JSON 快照持久化、/health
- HTTP API：`/v1/devices`、`/v1/tickets`、`/v1/tickets/{id}/revoke`、`/v1/devices/{id}/revoke`、`/v1/audit`
- 实测注册/错 id 拒绝/票据验签/双撤销/审计事件完整

## [Unreleased] — sglink 命令行（身份/票据）(2026-12-06)

### Added
- 新 crate `sglink-cli`（bin `sglink`）：`identity` 生成/读取身份，`issue` 签发限时票据（CBOR），`verify` 离线验签
- 实测：view,control 票据签发→验签成功；错误受众被拒并返回退出码 1

## [Unreleased] — 品牌与链接清理完成（2026-12-06）

### Changed
- 桌面端移除赞助位；关于页/官网入口/更新下载地址改为 Gitee 项目与 Releases
- Web 端 canonical/OG/JSON-LD/robots/sitemap/下载/源码/自托管链接改为 Gitee；移除赞助链接与 GitHub Pages CNAME
- Web 默认 signalingUrl 置空（需 config.local.js/SGLINK_SIGNALING_URL），默认 iceServers 置空（服务端下发 TURN）

### Verified
- 重建部署后：设备 621359144 在线，Web 客户端连接正常（1280x800@30fps）

## [Unreleased] — 新装路径 Rust 身份接管已验证（2026-12-06）

### Verified
- 独立容器全新环境：`identity.json` 的 `trust_private_key` 由 Rust 种子生成，离线派生公钥与 `SgLink public key` 日志一致（cde7171e...）
- 该实例注册为新设备 964051121 并在线；验证后停止测试容器

## [Unreleased] — 设备信任密钥与 Rust 身份合流（2026-12-06）

### Added
- 桥 `LocalSeed/LocalPublicKeyHex/EnsureDefaultIdentity`；启动日志 `SgLink public key: <hex>`
- `TrustedDevices` 首次初始化优先使用 Rust 托管种子（既有安装保持原密钥）

### Fixed
- 记录并修复排障中发现的问题：删除 `trusted-devices/identity.json` 会导致服务端登录被拒（1008 重连循环），恢复并重启后在线

## [Unreleased] — M1 栈端到端回环验证（2026-12-06）

### Added
- `packages/core/sglink-session/tests/loopback.rs`：HELLO→票据认证→双向帧的端到端回环测试；过期票据拒绝用例
- `Session::finish_auth()`（控制器侧认证完成）与 `AuthMessage::from_envelope`

## [Unreleased] — 互联通道接入与构建部署流水线（2026-12-06）

### Added
- FFI 互联事件 ABI：clipboard 文本的 CBOR 编解码（供 C++/Android/ArkTS 通道使用）
- C++ 桥 `ClipboardEncode/ClipboardDecode/InterconnectSelfTest`，启动日志 `SgLink interconnect: ok`
- `scripts/build-and-deploy-linux.sh`（Rust FFI + C++ 客户端 + 容器部署 + 日志校验）与 `scripts/e2e/host-run.sh`
- 验证身份跨重启稳定（两次启动 device id 均为 1652fb9b...）

## [Unreleased] — Rust 托管设备身份接入客户端（2026-12-06）

### Added
- FFI：`sglink_device_from_seed/seed/sign`、`sglink_ticket_issue`（宿主签名限时票据，CBOR）
- C++ 桥：`EnsureIdentity/LocalDeviceId/SignHex`；首次运行由 Rust 生成身份，C++ 持久化 32 字节种子（0600）
- 启动日志实测 `SgLink identity: 1652fb9bb3a7324b9a9d5e6007d2866a`；种子文件 `~/.cache/SgLink/sglink_identity.seed`
- 设备保持在线，Web 客户端连接仍正常（1280x800@30fps）

## [Unreleased] — C++ 客户端接入 Rust FFI（2026-12-06）

### Added
- `client/apps/desktop/src/sglink/ffi_bridge.{h,cpp}`：dlopen 动态加载 `libsglink_ffi.so`，缺失时优雅降级
- 客户端启动日志输出 `SgLink FFI bridge: <version>`；xmake 目标加入桥接源文件并链接 `dl`
- 验证结果：主机启动日志显示 `SgLink FFI bridge: 0.2.0`，设备保持在线

## [Unreleased] — M1 Rust 业务核心骨架（2026-12-06）

### Added
- 根 `Cargo.toml` workspace + 6 个 crate：`sglink-proto`（复制 NectarLink protocol/MPL-2.0，ALPN/URI 改为 sglink）、`sglink-identity`、`sglink-authz`、`sglink-session`、`sglink-interconnect`、`sglink-ffi`
- `docs/ai/archive/M1-Rust核心.md`：crate 分工、接线计划、构建方式
- `cargo build/test --workspace` 通过（12 个测试套件，全部 ok）

### Fixed
- 本机 cargo 镜像不可用：构建使用独立 `CARGO_HOME=/tmp/cargo-home`
- 构建脚本 apt 依赖拆分为必需/可选，避免可选包缺失导致整批安装失败

## [Unreleased] — M0 端到端互通验证（2026-12-05）

### Added
- Linux 桌面被控端 `crossdesk` 构建成功（51MB，Slint UI），在 Xvfb + xfce 下无头运行
- 端到端验证通过：服务端 `/stats` 显示设备在线；主机 `Login successful`；CLI 主控 P2P 观看 1280x800、动态画面 P2P 带宽最高 755 kbps
- `docs/images/e2e-host-xvfb.png`：主机桌面截图（Device ID / 密码 / Connected to server）
- Web 客户端信令地址支持注入：`globalThis.SGLINK_SIGNALING_URL` + `apps/web/config.local.js`（默认仍为上游地址）

### Fixed
- GCC10/C++17 兼容：新增 `compat_cxx20.h` 替换 C++20 `starts_with/ends_with`
- glib 静态链接 pcre2/ffi 顺序问题（Linux 目标追加 syslinks）
- Docker 构建脚本拆分为 `scripts/build-linux-docker.sh` + `scripts/linux/build-in-container.sh`，补齐 fuse3/fribidi 等系统依赖

## [Unreleased] — 品牌化 sg / SgLink（2026-12-05）

### Added
- `assets/brand/`：sg 品牌图标母版（SVG、16–1024 PNG、ICO、ICNS、自适应图标前景、托盘单色图标）
- `scripts/gen-icons.py`：图标生成器（可重复生成各尺寸/格式）
- `scripts/apply-branding.py`：图标套用 + 各端用户可见文案替换
- `docs/ai/archive/品牌与图标.md`：品牌规范与各端落点

### Changed
- 各端应用图标替换为 sg 图标：macOS icns、Windows ico、Linux png、Android 自适应图标、iOS AppIcon、鸿蒙 app_icon/mobile_brand、Web favicon/manifest 全套
- 157 个文件的用户可见 "CrossDesk" 文案替换为 "SgLink"（不触碰代码标识符与上游许可声明）

## [Unreleased] — 融合架构 v2 落地（2026-12-05）

### Added
- 融合架构 v2.0：SgLink 仓库为唯一主干，按能力从 demo 复制最优实现（不 fork 单一项目）
- 导入 CrossDesk 客户端工程 `client/`（GPL-3.0-only，含 desktop/android/ios/harmony/cli/mcp、libs/wire 等）
- 导入 MiniRTC `client/deps/submodules/minirtc/`（LGPL-3.0，WebRTC 媒体栈）
- 导入 CrossDesk Server `services/server/`（LGPL-3.0，WSS 信令 + TURN + SQLite + 管理台）
- 导入 CrossDesk Web Client `apps/web/`（LGPL-3.0，浏览器主控端）
- 导入 NectarLink core `third_party/nectarlink/core/`（MPL-2.0，Rust 协议/互联/FFI 基础）与 Android 端参考
- 导入 RustDesk 参考实现 `third_party/rustdesk/`（AGPL-3.0：Android 被控、虚拟显示、便携模式）
- `third_party/ATTRIBUTION.md`（来源/版本/许可/修改登记）
- ADR-0003《融合架构：SgLink 主干 + 按能力复制开源代码》
- 包名/品牌：`com.sglink.*`、SgLink（Android/鸿蒙/iOS 包标识、Web 标题、Android 应用名）

- 导入 PiuLink Rust 串流引擎 `third_party/piulink/rust-engine/`（GPL-3.0：QUIC+ICE 隧道、浏览器 WebRTC 接收）
- 导入 PiuLink 自有组件参考 `third_party/piulink/*-reference/`（PolyForm-NC，仅参考、禁入发布产物）
- 导入 mxpyrd 四仓 `third_party/mxpyrd/`（GPL-3.0：Windows 服务/锁屏、relay 负载均衡、Web 网关、Android 最小权限样本）

### Changed
- 传输/媒体：iroh → MiniRTC（WebRTC ICE/SRTP/TURN）
- 桌面/移动 UI：Flutter → CrossDesk 原生壳（Slint/Java/ArkTS）
- 服务端：Rust axum 新写 → CrossDesk Server 基座 + Rust 控制面增强
- Rust 定位：全栈核心 → 业务核心（协议/身份/授权/审计/互联/文件）

## [0.0.0] - 2026-12-05
### Added
- 仓库初始化：产品需求文档 v1.0
