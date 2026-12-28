# sglink-connect · 四级回落连接引擎（WP1）

依据 [`docs/deploy/连接与端口方案-v7-四级回落.md`](../../../docs/deploy/连接与端口方案-v7-四级回落.md) 实现的
**L1 局域网直连 → L2 P2P 直连 → L3 自研 TCP 中继 → L4 TURN 中继** 回落编排。

本 crate 只负责「顺序、超时、降级、记录、状态文案」等可单测逻辑；真正的连接动作由调用方
通过 [`Probe`] 注入（mDNS/9587、ICE 打洞、9585/TCP 中继、TURN 后续接入）。
因此本 crate 不访问真实网络，测试用假探针 + `tokio::time::pause` 确定性推进时间。

## 行为（v7）

| 级 | `Level` | 文案 | 默认超时 | 数据过服务器 | 默认端口 |
|---|---|---|---|---|---|
| L1 | `LanDirect` | 局域网直连 | 2 s | 否 | 9587 TCP+UDP |
| L2 | `P2p` | P2P 直连 | 5 s | 否 | 临时 UDP（无固定端口） |
| L3 | `TcpRelay` | TCP 中继 | 5 s | 是 | 9585/TCP |
| L4 | `Turn` | TURN 中继 | 8 s | 是 | 9586/UDP |

- 固定按 L1 → L2 → L3 → L4 顺序尝试；**失败或超时才降级**，任一级成功即停止，不再尝试后面的层级。
- 每级独立超时（`LevelTimeouts`，可逐级覆盖）；超时后该级 future 被取消（drop）。
- 每次 `connect` / `connect_with` 都从计划的第一级（默认 L1）开始；**断开后重连重新从 L1 开始**。
- **强制**：`ConnectConfig::force(level)` 只尝试该级（失败也不回落，例如「仅 P2P」）。
- **禁用**：`ConnectConfig::disable(level)` 在顺序回落中跳过该级（例如禁用 L3）。
- 强制优先于禁用：`force` 的层级即使也在禁用集合里仍会被尝试。
- Web 客户端预设 `ConnectConfig::web()`：禁用 L3（浏览器不会说自研协议）→ L1 → L2 → L4。
- 每级结果、耗时（毫秒）与最终层级记录在可序列化的 `ConnectReport` / `ConnectionState` 中。
- 已建立的连接不会因为「另一级更快」而切换（v7：避免抖动）；只有断开/重连才重新回落。

## 用法

```rust
use sglink_connect::{ConnectConfig, ConnectionEngine, Level, ProbeError};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // 真实实现里，每个分支去连对应层级；这里用假探针演示。
    let probe = |level: Level| async move {
        match level {
            Level::LanDirect => Err(ProbeError::new("no LAN peer")),
            _ => Ok(()),
        }
    };

    let mut engine = ConnectionEngine::default();
    let report = engine.connect(&probe).await;
    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(engine.status_text(), "P2P 直连");
    assert_eq!(report.attempts.len(), 2); // L1 失败 + L2 成功；L3/L4 未尝试

    engine.disconnect();
    let report = engine.reconnect(&probe).await; // 重新从 L1 开始
    assert_eq!(report.final_level, Some(Level::P2p));
}
```

无状态入口：`connect_with(&probe, &config).await -> ConnectReport`。
闭包/函数只要满足 `Fn(Level) -> Future<Output = Result<(), ProbeError>> + Send + 'static`
就自动实现 `Probe`；也可以手动实现 `Probe`，或使用 `&dyn Probe`（trait 对象安全）。

### 主要公开 API

- `Level`：`ALL`（L1→L4）、`label()` 中文文案、`index()`、`is_direct()`、`uses_server()`、
  `available_for_web()`、`default_port()`；`Serialize`/`Deserialize` 名称为
  `lan_direct` / `p2p` / `tcp_relay` / `turn`。
- `ConnectConfig`：`force` / `disable` / `enable` / `with_timeout(s)` / `plan()` / `timeout_for()`；
  `ConnectConfig::web()`、`ConnectConfig::only(level)`。
- `LevelTimeouts`：`new(L1, L2, L3, L4)`、`get` / `set` / `with`；默认 2s/5s/5s/8s。
- `Probe` / `ProbeError` / `ProbeResult` / `ProbeFuture`：注入的单级探针。
- `connect_with(&probe, &config)`：无状态执行一次回落，返回 `ConnectReport`。
- `ConnectReport`：`attempts: Vec<AttemptRecord>`、`final_level: Option<Level>`、`elapsed_ms`；
  `is_connected()`、`status_text()`（成功为层级文案，失败为「连接失败」）、`final_level_label()`、
  `attempt_for(level)`、`last_attempt()`、`to_json()` / `from_json()`。
- `AttemptRecord`：`level`、`outcome`（`Succeeded` / `Failed` / `TimedOut`）、`elapsed_ms`、
  `detail`（失败原因/超时说明，成功时省略）。
- `ConnectionEngine`：有状态封装。`connect(&probe)`、`reconnect(&probe)`、`disconnect()`、
  `state()`、`status_text()`、`last_report()`、`is_connected()`、`connected_level()`、
  `snapshot()`、`set_config()`。
- `ConnectionState`：`Disconnected` / `Connecting` / `Connected { level }` / `Failed`；
  `label()` 文案：`未连接` / `正在连接` / 层级文案 / `连接失败`。
- `ConnectionSnapshot`：`state` + `last_report`，`to_json()` / `from_json()`。

### 序列化示例

```json
{
  "attempts": [
    { "level": "lan_direct", "outcome": "failed", "elapsed_ms": 0, "detail": "no LAN peer" },
    { "level": "p2p", "outcome": "succeeded", "elapsed_ms": 0 }
  ],
  "final_level": "p2p",
  "elapsed_ms": 0
}
```

`ConnectionState::Connected { level: Level::P2p }` →
`{"state":"connected","level":"p2p"}`。

## 测试

```sh
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-connect
cargo clippy -p sglink-connect --all-targets -- -D warnings
cargo fmt -p sglink-connect -- --check
```

`src/tests.rs` 共 25 个单测（另有 2 个 doctest），覆盖：

- 4 级各自成功、逐级失败落到下一级、全失败；
- 每级超时（慢速 future / 永久 pending）→ 降级；全部超时总耗时；延迟成功耗时记录；
- 成功即停（断言后续层级的探针未被调用）；
- 重复 `connect`、`disconnect` + `reconnect`、失败后重试均从 L1 开始；
- 强制某级（仅 P2P、强制失败不回落、强制优先于禁用）、禁用某级（禁用 L3、Web 预设、全部禁用）；
- 状态文案、层级元数据、报告字段与 JSON 往返（含可选 `detail`）；
- `Probe` trait 对象安全与 `ProbeError`。

超时测试全部使用 `#[tokio::test(start_paused = true)]`（`tokio` 的 `test-util` 仅作为
`dev-dependencies` 开启），不真实 sleep、不依赖真实网络；`elapsed_ms` 断言为虚拟时间。

## 设计要点

- `Probe` 用装箱 future（`Pin<Box<dyn Future + Send>>`）换取 trait 对象安全与 `Send`；
  引擎顺序 `await` 各探针，`tokio::time::timeout` 包住每次尝试。
- `connect_with` 纯函数式、无隐藏状态；`ConnectionEngine` 只保存配置/状态/最近报告，
  `connect` 每次按 `ConnectConfig::plan()` 从头开始，因此重连自然回到 L1。
- `ConnectReport` 只记录**实际尝试过**的层级（成功即停/禁用/强制跳过的层级不会出现）；
  `final_level` 为 `None` 即全失败或没有可尝试层级。
- 所有公开状态/结果类型都 `Serialize` + `Deserialize`（`serde`），并提供 JSON 便捷方法。
- 无 `unsafe`；workspace `unsafe_code = "deny"`、`missing_debug_implementations = "warn"` 满足。

## 遗留 / 未验证

- **真实探针未接入**：本 crate 仅提供编排；L1（mDNS/手工 IP → 9587）、L2（STUN/ICE）、
  L3（9585/TCP `/relay`）、L4（TURN 9586/UDP）的实际连接实现由后续工作接入 `Probe`。
  因此「真实网络下四级回落」尚未端到端验证。
- 超时默认值取自 v7 建议（L1 2s、L2 5s、L3 5s、L4 8s），未做真实网络实测调优。
- `Connecting` 状态不携带「正在尝试哪一级」；需要逐级进度时可在 `Probe` 实现里上报，
  或后续扩展观察者回调（当前未实现）。
- 强制与禁用冲突时以强制为准（已在文档与单测中固定）；如产品希望改为配置错误，可再调整。
- 未实现自动重连循环/退避（本 crate 只做一次回落 + 由调用方触发的重连）；
  未持久化最近报告（提供 JSON 序列化，由调用方决定存储）。
