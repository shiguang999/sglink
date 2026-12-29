// SPDX-License-Identifier: AGPL-3.0-or-later
//! 连接编排配置（[`FlowConfig`]）与本地端点（[`Endpoint`]）。
//!
//! `Endpoint` 描述「我是谁、信令服务器在哪、用什么回落配置」；调用
//! [`Endpoint::connect`] 完成 `SignalClient` 连接 + `register`，得到 [`FlowClient`]。
//!
//! [`FlowClient`]: crate::FlowClient

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_link::{RelayClient, SignalClient};
use sglink_rtc::RtcConfig;

use crate::error::FlowError;
use crate::flow::FlowClient;
use crate::http::TurnCredentials;

/// v7 / L1 默认局域网直连端口（被控端 `LanListener` 监听；也是 `lan_candidate.port` 的缺省）。
pub const DEFAULT_LAN_PORT: u16 = 9587;
/// v7 默认 STUN 端口（L2，`stun:<host>:9585`）。
pub const DEFAULT_STUN_PORT: u16 = 9585;
/// v7 默认 TURN 端口（L4，`turn:<host>:9585?transport=udp`）。
pub const DEFAULT_TURN_PORT: u16 = 9585;
/// 默认 TURN 凭据 HTTP 请求超时。
pub const DEFAULT_TURN_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// 默认的连接码认证（challenge-response）超时：建连成功后等挑战 / 等响应的时间。
pub const DEFAULT_AUTH_TIMEOUT: Duration = Duration::from_secs(5);

/// L3 中继客户端使用的协议（9585/TCP 同端口上的 mxpyrd 原生帧，或旧 WS `/relay`）。
///
/// 默认 [`RelayProto::Auto`]：先走 mxpyrd 原生帧，失败后回退旧 WS `/relay?token=`。
/// 可用 [`FlowConfig::with_relay_proto`] 显式指定，或由环境变量
/// `SGLINK_RELAY_PROTO=mxpyrd|legacy|auto` 选择（显式配置优先）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RelayProto {
    /// 先 mxpyrd，失败回退 legacy WS（默认）。
    #[default]
    Auto,
    /// 只用 mxpyrd 原生帧（强制；失败即该级失败，不回退）。
    Mxpyrd,
    /// 只用旧 WS `/relay?token=`。
    Legacy,
}

impl RelayProto {
    /// 解析协议名（大小写不敏感；`native` 同 `mxpyrd`，`old` / `sglink` 同 `legacy`）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "mxpyrd" | "native" => Some(Self::Mxpyrd),
            "legacy" | "sglink" | "old" => Some(Self::Legacy),
            _ => None,
        }
    }

    /// 从 `SGLINK_RELAY_PROTO` 读（`mxpyrd` / `legacy` / `auto`，缺省 `auto`；未知值按
    /// `auto` 并打印提示）。
    pub fn from_env() -> Self {
        match std::env::var("SGLINK_RELAY_PROTO") {
            Ok(value) => match Self::parse(&value) {
                Some(proto) => proto,
                None => {
                    eprintln!(
                        "[flow] 未知的 SGLINK_RELAY_PROTO={value:?}，按 auto（先 mxpyrd 后 legacy）处理"
                    );
                    Self::Auto
                }
            },
            Err(_) => Self::Auto,
        }
    }

    /// 配置 / 日志里用的名字。
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Mxpyrd => "mxpyrd",
            Self::Legacy => "legacy",
        }
    }
}

/// 一次 `connect_peer` 的配置：四级回落计划/超时 + L2/L4 的 RTC 参数。
///
/// 默认值：
/// - `connect`: [`ConnectConfig::default`]（L1 2s → L2 5s → L3 5s → L4 8s）；
/// - `stun_host` / `turn_host`: `None` → 由 [`Endpoint`] 的信令服务器主机名推导；
/// - `turn_url`: `None` → 优先用 `/api/turn-credentials` 返回的带主机 URL，否则
///   `turn:<turn_host>:9585?transport=udp`（与 `RtcConfig::l4` 一致）；
/// - `turn_credentials_url`: `None` → `http://<信令 endpoint>/api/turn-credentials`
///   （信令 endpoint 是 TLS 的 `wss://` / `https://` 时为 `https://`）；
/// - `udp_addrs`: `None` → 沿用 `RtcConfig` 的默认（`0.0.0.0:0`）；
/// - `l2_rtc`: `None` → [`RtcConfig::l2`]（`stun:<stun_host>:9585`，策略 `All`）；
/// - `tls_extra_ca`: `None` → 只用系统 roots（并尊重 `SGLINK_TLS_EXTRA_CA`）；
/// - `preflight_lookup`: `true`。
///
/// 测试/特殊部署可用 [`FlowConfig::with_l2_rtc`] 覆盖 L2 的完整 `RtcConfig`
/// （例如本机无 STUN 服务时用 [`RtcConfig::loopback`]），用
/// [`FlowConfig::with_udp_addrs`] 把 RTC 绑定到回环地址，用
/// [`FlowConfig::with_turn_url`] 指向 mock/自定义端口的 TURN。
#[derive(Debug, Clone)]
pub struct FlowConfig {
    /// 传给 `sglink_connect::connect_with` 的回落计划、强制/禁用与每级超时。
    pub connect: ConnectConfig,
    /// L2 STUN 主机；`None` 时由信令 endpoint 的主机名推导。
    pub stun_host: Option<String>,
    /// L4 TURN 主机；`None` 时由信令 endpoint 的主机名推导。
    pub turn_host: Option<String>,
    /// 覆盖 L4 的 TURN URL（含端口/transport；优先于服务端返回的 `urls`）。
    pub turn_url: Option<String>,
    /// 覆盖 TURN 凭据地址（默认 `http://<信令 endpoint>/api/turn-credentials`；
    /// TLS 信令 endpoint 时默认 `https://`）。
    pub turn_credentials_url: Option<String>,
    /// 覆盖 RTC 本地 UDP 绑定地址（测试用 `127.0.0.1:0`；默认 `0.0.0.0:0`）。
    pub udp_addrs: Option<Vec<String>>,
    /// 覆盖 L2 的完整 `RtcConfig`（设置后忽略 `stun_host` 与 `udp_addrs` 对 L2 的影响）。
    pub l2_rtc: Option<RtcConfig>,
    /// TLS 额外受信任 root 的 PEM 文件（优先于 `SGLINK_TLS_EXTRA_CA`）；默认只用系统 roots。
    /// 同时用于信令 `wss://`、中继 `wss://` 与 TURN 凭据 `https://` 请求。
    pub tls_extra_ca: Option<PathBuf>,
    /// TURN 凭据 HTTP 请求超时（默认 5s）。
    pub turn_http_timeout: Duration,
    /// `connect_peer` 前先 `lookup` 对端是否在线（默认 `true`）：
    /// 离线时快速返回 [`FlowError::PeerOffline`]，避免 acceptor 空等各级超时。
    pub preflight_lookup: bool,
    /// L1 局域网直连目标 `ip:port`（例如 `192.168.1.20:9587`）。设置后
    /// `connect_peer` 会先尝试 L1（用 `lan_code` 做连接码握手），失败再回落
    /// L2/L3/L4——仍可在此模式下使用（跳过 `lookup` 预检）。
    ///
    /// 为 `None` 时 L1 **不再直接失败**：改为经 `/ws` 信令向对端发
    /// `lan_candidate_request` → 等 `lan_candidate`（对端本机 LAN IPv4 列表 +
    /// 监听端口）→ 并行 `lan_connect` 所有候选；超时/失败仍回落 L2/L3/L4。
    /// 候选列表由对端 [`FlowConfig::lan_listen_port`]（默认 9587）与
    /// [`crate::lan::lan_local_ipv4_addresses`]（或 [`Self::lan_candidate_ips`]）决定。
    pub lan_target: Option<String>,
    /// L1 连接码（6 位，与被控端本机连接码一致）；未设置 `lan_target` 时
    /// 也用于信令候选路径的握手。为 `None` 时 L1 回退用 [`Self::connection_code`]。
    pub lan_code: Option<String>,
    /// 覆盖 `lan_candidate` 通告的本机 IPv4 列表（测试 / 多网卡手动选择）。
    ///
    /// `None` = 用 [`crate::lan::lan_local_ipv4_addresses`]（getifaddrs；过滤 loopback /
    /// link-local / 未指定 / 广播 / 组播，去重，私网（10/172.16-31/192.168）优先）。
    /// `Some` 原样使用（仅去重，**不过滤** loopback —— 本机回环测试可通告 `127.0.0.1`）。
    pub lan_candidate_ips: Option<Vec<IpAddr>>,
    /// 本机 `LanListener` 的 TCP 监听端口，也是 `lan_candidate.port` 里通告的端口
    /// （默认 [`DEFAULT_LAN_PORT`] = 9587）。测试 / 修改端口时须与实际 bind 的端口一致。
    pub lan_listen_port: u16,
    /// 建连后的 **6 位连接码**（D09=B）：L2/L3/L4 建连成功后做一次
    /// challenge-response 认证（发起方 [`sglink_identity::ClientAuthState`]、
    /// 接收方 [`sglink_identity::ServerAuthState`]）；对端连接码不一致时该级失败并
    /// 继续回落下一级。为 `None` 时跳过认证（与未接入连接码的旧对端兼容）。
    ///
    /// L1 的连接码握手已内置在 `lan_connect` / `LanListener`，设置 [`Self::lan_code`]
    /// 时用 `lan_code`；只设置本字段时 L1 也回退用它作为握手连接码。
    pub connection_code: Option<String>,
    /// 额外的可接受连接码（例如界面上的「临时密码」）。仅用于**接收方**
    /// （`accept_incoming` / `connect_peer` 的应答侧）：L2/L3/L4 建连后的认证会
    /// 依次尝试 `connection_code` 与这里的每个码。发起方只应设置用户输入的那一个码。
    ///
    /// 说明：L1 局域网握手（`LanListener` / `lan_connect`）仍只使用 `lan_code` /
    /// `connection_code` 的单个码；临时码只覆盖 L2/L3/L4 的认证。
    pub extra_connection_codes: Vec<String>,
    /// 连接码认证超时（默认 [`DEFAULT_AUTH_TIMEOUT`] = 5s）。
    pub auth_timeout: Duration,
    /// L3 中继客户端协议；`None` = 按 `SGLINK_RELAY_PROTO`（未设置时 `auto`）。
    ///
    /// 显式设置优先于环境变量；`auto` 先尝试 mxpyrd 原生帧，失败后回退旧 WS `/relay`。
    pub relay_proto: Option<RelayProto>,
}

impl Default for FlowConfig {
    fn default() -> Self {
        Self {
            connect: ConnectConfig::default(),
            stun_host: None,
            turn_host: None,
            turn_url: None,
            turn_credentials_url: None,
            udp_addrs: None,
            l2_rtc: None,
            tls_extra_ca: None,
            turn_http_timeout: DEFAULT_TURN_HTTP_TIMEOUT,
            preflight_lookup: true,
            lan_target: None,
            lan_code: None,
            lan_candidate_ips: None,
            lan_listen_port: DEFAULT_LAN_PORT,
            connection_code: None,
            extra_connection_codes: Vec::new(),
            auth_timeout: DEFAULT_AUTH_TIMEOUT,
            relay_proto: None,
        }
    }
}

impl FlowConfig {
    /// 默认配置（等价于 `FlowConfig::default()`）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 替换回落计划/超时（[`ConnectConfig`]）。
    pub fn with_connect_config(mut self, connect: ConnectConfig) -> Self {
        self.connect = connect;
        self
    }

    /// 强制只尝试某一级（不回落；等价于 `connect.force(level)`）。
    pub fn force_level(mut self, level: Level) -> Self {
        self.connect = self.connect.force(level);
        self
    }

    /// 在顺序回落中禁用某一级（等价于 `connect.disable(level)`）。
    pub fn disable_level(mut self, level: Level) -> Self {
        self.connect = self.connect.disable(level);
        self
    }

    /// 覆盖 L2 STUN 主机。
    pub fn with_stun_host(mut self, host: impl Into<String>) -> Self {
        self.stun_host = Some(host.into());
        self
    }

    /// 覆盖 L4 TURN 主机。
    pub fn with_turn_host(mut self, host: impl Into<String>) -> Self {
        self.turn_host = Some(host.into());
        self
    }

    /// 覆盖 L4 TURN URL（例如 `turn:127.0.0.1:12345?transport=udp`）。
    pub fn with_turn_url(mut self, url: impl Into<String>) -> Self {
        self.turn_url = Some(url.into());
        self
    }

    /// 覆盖 TURN 凭据 HTTP 地址（例如反向代理后的 `http://host:9585/api/turn-credentials`）。
    pub fn with_turn_credentials_url(mut self, url: impl Into<String>) -> Self {
        self.turn_credentials_url = Some(url.into());
        self
    }

    /// 覆盖 RTC 本地 UDP 绑定地址列表（例如 `["127.0.0.1:0"]`）。
    pub fn with_udp_addrs<I, S>(mut self, addrs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.udp_addrs = Some(addrs.into_iter().map(Into::into).collect());
        self
    }

    /// 用完整的 `RtcConfig` 覆盖 L2（例如 `RtcConfig::loopback()`）。
    pub fn with_l2_rtc(mut self, rtc: RtcConfig) -> Self {
        self.l2_rtc = Some(rtc);
        self
    }

    /// 使用指定的 PEM 文件作为 TLS 额外受信任 root（系统 roots 仍保留）。
    ///
    /// 覆盖 `SGLINK_TLS_EXTRA_CA`；用于私有 CA / 自签证书（测试或内网部署）。
    pub fn with_tls_extra_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_extra_ca = Some(path.into());
        self
    }

    /// 设置 TURN 凭据 HTTP 超时。
    pub fn with_turn_http_timeout(mut self, timeout: Duration) -> Self {
        self.turn_http_timeout = timeout;
        self
    }

    /// 是否在 `connect_peer` 前做 `lookup` 预检（默认开启）。
    pub fn with_preflight_lookup(mut self, enabled: bool) -> Self {
        self.preflight_lookup = enabled;
        self
    }

    /// L1 局域网直连目标（`ip:port`，被控端默认监听 `9587/TCP`）。
    ///
    /// 设置后 `connect_peer` 的 L1 探针会调 [`crate::lan::lan_connect`]；成功即停在
    /// L1（`Connection::Lan`），失败则照常回落 L2/L3/L4。设置 `lan_target` 时会
    /// **跳过 `lookup` 预检**（局域网直连不依赖信令）。
    pub fn with_lan_target(mut self, target: impl Into<String>) -> Self {
        self.lan_target = Some(target.into());
        self
    }

    /// L1 连接码（6 位，与被控端本机连接码一致）；与 [`Self::with_lan_target`] 配套。
    /// 未设置时 L1 回退用 [`Self::connection_code`]（只取单个码；额外码不参与 L1）。
    pub fn with_lan_code(mut self, code: impl Into<String>) -> Self {
        self.lan_code = Some(code.into());
        self
    }

    /// 覆盖 `lan_candidate` 通告的本机 IPv4 列表（测试 / 多网卡手动选择）。
    ///
    /// 不设置时用 [`crate::lan::lan_local_ipv4_addresses`]（getifaddrs 枚举 + 过滤）。
    /// 设置后原样通告（仅去重；不过滤 loopback，便于本机回环测试）。
    pub fn with_lan_candidate_ips<I>(mut self, ips: I) -> Self
    where
        I: IntoIterator<Item = IpAddr>,
    {
        self.lan_candidate_ips = Some(ips.into_iter().collect());
        self
    }

    /// 设置本机 `LanListener` 的监听端口（`lan_candidate.port`；默认
    /// [`DEFAULT_LAN_PORT`] = 9587）。测试 / 自定义端口时应与实际 bind 的端口一致。
    pub fn with_lan_listen_port(mut self, port: u16) -> Self {
        self.lan_listen_port = port;
        self
    }

    /// 建连后的 6 位连接码（D09=B）：L2/L3/L4 建连成功后强制做一次
    /// challenge-response 认证；错码 / 超时 / 协议不符 → 该级失败并继续回落。
    ///
    /// 接受用户输入形式（首尾空白会被去掉、ASCII 字母转大写），必须在
    /// [`normalize_connection_code`](sglink_identity::normalize_connection_code)
    /// 意义上合法，否则 `connect_peer` / `accept_incoming` 直接返回
    /// [`FlowError::ConnectionCode`]。
    ///
    /// 发起方（L2/L4 的 offerer、L3 的 relay_token offerer、`lan_connect`）是
    /// **client**；接收方（`accept_incoming`、`LanListener`）是 **server**。
    pub fn with_connection_code(mut self, code: impl Into<String>) -> Self {
        self.connection_code = Some(code.into());
        self
    }

    /// 追加一个「也可接受」的连接码（临时码）。接收方认证时依次尝试
    /// `connection_code` 与全部额外码；发起方不应设置（只应设置用户输入的那个码）。
    pub fn with_extra_connection_code(mut self, code: impl Into<String>) -> Self {
        self.extra_connection_codes.push(code.into());
        self
    }

    /// 一次设置多个可接受的连接码（第一个为主码，其余为额外码）。
    ///
    /// 用于「固定密码 + 临时密码」：被控端的流认证接受两者之一。空列表等价于
    /// 未配置（跳过认证）；非法码会在 connect / accept 时返回
    /// [`FlowError::ConnectionCode`]。
    pub fn with_connection_codes<I, S>(mut self, codes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut iter = codes.into_iter().map(Into::into);
        if let Some(primary) = iter.next() {
            self.connection_code = Some(primary);
        }
        self.extra_connection_codes = iter.collect();
        self
    }

    /// 连接码认证超时（建连成功后等挑战 / 等响应的上限）。
    pub fn with_auth_timeout(mut self, timeout: Duration) -> Self {
        self.auth_timeout = timeout;
        self
    }

    /// 选择 L3 中继客户端协议（`auto` / `mxpyrd` / `legacy`）；优先于
    /// `SGLINK_RELAY_PROTO` 环境变量。
    pub fn with_relay_proto(mut self, proto: RelayProto) -> Self {
        self.relay_proto = Some(proto);
        self
    }
}

/// 解析后的配置：把 `None` 的主机/URL 从信令 endpoint 推导出来。
#[derive(Debug, Clone)]
pub(crate) struct ResolvedFlowConfig {
    pub(crate) flow: FlowConfig,
    pub(crate) signal_endpoint: String,
    pub(crate) stun_host: String,
    pub(crate) turn_host: String,
    pub(crate) turn_credentials_url: String,
    /// 实际生效的 L3 协议（显式 `FlowConfig::relay_proto` 优先，否则环境变量，缺省 auto）。
    pub(crate) relay_proto: RelayProto,
}

impl ResolvedFlowConfig {
    /// `signal_endpoint` 必须是 `SignalClient::endpoint()` 的规范化形式：
    /// 明文 `host:port`，TLS 为 `wss://host:port`。
    pub(crate) fn resolve(signal_endpoint: &str, flow: FlowConfig) -> Self {
        let host = host_from_authority(signal_endpoint).to_string();
        let stun_host = flow.stun_host.clone().unwrap_or_else(|| host.clone());
        let turn_host = flow.turn_host.clone().unwrap_or_else(|| host.clone());
        let scheme = if endpoint_is_tls(signal_endpoint) {
            "https"
        } else {
            "http"
        };
        let authority = endpoint_authority(signal_endpoint);
        let turn_credentials_url = flow
            .turn_credentials_url
            .clone()
            .unwrap_or_else(|| format!("{scheme}://{authority}/api/turn-credentials"));
        Self {
            relay_proto: flow.relay_proto.unwrap_or_else(RelayProto::from_env),
            flow,
            signal_endpoint: signal_endpoint.to_string(),
            stun_host,
            turn_host,
            turn_credentials_url,
        }
    }

    /// mxpyrd 原生帧中继的服务器地址：信令 endpoint 的 `host:port` 部分（去掉
    /// `ws://` / `wss://` / `http://` / `https://`）。mxpyrd 是 9585/TCP 同端口上的
    /// 裸 TCP 帧，不走 TLS，所以 TLS 信令 endpoint 也只取 authority。
    pub(crate) fn mxpyrd_addr(&self) -> &str {
        endpoint_authority(&self.signal_endpoint)
    }

    /// L2 的 `RtcConfig`：默认 [`RtcConfig::l2`]（只 STUN、策略 `All`）。
    pub(crate) fn l2_rtc_config(&self) -> RtcConfig {
        if let Some(rtc) = &self.flow.l2_rtc {
            return rtc.clone();
        }
        let mut rtc = RtcConfig::l2(&self.stun_host);
        if let Some(addrs) = &self.flow.udp_addrs {
            rtc = rtc.with_udp_addrs(addrs.clone());
        }
        rtc
    }

    /// L4 的 `RtcConfig`：TURN 凭据 + `Relay` 策略（等价于 `RtcConfig::l4`，
    /// 但 URL 可由服务端 `urls` 或 `turn_url` 覆盖）。
    pub(crate) fn l4_rtc_config(&self, credentials: &TurnCredentials) -> RtcConfig {
        let mut rtc = RtcConfig::l4_url(
            self.turn_url(credentials),
            &credentials.username,
            &credentials.password,
        );
        if let Some(addrs) = &self.flow.udp_addrs {
            rtc = rtc.with_udp_addrs(addrs.clone());
        }
        rtc
    }

    /// 选择 L4 实际使用的 TURN URL。
    ///
    /// 优先级：`FlowConfig::turn_url` > 服务端返回的带主机 URL（如
    /// `turn:relay.example.com:9585?transport=udp`）> `turn:<turn_host>:9585?transport=udp`。
    pub(crate) fn turn_url(&self, credentials: &TurnCredentials) -> String {
        if let Some(url) = &self.flow.turn_url {
            return url.clone();
        }
        if let Some(url) = credentials.urls.iter().find(|url| turn_url_has_host(url)) {
            return url.clone();
        }
        format!("turn:{}:{DEFAULT_TURN_PORT}?transport=udp", self.turn_host)
    }

    /// `POST /api/turn-credentials` 的请求体：设备 id 合法时作为 `name`，否则空对象。
    pub(crate) fn turn_request_body(&self, device_id: &str) -> serde_json::Value {
        if is_valid_turn_name(device_id) {
            serde_json::json!({ "name": device_id })
        } else {
            serde_json::json!({})
        }
    }

    /// 归一化后的 6 位连接码：`None` = 未配置（跳过认证）；`Some(code)` = 大写且
    /// 已校验的 canonical 形式。
    ///
    /// 配置了额外码（`extra_connection_codes`）时，多个码用一个 `|` 连接成一个
    /// 字符串返回（`auth.rs` 负责拆分并依次尝试）——`flow.rs` 的认证调用点只传
    /// 一个 `&str`，这样无需改动它即可支持「固定密码或临时密码」。
    /// 任一个码不合法 → [`FlowError::ConnectionCode`]。
    pub(crate) fn connection_code(&self) -> Result<Option<String>, FlowError> {
        let mut codes: Vec<String> = Vec::new();
        for raw in self
            .flow
            .connection_code
            .iter()
            .chain(self.flow.extra_connection_codes.iter())
        {
            let normalized = sglink_identity::normalize_connection_code(raw).map_err(|_| {
                FlowError::ConnectionCode(
                    "6 位连接码只能包含大写字母（不含 I/O）与数字 2-9".to_string(),
                )
            })?;
            if !codes.contains(&normalized) {
                codes.push(normalized);
            }
        }
        Ok(if codes.is_empty() {
            None
        } else {
            Some(codes.join("|"))
        })
    }

    /// L1 局域网握手用的**单个**连接码：`FlowConfig::lan_code` 优先，否则
    /// `FlowConfig::connection_code`（归一化）。额外连接码（`extra_connection_codes`）
    /// 只参与 L2/L3/L4 的建连后认证，不参与 L1 的 `sglink-interconnect` 握手。
    ///
    /// `Ok(None)` = 都未配置（信令候选路径无法完成握手，L1 该级失败）。
    pub(crate) fn lan_handshake_code(&self) -> Result<Option<String>, FlowError> {
        if let Some(code) = self.flow.lan_code.as_deref() {
            return Ok(Some(code.to_string()));
        }
        match self.flow.connection_code.as_deref() {
            None => Ok(None),
            Some(raw) => sglink_identity::normalize_connection_code(raw)
                .map(Some)
                .map_err(|_| {
                    FlowError::ConnectionCode(
                        "6 位连接码只能包含大写字母（不含 I/O）与数字 2-9".to_string(),
                    )
                }),
        }
    }

    /// 本机 `lan_candidate` 里通告的 IPv4 列表：`FlowConfig::lan_candidate_ips` 覆盖优先
    /// （仅去重、不过滤），否则 [`crate::lan::lan_local_ipv4_addresses`]（getifaddrs）。
    pub(crate) fn lan_candidate_ips(&self) -> Vec<IpAddr> {
        match &self.flow.lan_candidate_ips {
            Some(ips) => crate::lan::dedup_ip_addrs(ips.iter().copied()),
            None => crate::lan::lan_local_ipv4_addresses(),
        }
    }
}

/// endpoint 是否带 TLS scheme（`wss://` / `https://`）。
pub(crate) fn endpoint_is_tls(endpoint: &str) -> bool {
    matches!(
        endpoint
            .split_once("://")
            .map(|(scheme, _)| scheme.to_ascii_lowercase())
            .as_deref(),
        Some("wss" | "https")
    )
}

/// 去掉可选 scheme（`ws://` / `wss://` / `http://` / `https://`）与尾部 `/`，
/// 返回 `host:port` 部分。
pub(crate) fn endpoint_authority(endpoint: &str) -> &str {
    endpoint
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(endpoint)
        .trim_end_matches('/')
}

/// 从 `host:port` / `[::1]:port` / `wss://host:port` 取主机部分（IPv6 保留方括号）。
pub(crate) fn host_from_authority(authority: &str) -> &str {
    let authority = endpoint_authority(authority);
    match authority.rsplit_once(':') {
        Some((host, _port)) if !host.is_empty() => host,
        _ => authority,
    }
}

/// TURN URL 是否自带主机（而不是 `turn:9585?transport=udp` 这种仅端口的形式）。
///
/// 只认 `turn:` / `turns:`：服务端 `/api/turn-credentials` 的 `urls` 可能同时含
/// `stun:` 与 `turn:`（`SGLINK_TURN_URLS=stun:…,turn:…`），L4 强制 `Relay` 策略必须
/// 用 TURN URL；把 `stun:` 当成 TURN 会让 `RtcPeer::new` 报
/// 「Relay-only ICE transport policy configured, but no TURN/TURNS servers are available」。
pub(crate) fn turn_url_has_host(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("turn:")
        .or_else(|| url.strip_prefix("turns:"))
    else {
        return false;
    };
    let authority = rest.split('?').next().unwrap_or(rest);
    if authority.starts_with('[') {
        return authority.contains("]:");
    }
    match authority.split_once(':') {
        Some((host, port)) => {
            !host.is_empty()
                && !host.chars().all(|character| character.is_ascii_digit())
                && !port.is_empty()
        }
        None => false,
    }
}

/// sglink-server `/api/turn-credentials` 对 `name` 的要求：1–64 字节，ASCII 字母数字与 `. _ -`。
fn is_valid_turn_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// 本地端点：信令服务器地址 + 本机 `device_id` + 回落配置。
///
/// ```no_run
/// use sglink_flow::{Endpoint, FlowConfig};
/// use sglink_connect::Level;
///
/// # async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_flow::FlowError> {
/// let config = FlowConfig::default().disable_level(Level::P2p);
/// let mut alice = Endpoint::new(addr.to_string(), "alice")
///     .with_config(config)
///     .connect()
///     .await?;
/// let conn = alice.connect_peer("bob").await?;
/// # let _ = conn;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Endpoint {
    server: String,
    device_id: String,
    config: FlowConfig,
}

impl Endpoint {
    /// `server` 与 [`sglink_link::SignalClient::new`] 接受的形式一致：
    /// `host:port` / `http://host:port` / `https://host:port` / `ws://host:port` /
    /// `wss://host:port`（端口必填，无路径）。`https://` 与 `wss://` 都选择 TLS：
    /// 信令走 `wss://`、中继走 `wss://`、TURN 凭据默认走 `https://`。
    pub fn new(server: impl Into<String>, device_id: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            device_id: device_id.into(),
            config: FlowConfig::default(),
        }
    }

    /// 用已解析的 `SocketAddr` 构造端点。
    pub fn from_addr(addr: SocketAddr, device_id: impl Into<String>) -> Self {
        Self::new(addr.to_string(), device_id)
    }

    /// 替换回落配置。
    pub fn with_config(mut self, config: FlowConfig) -> Self {
        self.config = config;
        self
    }

    /// 信令服务器地址（调用方传入的原始形式）。
    pub fn server(&self) -> &str {
        &self.server
    }

    /// 本机 `device_id`。
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// 当前回落配置。
    pub fn config(&self) -> &FlowConfig {
        &self.config
    }

    /// 连接信令服务器（`ws://<server>/ws`；TLS endpoint 时 `wss://<server>/ws`）
    /// 并 `register(device_id)`。
    ///
    /// 成功后返回已注册的 [`FlowClient`]，可立即 `connect_peer`。信令连接在
    /// `FlowClient` 生命周期内保持（用于 SDP / relay token 交换）；用
    /// [`FlowClient::close`] 主动关闭。
    pub async fn connect(self) -> Result<FlowClient, FlowError> {
        let mut signal = SignalClient::new(&self.server)?;
        if let Some(path) = &self.config.tls_extra_ca {
            signal = signal.with_tls_extra_ca(path.clone());
        }
        let signal_endpoint = signal.endpoint().to_string();
        let resolved = ResolvedFlowConfig::resolve(&signal_endpoint, self.config);
        let mut signal = signal.open().await?;
        signal.register(&self.device_id).await?;
        let mut relay = RelayClient::new(&signal_endpoint)?.with_device_id(&self.device_id);
        if let Some(path) = &resolved.flow.tls_extra_ca {
            relay = relay.with_tls_extra_ca(path.clone());
        }
        Ok(FlowClient::from_parts(
            signal,
            relay,
            resolved,
            self.device_id,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_rtc::RTCIceTransportPolicy;

    fn credentials(urls: &[&str]) -> TurnCredentials {
        TurnCredentials {
            username: "1766574600:alice".to_string(),
            password: "PCD++NhbVgx17+CEIAyy5f8jVb4=".to_string(),
            urls: urls.iter().map(|url| (*url).to_string()).collect(),
            ttl: Some(300),
            expires_at: Some(1766574600),
        }
    }

    #[test]
    fn host_is_extracted_from_authority_forms() {
        assert_eq!(host_from_authority("127.0.0.1:9585"), "127.0.0.1");
        assert_eq!(
            host_from_authority("relay.example.com:9585"),
            "relay.example.com"
        );
        assert_eq!(host_from_authority("[::1]:9585"), "[::1]");
        assert_eq!(host_from_authority("localhost"), "localhost");
        assert_eq!(
            host_from_authority("wss://relay.example.com:9585"),
            "relay.example.com"
        );
        assert_eq!(
            host_from_authority("https://relay.example.com:9585/"),
            "relay.example.com"
        );
        assert_eq!(host_from_authority("wss://[::1]:9585"), "[::1]");
        assert!(endpoint_is_tls("wss://127.0.0.1:9585"));
        assert!(endpoint_is_tls("https://127.0.0.1:9585"));
        assert!(!endpoint_is_tls("ws://127.0.0.1:9585"));
        assert!(!endpoint_is_tls("127.0.0.1:9585"));
    }

    #[test]
    fn turn_url_host_detection() {
        assert!(!turn_url_has_host("turn:9585?transport=udp"));
        assert!(!turn_url_has_host("turns:9585"));
        // stun: 不是 TURN URL（服务端 urls 里可能 stun 在前）。
        assert!(!turn_url_has_host("stun:relay.example.com:9585"));
        assert!(!turn_url_has_host("stun:9585"));
        assert!(turn_url_has_host(
            "turn:relay.example.com:9585?transport=udp"
        ));
        assert!(turn_url_has_host("turn:127.0.0.1:12345?transport=udp"));
        assert!(turn_url_has_host("turn:[::1]:9585?transport=udp"));
    }

    #[test]
    fn defaults_resolve_hosts_and_credentials_url_from_endpoint() {
        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", FlowConfig::default());
        assert_eq!(resolved.stun_host, "127.0.0.1");
        assert_eq!(resolved.turn_host, "127.0.0.1");
        assert_eq!(
            resolved.turn_credentials_url,
            "http://127.0.0.1:9585/api/turn-credentials"
        );
        assert_eq!(
            resolved.turn_url(&credentials(&[])),
            "turn:127.0.0.1:9585?transport=udp"
        );
    }

    #[test]
    fn tls_endpoint_resolves_https_turn_credentials_url() {
        let resolved =
            ResolvedFlowConfig::resolve("wss://relay.example.com:9585", FlowConfig::default());
        assert_eq!(resolved.stun_host, "relay.example.com");
        assert_eq!(resolved.turn_host, "relay.example.com");
        assert_eq!(
            resolved.turn_credentials_url,
            "https://relay.example.com:9585/api/turn-credentials"
        );
        assert_eq!(resolved.signal_endpoint, "wss://relay.example.com:9585");
        assert_eq!(
            resolved.turn_url(&credentials(&[])),
            "turn:relay.example.com:9585?transport=udp"
        );

        // An explicit turn_credentials_url still wins (including plain http://).
        let resolved = ResolvedFlowConfig::resolve(
            "wss://relay.example.com:9585",
            FlowConfig::default()
                .with_turn_credentials_url("http://127.0.0.1:9585/api/turn-credentials"),
        );
        assert_eq!(
            resolved.turn_credentials_url,
            "http://127.0.0.1:9585/api/turn-credentials"
        );
    }

    #[test]
    fn explicit_hosts_and_urls_override_defaults() {
        let flow = FlowConfig::default()
            .with_stun_host("stun.example.com")
            .with_turn_host("turn.example.com")
            .with_turn_credentials_url("http://api.example.com:9585/api/turn-credentials")
            .with_turn_url("turn:127.0.0.1:3478?transport=udp");
        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", flow);
        assert_eq!(resolved.stun_host, "stun.example.com");
        assert_eq!(resolved.turn_host, "turn.example.com");
        assert_eq!(
            resolved.turn_credentials_url,
            "http://api.example.com:9585/api/turn-credentials"
        );
        assert_eq!(
            resolved.turn_url(&credentials(&["turn:9585?transport=udp"])),
            "turn:127.0.0.1:3478?transport=udp"
        );
    }

    #[test]
    fn server_turn_url_with_host_wins_over_default() {
        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", FlowConfig::default());
        assert_eq!(
            resolved.turn_url(&credentials(&[
                "turn:9585?transport=udp",
                "turn:relay.example.com:9585?transport=udp"
            ])),
            "turn:relay.example.com:9585?transport=udp"
        );
        // Host-less server URL falls back to turn_host:9585.
        assert_eq!(
            resolved.turn_url(&credentials(&["turn:9585?transport=udp"])),
            "turn:127.0.0.1:9585?transport=udp"
        );
        // 服务端 `urls` 同时下发 stun（且排在前面）时，必须跳过 STUN 选 TURN；
        // 否则 L4 的 Relay-only RtcConfig 会因没有 TURN 服务器而直接失败。
        assert_eq!(
            resolved.turn_url(&credentials(&[
                "stun:api.example.com:9585",
                "turn:relay.example.com:9585?transport=udp"
            ])),
            "turn:relay.example.com:9585?transport=udp"
        );
        // 只有 STUN + 无主机的 turn 简写 → 用 turn_host:9585 兜底（不能返回 stun）。
        assert_eq!(
            resolved.turn_url(&credentials(&[
                "stun:api.example.com:9585",
                "turn:9585?transport=udp"
            ])),
            "turn:127.0.0.1:9585?transport=udp"
        );
    }

    #[test]
    fn l2_rtc_config_uses_stun_by_default_and_honours_override() {
        let resolved = ResolvedFlowConfig::resolve("192.0.2.10:9585", FlowConfig::default());
        let rtc = resolved.l2_rtc_config();
        assert_eq!(rtc.ice_transport_policy, RTCIceTransportPolicy::All);
        assert_eq!(rtc.ice_servers.len(), 1);
        assert_eq!(rtc.ice_servers[0].urls, vec!["stun:192.0.2.10:9585"]);
        assert!(rtc.ice_servers[0].username.is_empty());
        assert_eq!(rtc.udp_addrs, vec!["0.0.0.0:0"]);

        let loopback = RtcConfig::loopback();
        let resolved = ResolvedFlowConfig::resolve(
            "192.0.2.10:9585",
            FlowConfig::default().with_l2_rtc(loopback.clone()),
        );
        let rtc = resolved.l2_rtc_config();
        assert_eq!(rtc.udp_addrs, loopback.udp_addrs);
        assert!(rtc.ice_servers.is_empty());

        let resolved = ResolvedFlowConfig::resolve(
            "192.0.2.10:9585",
            FlowConfig::default().with_udp_addrs(["127.0.0.1:0"]),
        );
        assert_eq!(resolved.l2_rtc_config().udp_addrs, vec!["127.0.0.1:0"]);
    }

    #[test]
    fn l4_rtc_config_uses_relay_policy_and_credentials() {
        let resolved = ResolvedFlowConfig::resolve(
            "192.0.2.10:9585",
            FlowConfig::default().with_udp_addrs(["127.0.0.1:0"]),
        );
        let rtc = resolved.l4_rtc_config(&credentials(&["turn:9585?transport=udp"]));
        assert_eq!(rtc.ice_transport_policy, RTCIceTransportPolicy::Relay);
        assert_eq!(rtc.ice_servers.len(), 1);
        assert_eq!(
            rtc.ice_servers[0].urls,
            vec!["turn:192.0.2.10:9585?transport=udp"]
        );
        assert_eq!(rtc.ice_servers[0].username, "1766574600:alice");
        assert_eq!(
            rtc.ice_servers[0].credential,
            "PCD++NhbVgx17+CEIAyy5f8jVb4="
        );
        assert_eq!(rtc.udp_addrs, vec!["127.0.0.1:0"]);
    }

    #[test]
    fn turn_request_body_uses_valid_device_id_as_name() {
        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", FlowConfig::default());
        assert_eq!(
            resolved.turn_request_body("alice"),
            serde_json::json!({"name": "alice"})
        );
        assert_eq!(
            resolved.turn_request_body("100000001"),
            serde_json::json!({"name": "100000001"})
        );
        assert_eq!(resolved.turn_request_body(""), serde_json::json!({}));
        assert_eq!(
            resolved.turn_request_body("has space"),
            serde_json::json!({})
        );
        assert_eq!(
            resolved.turn_request_body(&"a".repeat(65)),
            serde_json::json!({})
        );
    }

    #[test]
    fn endpoint_builders_preserve_fields() {
        let addr: SocketAddr = "127.0.0.1:9585".parse().unwrap();
        let endpoint = Endpoint::from_addr(addr, "alice")
            .with_config(FlowConfig::default().disable_level(Level::P2p));
        assert_eq!(endpoint.server(), "127.0.0.1:9585");
        assert_eq!(endpoint.device_id(), "alice");
        assert!(endpoint.config().connect.is_disabled(Level::P2p));
        let endpoint = Endpoint::new("wss://relay.example.com:9585", "alice")
            .with_config(FlowConfig::default().with_tls_extra_ca("/etc/sglink/ca.pem"));
        assert_eq!(endpoint.server(), "wss://relay.example.com:9585");
        assert_eq!(
            endpoint.config().tls_extra_ca.as_deref(),
            Some(std::path::Path::new("/etc/sglink/ca.pem"))
        );
    }

    #[test]
    fn relay_proto_parses_names_and_aliases() {
        assert_eq!(RelayProto::default(), RelayProto::Auto);
        assert_eq!(RelayProto::parse("auto"), Some(RelayProto::Auto));
        assert_eq!(RelayProto::parse(""), Some(RelayProto::Auto));
        assert_eq!(RelayProto::parse(" MxPyRd "), Some(RelayProto::Mxpyrd));
        assert_eq!(RelayProto::parse("native"), Some(RelayProto::Mxpyrd));
        assert_eq!(RelayProto::parse("legacy"), Some(RelayProto::Legacy));
        assert_eq!(RelayProto::parse("old"), Some(RelayProto::Legacy));
        assert_eq!(RelayProto::parse("sglink"), Some(RelayProto::Legacy));
        assert_eq!(RelayProto::parse("nope"), None);
        assert_eq!(RelayProto::Auto.name(), "auto");
        assert_eq!(RelayProto::Mxpyrd.name(), "mxpyrd");
        assert_eq!(RelayProto::Legacy.name(), "legacy");
    }

    #[test]
    fn relay_proto_override_and_mxpyrd_address_resolution() {
        // `None` = 环境变量 / auto；显式 `with_relay_proto` 优先于环境变量。
        assert_eq!(FlowConfig::default().relay_proto, None);
        let configured = FlowConfig::default().with_relay_proto(RelayProto::Mxpyrd);
        assert_eq!(configured.relay_proto, Some(RelayProto::Mxpyrd));

        let resolved = ResolvedFlowConfig::resolve("wss://relay.example.com:9585", configured);
        assert_eq!(resolved.relay_proto, RelayProto::Mxpyrd);
        // mxpyrd 是 9585/TCP 裸帧，不走 TLS：TLS endpoint 也只取 host:port。
        assert_eq!(resolved.mxpyrd_addr(), "relay.example.com:9585");

        let resolved = ResolvedFlowConfig::resolve(
            "127.0.0.1:9585",
            FlowConfig::default().with_relay_proto(RelayProto::Legacy),
        );
        assert_eq!(resolved.relay_proto, RelayProto::Legacy);
        assert_eq!(resolved.mxpyrd_addr(), "127.0.0.1:9585");

        let resolved = ResolvedFlowConfig::resolve(
            "wss://[::1]:9585",
            FlowConfig::default().with_relay_proto(RelayProto::Auto),
        );
        assert_eq!(resolved.mxpyrd_addr(), "[::1]:9585");
    }

    #[test]
    fn lan_config_defaults_and_builders() {
        let flow = FlowConfig::default();
        assert_eq!(flow.lan_listen_port, DEFAULT_LAN_PORT);
        assert_eq!(DEFAULT_LAN_PORT, 9587);
        assert!(flow.lan_candidate_ips.is_none());
        assert!(flow.lan_target.is_none());
        assert!(flow.lan_code.is_none());

        let flow = FlowConfig::default()
            .with_lan_listen_port(12345)
            .with_lan_candidate_ips([
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 20)),
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            ]);
        assert_eq!(flow.lan_listen_port, 12345);
        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", flow);
        assert_eq!(
            resolved.lan_candidate_ips(),
            vec![
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 20)),
            ],
            "override keeps loopback (tests) and de-duplicates"
        );
    }

    #[test]
    fn lan_handshake_code_prefers_lan_code_and_falls_back_to_single_connection_code() {
        let resolved = ResolvedFlowConfig::resolve(
            "127.0.0.1:9585",
            FlowConfig::default()
                .with_lan_code("abc234")
                .with_connection_code("XYZ789")
                .with_extra_connection_code("QWER23"),
        );
        assert_eq!(
            resolved.lan_handshake_code().unwrap(),
            Some("abc234".to_string()),
            "explicit lan_code wins verbatim"
        );

        // 无 lan_code：回退到单个 connection_code（归一化），额外码不参与 L1 握手。
        let resolved = ResolvedFlowConfig::resolve(
            "127.0.0.1:9585",
            FlowConfig::default()
                .with_connection_code(" xyz789 ")
                .with_extra_connection_code("QWER23"),
        );
        assert_eq!(
            resolved.lan_handshake_code().unwrap(),
            Some("XYZ789".to_string())
        );

        let resolved = ResolvedFlowConfig::resolve("127.0.0.1:9585", FlowConfig::default());
        assert_eq!(resolved.lan_handshake_code().unwrap(), None);

        let resolved = ResolvedFlowConfig::resolve(
            "127.0.0.1:9585",
            FlowConfig::default().with_lan_code("bad code"),
        );
        assert_eq!(
            resolved.lan_handshake_code().unwrap(),
            Some("bad code".to_string())
        );
    }
}
