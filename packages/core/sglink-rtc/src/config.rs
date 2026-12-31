// SPDX-License-Identifier: AGPL-3.0-or-later
//! `RtcPeer` 的配置类型：ICE 服务器（STUN/TURN）、ICE 传输策略、DataChannel 参数。
//!
//! 面向 v7 四级回落的快捷构造函数：
//!
//! - [`RtcConfig::loopback`]：只绑定 `127.0.0.1:0`，无 STUN/TURN（本机回环/测试）；
//! - [`RtcConfig::lan`]：绑定 `0.0.0.0:0`，只用 host 候选（L1 同网段 / Web 端 host）；
//! - [`RtcConfig::l2`]：仅 `stun:<host>:9585` + [`RTCIceTransportPolicy::All`]，**不发 TURN 凭据**；
//! - [`RtcConfig::l4`]：`turn:<host>:9585?transport=udp` + 临时凭据 +
//!   [`RTCIceTransportPolicy::Relay`]（强制走 TURN 中继，L4 兜底）。

use std::time::Duration;

/// webrtc-rs 的 ICE 传输策略（重新导出，避免上层直接依赖 `webrtc`）。
///
/// - [`RTCIceTransportPolicy::All`]：host / srflx / relay 候选都使用（L1/L2/L3 之前的 P2P 尝试）；
/// - [`RTCIceTransportPolicy::Relay`]：只用 TURN relay 候选（L4 强制中继）。
///
/// 注意该枚举标记了 `#[non_exhaustive]`，匹配时需要 `_ => ...` 分支；不要使用
/// `Unspecified`（默认值，不是合法策略）。
pub use webrtc::peer_connection::RTCIceTransportPolicy;

/// 一条 STUN/TURN 服务器配置。
///
/// 字段与 W3C `RTCIceServer` 对齐；用 [`IceServer::stun`] / [`IceServer::turn`] 生成
/// SgLink v7 的默认端口 URL，或 [`IceServer::stun_url`] / [`IceServer::turn_url`]
/// 传自定义 URL。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceServer {
    /// 一个或多个 ICE URL，例如 `stun:stun.example.com:9585`、
    /// `turn:turn.example.com:9585?transport=udp`。
    pub urls: Vec<String>,
    /// TURN 长期凭据用户名（STUN 留空）。
    pub username: String,
    /// TURN 长期凭据密码/临时 token（STUN 留空）。
    pub credential: String,
}

impl IceServer {
    /// 构造 SgLink v7 的 STUN 服务器：`stun:<host>:9585`（L2）。
    pub fn stun(host: &str) -> Self {
        Self::stun_url(format!("stun:{host}:9585"))
    }

    /// 用自定义 URL 构造 STUN 服务器（例如非默认端口）。
    pub fn stun_url(url: impl Into<String>) -> Self {
        Self {
            urls: vec![url.into()],
            username: String::new(),
            credential: String::new(),
        }
    }

    /// 构造 SgLink v7 的 TURN 服务器：`turn:<host>:9585?transport=udp`（L4）。
    pub fn turn(host: &str, username: impl Into<String>, credential: impl Into<String>) -> Self {
        Self::turn_url(
            format!("turn:{host}:9585?transport=udp"),
            username,
            credential,
        )
    }

    /// 用自定义 URL 构造 TURN 服务器（例如 `turn:host:3478` 或 `turns:`）。
    pub fn turn_url(
        url: impl Into<String>,
        username: impl Into<String>,
        credential: impl Into<String>,
    ) -> Self {
        Self {
            urls: vec![url.into()],
            username: username.into(),
            credential: credential.into(),
        }
    }
}

/// DataChannel 的可靠性模式。
///
/// 与 W3C `RTCDataChannelInit` 的 `ordered` + `maxRetransmits` / `maxPacketLifeTime`
/// 对齐。文本/输入/剪贴板默认走 [`Reliability::Reliable`]（有序可靠）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reliability {
    /// 可靠有序（默认）。
    #[default]
    Reliable,
    /// 最多重传 `n` 次，超时后丢弃。
    MaxRetransmits(u16),
    /// 最多保留 `ms` 毫秒，超时后丢弃。
    MaxPacketLifetime(u16),
}

/// 构造 [`crate::RtcPeer`] 的配置。
///
/// 默认值（[`Default`]）等同 [`RtcConfig::lan`]：绑定 `0.0.0.0:0`、只用 host 候选、
/// 仅 DataChannel、可靠有序通道 `sglink`。**本机测试请显式用 [`RtcConfig::loopback`]**，
/// 避免绑定/收集全部网卡。
#[derive(Debug, Clone)]
pub struct RtcConfig {
    /// ICE 服务器列表（STUN / TURN）。为空时只用 host 候选。
    pub ice_servers: Vec<IceServer>,
    /// ICE 传输策略：`All`（默认，P2P 尝试）或 `Relay`（强制 TURN 中继）。
    pub ice_transport_policy: RTCIceTransportPolicy,
    /// 是否只用 DataChannel（默认 `true`）。
    ///
    /// 为 `false` 时注册 webrtc-rs 的默认编解码器（Opus/H.264/VP8/VP9/AV1…）与默认
    /// interceptor，可用 [`crate::RtcPeer::add_opus_track`] /
    /// [`crate::RtcPeer::add_h264_track`] 发送媒体轨。
    pub data_channel_only: bool,
    /// 本端作为 offerer 创建 DataChannel 时使用的标签；默认 `sglink`。
    pub channel_label: String,
    /// 是否保证有序（默认 `true`）。
    pub ordered: bool,
    /// 可靠性模式（默认 [`Reliability::Reliable`]）。
    pub reliability: Reliability,
    /// 本地 UDP 绑定地址列表（字符串形式，交给 webrtc-rs 解析/展开）。
    ///
    /// - 回环：`["127.0.0.1:0"]`；
    /// - 生产/L2/L4：`["0.0.0.0:0"]`（webrtc-rs 会按网卡逐个绑定，端口 0 取临时端口）；
    /// - 指定网卡：`["192.168.1.10:0"]`。
    pub udp_addrs: Vec<String>,
    /// 等待 ICE gathering 完成的上限（非 trickle：offer/answer 返回前等齐候选）。
    pub gather_timeout: Duration,
    /// DataChannel 发送缓冲区上限（字节）；`None` 表示不设上限（webrtc-rs 默认）。
    ///
    /// 设置后 `send_text`/`send_bytes` 在缓冲满时等待，避免内存无限增长。
    pub send_buffer_limit: Option<usize>,
}

impl Default for RtcConfig {
    fn default() -> Self {
        Self::lan()
    }
}

impl RtcConfig {
    /// 本机回环：绑定 `127.0.0.1:0`，无 STUN/TURN，仅 DataChannel。
    pub fn loopback() -> Self {
        Self {
            ice_servers: Vec::new(),
            ice_transport_policy: RTCIceTransportPolicy::All,
            data_channel_only: true,
            channel_label: "sglink".to_owned(),
            ordered: true,
            reliability: Reliability::Reliable,
            udp_addrs: vec!["127.0.0.1:0".to_owned()],
            gather_timeout: Duration::from_secs(10),
            send_buffer_limit: None,
        }
    }

    /// L1 / 同网段 / Web host 候选：绑定 `0.0.0.0:0`，无 STUN/TURN，仅 DataChannel。
    pub fn lan() -> Self {
        Self {
            udp_addrs: vec!["0.0.0.0:0".to_owned()],
            ..Self::loopback()
        }
    }

    /// L2 P2P：只用 STUN `stun:<host>:9585`，策略 [`RTCIceTransportPolicy::All`]。
    ///
    /// **不包含 TURN 凭据**（v7 要求 L2 阶段禁用 TURN，避免绕过 L3）。
    pub fn l2(stun_host: &str) -> Self {
        Self {
            ice_servers: vec![IceServer::stun(stun_host)],
            ice_transport_policy: RTCIceTransportPolicy::All,
            // L2 预算 12s：gathering 超时按「已收集到的候选」继续（见 `wait_for_gathering`），
            // 2.5s 足够拿到 host + 可达接口的 srflx（多网卡/VPN 时个别接口 STUN 无响应不再拖满 10s）。
            gather_timeout: Duration::from_millis(2500),
            ..Self::lan()
        }
    }

    /// L2 P2P（自定义 STUN URL，例如非默认端口/自建测试 STUN）。
    pub fn l2_url(stun_url: impl Into<String>) -> Self {
        Self {
            ice_servers: vec![IceServer::stun_url(stun_url)],
            ice_transport_policy: RTCIceTransportPolicy::All,
            gather_timeout: Duration::from_millis(2500),
            ..Self::lan()
        }
    }

    /// L4 TURN 兜底：`turn:<host>:9585?transport=udp` + 临时凭据 + 强制 `Relay`。
    ///
    /// 调用方应使用服务端 `/api/turn-token` 风格的临时凭据；本 crate 不负责获取。
    pub fn l4(turn_host: &str, username: impl Into<String>, credential: impl Into<String>) -> Self {
        Self {
            ice_servers: vec![IceServer::turn(turn_host, username, credential)],
            ice_transport_policy: RTCIceTransportPolicy::Relay,
            ..Self::lan()
        }
    }

    /// L4 TURN 兜底（自定义 TURN URL，例如 mock TURN 的临时端口或 `turns:`）。
    pub fn l4_url(
        turn_url: impl Into<String>,
        username: impl Into<String>,
        credential: impl Into<String>,
    ) -> Self {
        Self {
            ice_servers: vec![IceServer::turn_url(turn_url, username, credential)],
            ice_transport_policy: RTCIceTransportPolicy::Relay,
            ..Self::lan()
        }
    }

    /// 追加一个 ICE 服务器（可多次调用，例如 STUN + TURN 同时给出）。
    pub fn with_ice_server(mut self, server: IceServer) -> Self {
        self.ice_servers.push(server);
        self
    }

    /// 覆盖 ICE 服务器列表。
    pub fn with_ice_servers(mut self, servers: impl IntoIterator<Item = IceServer>) -> Self {
        self.ice_servers = servers.into_iter().collect();
        self
    }

    /// 设置 ICE 传输策略（`All` / `Relay`）。
    pub fn with_ice_transport_policy(mut self, policy: RTCIceTransportPolicy) -> Self {
        self.ice_transport_policy = policy;
        self
    }

    /// 是否启用媒体轨支持（`true` 表示注册默认编解码器与 interceptor，
    /// 即 `data_channel_only = false`）。
    pub fn with_media(mut self, enabled: bool) -> Self {
        self.data_channel_only = !enabled;
        self
    }

    /// 设置本端创建的 DataChannel 标签。
    pub fn with_channel_label(mut self, label: impl Into<String>) -> Self {
        self.channel_label = label.into();
        self
    }

    /// 设置 DataChannel 的有序性与可靠性。
    pub fn with_reliability(mut self, ordered: bool, reliability: Reliability) -> Self {
        self.ordered = ordered;
        self.reliability = reliability;
        self
    }

    /// 设置本地 UDP 绑定地址列表。
    pub fn with_udp_addrs(mut self, addrs: impl IntoIterator<Item = String>) -> Self {
        self.udp_addrs = addrs.into_iter().collect();
        self
    }

    /// 设置等待 ICE gathering 完成的上限。
    pub fn with_gather_timeout(mut self, timeout: Duration) -> Self {
        self.gather_timeout = timeout;
        self
    }

    /// 设置 DataChannel 发送缓冲区上限（字节）。
    pub fn with_send_buffer_limit(mut self, bytes: usize) -> Self {
        self.send_buffer_limit = Some(bytes);
        self
    }

    /// 是否启用媒体轨（`!data_channel_only`）。
    pub fn media_enabled(&self) -> bool {
        !self.data_channel_only
    }
}
