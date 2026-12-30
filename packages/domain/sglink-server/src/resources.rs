// SPDX-License-Identifier: AGPL-3.0-or-later
//! 为管理控制台尽力采样主机/进程资源。
//!
//! Linux 读取 `/proc/stat`（主机 CPU）、`/proc/self/schedstat`（进程 CPU）、
//! `/proc/meminfo`、`/proc/self/status`、`/proc/net/dev` 与 `/proc/self/fd`。
//! 所有采样都在服务端进程内完成，无需额外 crate。CPU
//! 与网络速率需要两次采样，因此第一次调用对这些字段
//! 报告 `null`，而不是编造一个 `0`。没有 procfs 的平台（macOS、
//! Windows）把所有主机指标都报告为 `null`；控制台显示「—」和一段
//! 简短的「未采集」说明。

use std::sync::Mutex;
#[cfg(target_os = "linux")]
use std::time::Instant;

use serde::Serialize;

use crate::unix_secs;

/// 最新的资源采样。所有主机指标都是可选的，因为读取
/// procfs 可能失败（容器限制、非 Linux），且不能伪造。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResourceSample {
    /// 本平台是否支持主机指标（Linux）。
    pub supported: bool,
    /// `linux` 或编译时的目标操作系统。
    pub platform: &'static str,
    /// 整台主机的 CPU 使用率（百分比，两次采样之差）。
    pub cpu_percent: Option<f64>,
    /// 服务端进程的 CPU 使用率（占单核百分比，两次采样之差）。
    pub process_cpu_percent: Option<f64>,
    /// 主机可用内存（字节）。
    pub memory_available_bytes: Option<u64>,
    /// 主机内存总量（字节）。
    pub memory_total_bytes: Option<u64>,
    /// 本服务端进程的常驻内存大小（RSS，字节）。
    pub process_rss_bytes: Option<u64>,
    /// 入站网络速率，单位为每秒 **比特**（两次采样之差）。
    pub network_rx_bps: Option<f64>,
    /// 出站网络速率，单位为每秒 **比特**（两次采样之差）。
    pub network_tx_bps: Option<f64>,
    /// 网络速率所读取的网卡接口。
    pub interface: Option<String>,
    /// 本进程打开的文件描述符数。
    pub fd_open: Option<u64>,
    /// 本进程的软 `RLIMIT_NOFILE` 上限。
    pub fd_limit: Option<u64>,
    /// 采样时的 Unix 秒时间戳。
    pub sampled_at: u64,
}

impl ResourceSample {
    fn unavailable() -> Self {
        Self {
            supported: false,
            platform: std::env::consts::OS,
            cpu_percent: None,
            process_cpu_percent: None,
            memory_available_bytes: None,
            memory_total_bytes: None,
            process_rss_bytes: None,
            network_rx_bps: None,
            network_tx_bps: None,
            interface: None,
            fd_open: None,
            fd_limit: None,
            sampled_at: unix_secs(),
        }
    }
}

#[derive(Debug, Default)]
struct SampleState {
    /// 上一次 `/proc/stat` 的 `(total, idle)` jiffies。
    #[cfg(target_os = "linux")]
    cpu: Option<(u64, u64)>,
    /// 上一次的进程 CPU 时间（纳秒）与墙上时钟。
    #[cfg(target_os = "linux")]
    process: Option<(u64, Instant)>,
    /// 上一次 `/proc/net/dev` 的 `(rx_bytes, tx_bytes)` 与墙上时钟。
    #[cfg(target_os = "linux")]
    network: Option<(u64, u64, Instant)>,
}

/// 每进程采样器，记住上一次的计数器用于计算速率。
#[derive(Debug, Default)]
pub(crate) struct ResourceSampler {
    state: Mutex<SampleState>,
}

impl ResourceSampler {
    /// 创建没有上一次采样的采样器（首次速率均为 `null`）。
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 采集一次样本。开销低，可按需运行；永不失败（
    /// 无法读取的值对应字段为 `None`）。
    pub(crate) fn sample(&self) -> ResourceSample {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(target_os = "linux")]
        {
            linux::sample(&mut state)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = &mut *state;
            ResourceSample::unavailable()
        }
    }
}

#[cfg(target_os = "linux")]
fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// 把 `/proc/meminfo` 风格的文本中的 `key: <number> kB` 解析为字节数。
#[cfg(target_os = "linux")]
fn proc_kb_field(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with(key))?;
    let rest = line[key.len()..].trim();
    let value = rest.split_whitespace().next()?;
    let kb: u64 = value.parse().ok()?;
    Some(kb.saturating_mul(1024))
}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Instant;

    use super::{ResourceSample, SampleState, proc_kb_field, read_trimmed};
    use crate::unix_secs;

    /// `/proc/self/schedstat` 以纳秒给出 CPU 时间；不可用时回退到
    /// `/proc/self/stat` 的 100 Hz USER_HZ 假设。
    fn process_cpu_ns(stat: &str) -> Option<u64> {
        if let Some(text) = read_trimmed("/proc/self/schedstat")
            && let Some(value) = text.split_whitespace().next()
            && let Ok(ns) = value.parse::<u64>()
        {
            return Some(ns);
        }
        let fields: Vec<&str> = stat.split_whitespace().collect();
        let utime: u64 = fields.get(13)?.parse().ok()?;
        let stime: u64 = fields.get(14)?.parse().ok()?;
        Some(utime.saturating_add(stime).saturating_mul(10_000_000))
    }

    fn process_self_stat() -> Option<String> {
        read_trimmed("/proc/self/stat")
    }

    fn sample_network(
        state: &mut SampleState,
        now: Instant,
    ) -> (Option<f64>, Option<f64>, Option<String>) {
        let Some(text) = read_trimmed("/proc/net/dev") else {
            return (None, None, None);
        };
        let mut best: Option<(String, u64, u64)> = None;
        for line in text.lines().skip(2) {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if name == "lo" || name.is_empty() {
                continue;
            }
            let fields: Vec<&str> = rest.split_whitespace().collect();
            let (Some(rx), Some(tx)) = (
                fields.first().and_then(|value| value.parse::<u64>().ok()),
                fields.get(8).and_then(|value| value.parse::<u64>().ok()),
            ) else {
                continue;
            };
            if best.as_ref().is_none_or(|(_, best_rx, _)| rx > *best_rx) {
                best = Some((name.to_string(), rx, tx));
            }
        }
        let Some((interface, rx, tx)) = best else {
            return (None, None, None);
        };
        let previous = state.network.replace((rx, tx, now));
        let (rx_bps, tx_bps) = match previous {
            Some((prev_rx, prev_tx, prev_at)) => {
                let elapsed = now.saturating_duration_since(prev_at).as_secs_f64();
                if elapsed <= 0.0 {
                    (None, None)
                } else {
                    (
                        Some((rx.saturating_sub(prev_rx) as f64 * 8.0) / elapsed),
                        Some((tx.saturating_sub(prev_tx) as f64 * 8.0) / elapsed),
                    )
                }
            }
            None => (None, None),
        };
        (rx_bps, tx_bps, Some(interface))
    }

    pub(super) fn sample(state: &mut SampleState) -> ResourceSample {
        let mut sample = ResourceSample::unavailable();
        sample.supported = true;

        // --- 主机 CPU：聚合 jiffies 的差值（/proc/stat 的前八个字段）。
        if let Some(text) = read_trimmed("/proc/stat")
            && let Some(line) = text.lines().next()
            && let Some(rest) = line.strip_prefix("cpu ")
        {
            let values: Vec<u64> = rest
                .split_whitespace()
                .take(8)
                .filter_map(|value| value.parse::<u64>().ok())
                .collect();
            if values.len() >= 8 {
                let total: u64 = values.iter().sum();
                let idle = values[3].saturating_add(values[4]);
                if let Some((prev_total, prev_idle)) = state.cpu.replace((total, idle)) {
                    let delta_total = total.saturating_sub(prev_total);
                    let delta_idle = idle.saturating_sub(prev_idle);
                    if delta_total > 0 {
                        let busy = delta_total.saturating_sub(delta_idle) as f64;
                        sample.cpu_percent =
                            Some((busy / delta_total as f64 * 100.0).clamp(0.0, 100.0));
                    }
                }
            }
        }

        // --- 进程 CPU：CPU 纳秒差值 / 墙上时钟差值。
        let now = Instant::now();
        if let Some(ns) = process_self_stat().as_deref().and_then(process_cpu_ns) {
            if let Some((prev_ns, prev_at)) = state.process.replace((ns, now)) {
                let elapsed = now.saturating_duration_since(prev_at).as_secs_f64();
                if elapsed > 0.0 {
                    let delta = ns.saturating_sub(prev_ns) as f64;
                    sample.process_cpu_percent =
                        Some((delta / elapsed * 100.0).clamp(0.0, 100.0 * 64.0));
                }
            }
        }

        // --- 内存：主机可用量/总量以及本进程的 RSS。
        if let Some(text) = read_trimmed("/proc/meminfo") {
            sample.memory_total_bytes = proc_kb_field(&text, "MemTotal:");
            sample.memory_available_bytes =
                proc_kb_field(&text, "MemAvailable:").or_else(|| proc_kb_field(&text, "MemFree:"));
        }
        if let Some(text) = read_trimmed("/proc/self/status") {
            sample.process_rss_bytes = proc_kb_field(&text, "VmRSS:");
        } else if let Some(text) = read_trimmed("/proc/self/statm") {
            let rss_pages: u64 = text
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if rss_pages > 0 {
                // 所有 tier-1 目标的 Linux 页大小都是 4096；statm 不借助 libc
                // 无法查询它。
                sample.process_rss_bytes = Some(rss_pages.saturating_mul(4096));
            }
        }

        // --- 网络速率及其来源网卡接口。
        let (rx_bps, tx_bps, interface) = sample_network(state, now);
        sample.network_rx_bps = rx_bps;
        sample.network_tx_bps = tx_bps;
        sample.interface = interface;

        // --- 文件描述符：/proc/self/fd 条目与软上限。
        if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
            sample.fd_open = Some(entries.count() as u64);
        }
        if let Some(text) = read_trimmed("/proc/self/limits")
            && let Some(line) = text.lines().find(|line| line.starts_with("Max open files"))
        {
            let soft = line
                .split_whitespace()
                .nth(3)
                .and_then(|value| value.parse::<u64>().ok());
            sample.fd_limit = soft;
        }

        sample.sampled_at = unix_secs();
        sample
    }
}
