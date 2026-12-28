// SPDX-License-Identifier: AGPL-3.0-or-later
//! Best-effort host/process resource sampling for the admin console.
//!
//! Linux reads `/proc/stat` (host CPU), `/proc/self/schedstat` (process CPU),
//! `/proc/meminfo`, `/proc/self/status`, `/proc/net/dev` and `/proc/self/fd`.
//! Everything is sampled inside the server process without extra crates. CPU
//! and network rates need two samples, so the first call reports `null` for
//! those fields instead of inventing a `0`. Platforms without procfs (macOS,
//! Windows) report every host metric as `null`; the console renders "—" and a
//! short "未采集" note.

use std::sync::Mutex;
#[cfg(target_os = "linux")]
use std::time::Instant;

use serde::Serialize;

use crate::unix_secs;

/// Latest resource sample. All host metrics are optional because reading
/// procfs can fail (container limits, non-Linux) and must not be faked.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResourceSample {
    /// Whether the host metrics are supported on this platform (Linux).
    pub supported: bool,
    /// `linux` or the compile-time target OS.
    pub platform: &'static str,
    /// Whole-host CPU usage in percent (delta between two samples).
    pub cpu_percent: Option<f64>,
    /// Server process CPU in percent of one core (delta between two samples).
    pub process_cpu_percent: Option<f64>,
    /// Host memory available, in bytes.
    pub memory_available_bytes: Option<u64>,
    /// Host memory total, in bytes.
    pub memory_total_bytes: Option<u64>,
    /// Resident set size of this server process, in bytes.
    pub process_rss_bytes: Option<u64>,
    /// Inbound network rate in **bits** per second (delta between samples).
    pub network_rx_bps: Option<f64>,
    /// Outbound network rate in **bits** per second (delta between samples).
    pub network_tx_bps: Option<f64>,
    /// Interface the network rates were read from.
    pub interface: Option<String>,
    /// Open file descriptors of this process.
    pub fd_open: Option<u64>,
    /// Soft `RLIMIT_NOFILE` of this process.
    pub fd_limit: Option<u64>,
    /// Unix seconds when the sample was taken.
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
    /// Previous `/proc/stat` `(total, idle)` jiffies.
    #[cfg(target_os = "linux")]
    cpu: Option<(u64, u64)>,
    /// Previous process CPU time in nanoseconds and the wall clock.
    #[cfg(target_os = "linux")]
    process: Option<(u64, Instant)>,
    /// Previous `/proc/net/dev` `(rx_bytes, tx_bytes)` and the wall clock.
    #[cfg(target_os = "linux")]
    network: Option<(u64, u64, Instant)>,
}

/// Per-process sampler that remembers the previous counters for rate math.
#[derive(Debug, Default)]
pub(crate) struct ResourceSampler {
    state: Mutex<SampleState>,
}

impl ResourceSampler {
    /// Create a sampler with no previous sample (first rates are `null`).
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Take one sample. Cheap enough to run on demand; never fails (fields are
    /// `None` when a value cannot be read).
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

/// Parse `key: <number> kB` from `/proc/meminfo`-style text into bytes.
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

    /// `/proc/self/schedstat` exposes CPU time in nanoseconds; fall back to the
    /// 100 Hz USER_HZ assumption of `/proc/self/stat` when it is unavailable.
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

        // --- host CPU: delta of aggregate jiffies (first eight /proc/stat fields).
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

        // --- process CPU: CPU nanoseconds delta / wall-clock delta.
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

        // --- memory: host available/total and this process's RSS.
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
                // Linux page size is 4096 on every tier-1 target; statm has no
                // way to ask for it without libc.
                sample.process_rss_bytes = Some(rss_pages.saturating_mul(4096));
            }
        }

        // --- network rates and the interface they came from.
        let (rx_bps, tx_bps, interface) = sample_network(state, now);
        sample.network_rx_bps = rx_bps;
        sample.network_tx_bps = tx_bps;
        sample.interface = interface;

        // --- file descriptors: /proc/self/fd entries and the soft limit.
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
