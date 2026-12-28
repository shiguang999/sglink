# SgLink 的「直连」与「中继」逻辑（参考 PiuLink 的实现）

> ⚠️ 已取代：需求与设计以 [产品设计-v3.md](../产品设计-v3.md) 为准（2026-12-21）。本文保留作历史记录。

> 你指出的问题：我把「直连」实现成了**TCP 直连**，把服务器当成传输通道。
> 参考 demo（PiuLink）的正确逻辑是：**先 P2P 打洞直连（UDP），打洞不通才用服务器中继转发**。
> 本文记录参考实现的真实逻辑，以及 SgLink 现有实现的差距与改造计划。

## 一、参考实现：PiuLink（demo/piulink/PiuLink-Community）

### 1.1 组件

| 组件 | 代码位置 | 职责 |
|---|---|---|
| **rendezvous**（信令/租约服务，Go） | `services/rendezvous/punch.go` | 房间内两个对端的 **ICE 候选交换**、发 ticket、记录 host 存活（15s 轮询） |
| **tunnel 引擎**（Rust） | `engines/rust/tunnel/src/ice.rs`、`lib.rs` | 用 `webrtc-ice` 做 **STUN/TURN + 打洞**，拿到 `path`（打洞出来的 UDP 路径）后跑 QUIC |
| 中继 | ICE 的 `CandidateType::Relay`（TURN） | 打洞失败时的兜底路径 |

### 1.2 关键代码（`punch.go`）

```go
type iceInfo struct {
    User        string
    Password    string
    Candidates  []string   // ICE 候选（host / srflx / relay）
    Fingerprint string
    Proof       string
}

// 两个角色各自 POST v2/exchange 提交候选：
//   c.ice[role] = &info
//   if peer := c.ice[1-role]; peer != nil { sendJSON(w, peer) }  // 有对端就回给对方
//   else { w.WriteHeader(204) }                                  // 没有就等
```

→ **服务器只交换候选，不做数据转发**。数据面由两端的 ICE 直接打通。

### 1.3 关键代码（`lib.rs::establish`）

```rust
let path = ice::rendezvous(base, lease_id, ticket, secret, role, ...).await?;  // ← 打洞得到直连路径
let socket = quic::Socket::new(path.local, path.peer, ...);                    // ← 在直连路径上跑 QUIC
```

- `ice::rendezvous` 内部用 `webrtc-ice` 的 agent：`gather_candidates`（STUN 得到 srflx）→ `add_remote_candidate` → `start` → 得到连接的 `local/peer` 地址对
- 候选类型 `host / srflx / prflx / relay`（`CandidateType::Relay` 即 TURN 中继）
- 拿到 `path` 后用 **QUIC** 承载业务数据（握手带指纹校验、超时 8s）

### 1.4 决策顺序（参考实现）

```
1. 两端在服务器上交换 ICE 候选
2. 尝试 P2P 打洞（host/srflx 候选）
   ├─ 成功 → 直连路径（数据不经过服务器）
   └─ 失败 → 使用 Relay 候选（TURN 中继）或降级到「服务器转发」
```

## 二、SgLink 现状与差距

| 能力 | 参考实现 | SgLink 现状 | 差距 |
|---|---|---|---|
| 直连 | **UDP 打洞（ICE/STUN）**，NAT 后可直连 | **TCP 直连**（要求同一局域网 / 可路由） | ❌ 缺 STUN + 打洞 |
| 中继 | ICE `Relay` 候选或服务器转发 | `sglink-relay` 房间号 + 字节流转发 | 🟡 语义接近，但不是 ICE |
| 候选交换 | 服务器交换 ICE 描述 | 服务器只做「ID → 局域网地址」目录 | ❌ 缺候选交换 |
| 传输协议 | QUIC（指纹认证） | TCP + 自定义 CBOR 帧 | 🟡 已有 `sglink-transport`（quinn）但未用于此链路 |

**结论**：现有「直连」= 局域网 TCP 直连，不是真正的 P2P；「中继」= 服务器转发，
这一层的**语义**和参考实现一致（不通才转发），但**实现**缺少打洞环节。

## 三、改造计划（按依赖顺序）

| 阶段 | 内容 | 依赖 |
|---|---|---|
| P1 | 中继服务增加 **候选交换**（`SGLINK-OPEN/EXCHANGE`，参考 `punch.go` 的 v2/open、v2/exchange） | 无 |
| P2 | `sglink-transport` 接入 **STUN + ICE 打洞**（用 quinn + 现成 STUN crate，或 `webrtc-ice`） | 需 STUN 服务器（可用自建 coturn） |
| P3 | 打洞成功 → QUIC 直连；失败 → 自动回落 `sglink-relay` | P1 + P2 |
| P4 | 文档/界面：状态显示「直连（P2P）」或「中继」 | P3 |

## 四、当前可用的两种模式（诚实标注）

1. **局域网直连**：同 Wi-Fi 下 TCP 直连（工作正常，已实测镜像/控制/聊天）
2. **服务器中继**：跨网时经 `sglink-relay` 转发（已实测串流）
3. **P2P 打洞直连**：❌ **未实现**（这是与参考实现最大的差距）

## 五、需要确认

- STUN/TURN 服务器用你现有的 coturn（`COTURN_PUBLIC_HOST` 目前是 192.168.1.238，只在局域网），
  还是要我在 `sglink.jdouzi.net` 上提供 STUN？
- 是否允许引入新依赖（`webrtc-ice` / `stun` crate）？按项目规则只用最新稳定版。
