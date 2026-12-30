// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`FlowClient`]：把 `/ws` 信令、四级回落引擎、WebRTC（L2/L4）与 TCP 中继（L3）
//! 串成一次 `connect_peer` 调用。
//!
//! # 信号协议（`signal.data` JSON）
//!
//! | 阶段 | 消息 | 方向 |
//! |---|---|---|
//! | L1 LAN 候选请求 | `{"type":"lan_candidate_request"}` | 控制端 → 对端 |
//! | L1 LAN 候选回复 | `{"type":"lan_candidate","device_id":"<对端>","ips":["192.168.1.20"],"port":9587}` | 对端 → 控制端 |
//! | L2 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>"}` | 发起方 → 应答方 |
//! | L2 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>"}` | 应答方 → 发起方 |
//! | L4 SDP offer | `{"type":"rtc_offer","sdp":"<SDP>","level":"turn"}` | 发起方 → 应答方 |
//! | L4 SDP answer | `{"type":"rtc_answer","sdp":"<SDP>","level":"turn"}` | 应答方 → 发起方 |
//! | L3 relay token | `{"type":"relay_token", ...}`（`RelayTokenOffer`，offerer 取 token 或本地生成后发出） | offerer → answerer |
//!
//! - **offerer 由 `device_id` 字典序决定**（较小者 offer，与 `pair_via_signal` 一致），
//!   两端同时调用 `connect_peer` 不会撞车；`connect_peer_as_offerer` 例外（强制 offerer，
//!   用于控制端主动连被动等待的 `accept_incoming`）。
//! - **L1（`LanDirect`）**：`FlowConfig::lan_target` 已设时直接 `lan_connect(target, …)`；
//!   否则每次 `connect_peer*` 的 L1 探针用信令向对端发 `lan_candidate_request`，对端
//!   （`accept_incoming` 或另一端的 `connect_peer` L1 等待）回 `lan_candidate`（本机 LAN
//!   IPv4 列表 + 监听端口）；控制端对候选 `ip:port` 并行 `lan_connect`（6 位连接码握手，
//!   被控端由独立 `LanListener` 接受），先成功者胜。整级受 `timeout_for(Level::LanDirect)`
//!   （默认 2s）约束，失败/超时回落 L2。**flow 不监听 9587**；`accept_incoming` 只应答
//!   候选请求，不把 L1 当作可应答的入站连接（L1 数据连接必须由 `LanListener` 接受）。
//!   旧版对端收到这两种新信令会当作无关信令缓存（`accept_incoming` 不误接），控制端 L1
//!   等到 2s 超时后照常回落 L2（向后兼容，只是拿不到 L1 加速）。
//! - L2 的消息**不带 `level` 字段**（与约定完全一致）；L4 复用同一对 `type`，但带
//!   `"level":"turn"`，避免 L2 失败后 L4 的 offer/answer 被仍在等 L2 信令的一端误收。
//! - L2/L4 等待 SDP 期间收到的其它信令（例如 L3 的 `relay_token`）不会被丢弃：
//!   进入 flow 级 backlog；进入 L3 时若已有对端的 `relay_token`，直接以 **host** 用它
//!   建连；否则按角色：offerer 取 token 发信令后作 **viewer**，answerer 等 `relay_token`
//!   作 **host**。传输由 [`FlowConfig::relay_proto`] 决定（默认 `auto`：先 mxpyrd 原生帧，
//!   失败回退旧 WS `/relay`）。
//! - SDP 信令不带 session id：一次成功的 `connect_peer` 之后重连是干净的；若上一次
//!   尝试失败并残留 `rtc_offer` / `rtc_answer`，下一次尝试可能先读到残留信令
//!   （answerer 会接受残留 offer 并等待超时，随后回落 L3/L4；L4 有 `level` 隔离）。
//!   需要严格隔离时请为每次尝试新建 `FlowClient`。
//!
//! # 被动接收入站连接（`accept_incoming`）
//!
//! [`FlowClient::accept_incoming`] 是 `connect_peer` 的接收侧：等待任意 peer 发来的
//! **连接请求**（L2 `rtc_offer`、L4 `rtc_offer` + `level:"turn"`、L3 `relay_token`），
//! 自动以 **answerer** 角色完成建连并返回 [`IncomingConnection`]（`peer_id` +
//! [`Connection`]）；`timeout` 内没有任何合适请求 → `Ok(None)`。
//!
//! - 入站请求的层级必须在 [`FlowConfig::connect`] 的尝试计划（`plan()`）内，否则视为
//!   「level 不匹配」被忽略并缓存；普通聊天、`rtc_answer`、未知 `level`、缺 `sdp` 的
//!   offer 等无关信令同样被忽略并缓存（不误接，也不丢，之后可用 `recv_signal()` 取回）。
//! - 收到 `lan_candidate_request` 时**不**作为入站连接返回，而是在后台回一条
//!   `lan_candidate`（[`LanCandidate`]：本机 LAN IPv4 + `FlowConfig::lan_listen_port`）；
//!   该控制信令被消费、不进 backlog。应答不阻塞读取循环（`tokio::spawn`），也不受
//!   `plan` 是否包含 L1 影响（局域网监听是独立循环，是否接收 L1 由 `LanListener` 决定）。
//! - 收到 offer 后强制作为 answerer（**不**按 `device_id` 字典序重新选举）：L2/L4 复用
//!   `connect_peer` 的 SDP 交换与 DataChannel 等待逻辑；L4 answerer 同样先
//!   `POST /api/turn-credentials` 取 TURN 凭据。L3 用 `relay_token` 作为 mxpyrd host
//!   （或 auto 回退旧 `/relay`）。
//! - 应答当前候选的同时**继续接收后续入站请求**，并发的尝试「先成功者胜」，其余取消：
//!   发起方 L2 超时后发来的 `relay_token` 不会被仍在进行的慢 L2 应答堵住（反之亦然）。
//!   单次应答失败（例如 L2 超时）后 `accept_incoming` 会在剩余 `timeout` 内继续等待，
//!   以承接发起方的 L2→L3→L4 回落；直到成功、超时（返回最后一次失败原因）或信令
//!   连接关闭（返回 [`LinkError::SignalClosed`]）。
//! - 入站请求的应答超时使用 `ConnectConfig::timeout_for(level)`（与 `connect_peer`
//!   的每级超时一致）；`timeout` 参数只限定**空闲时**「等待入站请求」的时间
//!   （有尝试在途时继续接收后续候选，不受该截止时间限制）。
//! - **角色**：`connect_peer` 按 `device_id` 字典序选举 offerer（较小者），用于对等
//!   双端并发；控制端主动连被控端（被控端 `accept_incoming`）时，控制端改用
//!   [`FlowClient::connect_peer_as_offerer`] 强制作为 offerer（L2/L3/L4 都支持），
//!   这样与被控端 `device_id` 大小无关，不会出现双方都等对方发 offer 的死等。

mod accept;
mod client;
mod connect;
mod lan;
mod relay;
mod rtc;
mod signals;
#[cfg(test)]
mod tests;
mod types;

pub use types::{FlowClient, IncomingConnection, RTC_ANSWER_TYPE, RTC_OFFER_TYPE, RTC_TURN_LEVEL};
