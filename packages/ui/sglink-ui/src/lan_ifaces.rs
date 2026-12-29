// SPDX-License-Identifier: AGPL-3.0-or-later
//! 本机 IPv4 网卡地址枚举（「IP 连接」页的多网卡列表 / LAN 监听地址选择）。
//!
//! 设计约束：workspace 禁止 `unsafe`，且不引入新的系统依赖。这里读取
//! `ifconfig`（macOS / BSD / 多数 Linux 发行版）或 `ip -4 addr show`（Linux）
//! 的标准输出并解析 IPv4；两者都不可用（或没有解析出地址）时回退到
//! [`crate::link_service::local_lan_ip`] 的 UDP 路由探测，最后兜底 `127.0.0.1`。
//!
//! 只保留 IPv4、过滤回环 `127.0.0.0/8` 与链路本地 `169.254.0.0/16`，按
//! 「物理网卡优先、虚拟网卡靠后」排序并去重。纯解析函数可单测。

use std::net::Ipv4Addr;

/// 一个本机 IPv4 地址及其所属网卡（Slint `LanIface` 的数据来源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanIface {
    /// 网卡名（`en0` / `eth0` / `utun3` …）；回退探测时为 `本机`。
    pub name: String,
    /// 点分十进制 IPv4。
    pub ip: String,
}

/// 枚举本机所有可用 IPv4 地址（非空：至少有一条回退地址）。
pub fn lan_interfaces() -> Vec<LanIface> {
    // Windows 没有 ifconfig / ip 命令：用 sglink-flow 的跨平台枚举（UDP 路由探测 +
    // ipconfig 输出解析），与 L1 候选 `lan_candidate.ips` 用同一份地址来源。
    #[cfg(windows)]
    {
        let found: Vec<LanIface> = sglink_flow::lan_local_ipv4_addresses()
            .into_iter()
            .map(|ip| LanIface {
                name: "网卡".to_string(),
                ip: ip.to_string(),
            })
            .collect();
        if !found.is_empty() {
            return normalize(found, fallback_ip());
        }
    }
    let mut found = ifconfig_output()
        .map(|text| parse_ifconfig(&text))
        .unwrap_or_default();
    if found.is_empty()
        && let Some(text) = ip_addr_output()
    {
        found = parse_ip_addr(&text);
    }
    normalize(found, fallback_ip())
}

/// 解析 `ifconfig` 输出（macOS / Linux 的 `inet` 行）。
pub fn parse_ifconfig(text: &str) -> Vec<LanIface> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            // 形如 `en0: flags=...` 或 `en0: ...`；旧版 Linux 为 `eth0      Link encap:...`
            let name = line
                .split(|c: char| c == ':' || c.is_whitespace())
                .next()
                .unwrap_or("")
                .trim();
            current = (!name.is_empty()).then(|| name.to_string());
            continue;
        }
        let Some(name) = current.as_deref() else {
            continue;
        };
        let trimmed = line.trim_start();
        let mut tokens = trimmed.split_whitespace();
        let Some(keyword) = tokens.next() else {
            continue;
        };
        if keyword != "inet" {
            continue;
        }
        let Some(token) = tokens.next() else {
            continue;
        };
        // 兼容旧式 `inet addr:192.168.1.5`。
        let candidate = token.strip_prefix("addr:").unwrap_or(token);
        let ip = candidate.split('/').next().unwrap_or(candidate);
        if let Some(ip) = accept_ipv4(ip) {
            out.push(LanIface {
                name: name.to_string(),
                ip,
            });
        }
    }
    out
}

/// 解析 `ip -4 addr show` 输出。
pub fn parse_ip_addr(text: &str) -> Vec<LanIface> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            // 形如 `2: enp0s3: <BROADCAST,...>`；取 `:` 之间的网卡名。
            let mut parts = line.split(':');
            let index = parts.next().unwrap_or("");
            if index.trim().parse::<u32>().is_err() {
                current = None;
                continue;
            }
            let name = parts.next().unwrap_or("").trim();
            current = (!name.is_empty()).then(|| name.to_string());
            continue;
        }
        let Some(name) = current.as_deref() else {
            continue;
        };
        let mut tokens = line.split_whitespace();
        if tokens.next() != Some("inet") {
            continue;
        }
        let Some(cidr) = tokens.next() else {
            continue;
        };
        let ip = cidr.split('/').next().unwrap_or(cidr);
        if let Some(ip) = accept_ipv4(ip) {
            out.push(LanIface {
                name: name.to_string(),
                ip,
            });
        }
    }
    out
}

/// 只接受可用的单播 IPv4：排除回环、链路本地、未指定地址与 0.x。
fn accept_ipv4(raw: &str) -> Option<String> {
    let ip: Ipv4Addr = raw.parse().ok()?;
    if ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
    {
        return None;
    }
    Some(ip.to_string())
}

/// 排序（物理网卡在前）并去重；列表为空时加入 [`fallback_ip`]。
fn normalize(mut found: Vec<LanIface>, fallback: String) -> Vec<LanIface> {
    found.sort_by(|left, right| {
        interface_rank(&left.name)
            .cmp(&interface_rank(&right.name))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.ip.cmp(&right.ip))
    });
    let mut out: Vec<LanIface> = Vec::new();
    for iface in found {
        if let Some(existing) = out.iter().find(|item| item.ip == iface.ip) {
            // 同一个 IP 出现在多个网卡上：保留排名更靠前（已排好序）的那条。
            let _ = existing;
            continue;
        }
        out.push(iface);
    }
    if out.is_empty() {
        out.push(LanIface {
            name: "本机".to_string(),
            ip: fallback,
        });
    }
    out
}

/// 网卡排序权重：物理网卡 0、VPN/虚拟 1、容器/桥 2。
fn interface_rank(name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    if ["en", "eth", "wlan", "wl", "eno", "ens", "enp", "wlp", "wlo"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return 0;
    }
    if ["utun", "tun", "tap", "ppp", "wg"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return 1;
    }
    if ["docker", "veth", "br-", "vmnet", "virbr", "podman", "lo"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return 2;
    }
    1
}

fn fallback_ip() -> String {
    let ip = crate::link_service::local_lan_ip();
    if ip == "127.0.0.1" {
        "127.0.0.1".to_string()
    } else {
        ip
    }
}

fn ifconfig_output() -> Option<String> {
    let output = std::process::Command::new("ifconfig").output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn ip_addr_output() -> Option<String> {
    let output = std::process::Command::new("ip")
        .args(["-4", "addr", "show"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MACOS_IFCONFIG: &str = "lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384\n\
\tinet 127.0.0.1 netmask 0xff000000\n\
en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\
\tinet 192.168.1.238 netmask 0xffffff00 broadcast 192.168.1.255\n\
\tinet6 fe80::1%en0 prefixlen 64 scopeid 0x4\n\
utun3: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1380\n\
\tinet 10.8.0.2 --> 10.8.0.1 netmask 0xffffff00\n\
en1: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\
\tinet 169.254.10.20 netmask 0xffff0000 broadcast 169.254.255.255\n";

    const LINUX_IP_ADDR: &str = "1: lo: <LOOPBACK,UP,LOWER_UP> mtu 65536 qdisc noqueue state UNKNOWN\n    inet 127.0.0.1/8 scope host lo\n2: enp3s0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc fq_codel state UP\n    inet 192.168.0.15/24 brd 192.168.0.255 scope global dynamic enp3s0\n    inet6 fe80::1/64 scope link\n3: docker0: <NO-CARRIER,BROADCAST,MULTICAST,UP> mtu 1500\n    inet 172.17.0.1/16 brd 172.17.255.255 scope global docker0\n";

    #[test]
    fn ifconfig_output_lists_every_physical_nic_and_filters_loopback_and_link_local() {
        let list = parse_ifconfig(MACOS_IFCONFIG);
        assert_eq!(
            list,
            vec![
                LanIface {
                    name: "en0".to_string(),
                    ip: "192.168.1.238".to_string()
                },
                LanIface {
                    name: "utun3".to_string(),
                    ip: "10.8.0.2".to_string()
                },
            ],
            "应保留所有非回环 IPv4（含 VPN），过滤 169.254/127.0.0.1"
        );
    }

    #[test]
    fn ip_addr_output_is_parsed_with_cidr_suffix() {
        assert_eq!(
            parse_ip_addr(LINUX_IP_ADDR),
            vec![
                LanIface {
                    name: "enp3s0".to_string(),
                    ip: "192.168.0.15".to_string()
                },
                LanIface {
                    name: "docker0".to_string(),
                    ip: "172.17.0.1".to_string()
                },
            ]
        );
    }

    #[test]
    fn normalize_orders_physical_interfaces_first_dedupes_and_never_returns_empty() {
        let list = normalize(
            vec![
                LanIface {
                    name: "docker0".to_string(),
                    ip: "172.17.0.1".to_string(),
                },
                LanIface {
                    name: "utun3".to_string(),
                    ip: "10.8.0.2".to_string(),
                },
                LanIface {
                    name: "en1".to_string(),
                    ip: "10.0.0.9".to_string(),
                },
                LanIface {
                    name: "en0".to_string(),
                    ip: "192.168.1.238".to_string(),
                },
                // 同一个 IP 的另一条（虚拟网卡）：去重时保留物理网卡那条。
                LanIface {
                    name: "bridge100".to_string(),
                    ip: "192.168.1.238".to_string(),
                },
            ],
            "127.0.0.1".to_string(),
        );
        assert_eq!(
            list.iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            vec!["en0", "en1", "utun3", "docker0"]
        );

        let empty = normalize(Vec::new(), "10.1.2.3".to_string());
        assert_eq!(
            empty,
            vec![LanIface {
                name: "本机".to_string(),
                ip: "10.1.2.3".to_string()
            }]
        );
    }

    #[test]
    fn live_enumeration_returns_at_least_one_valid_ipv4() {
        let list = lan_interfaces();
        assert!(!list.is_empty());
        for iface in &list {
            assert!(iface.ip.parse::<Ipv4Addr>().is_ok(), "{}", iface.ip);
            assert!(!iface.name.is_empty());
        }
    }
}
