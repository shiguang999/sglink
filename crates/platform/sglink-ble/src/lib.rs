// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 蓝牙（BLE）**辅助**通道。
//!
//! 蓝牙不承载视频流（BLE 带宽只有几十 KB/s，无法串流），它的作用是在
//! 「局域网不通、服务器也连不上」的情况下完成 **发现 / 配对 / 唤醒**：
//!
//! 1. 电脑端周期性广播一个 Beacon（设备 ID + 连接码 + 局域网端口）
//! 2. 手机端扫描到 Beacon 后，立即知道对端的「连接码」，可直接走局域网或服务器
//! 3. 反过来，手机广播、电脑扫描同样可行（用于唤醒休眠的电脑）
//!
//! 本 crate 提供与平台无关的部分（可单测）：
//! - [`BleBeacon`]：广播载荷的编解码（固定 24 字节，符合 BLE 广播包容量）
//! - [`availability`]：当前系统是否有可用的蓝牙适配器
//!
//! 真正的广播/扫描 I/O 需要平台 BLE 栈（`btleplug` 或各平台原生 API），
//! 且必须在有蓝牙硬件的机器上验证，见 [`radio`] 模块说明。

pub mod radio;

/// SgLink BLE 服务 UUID（自定义 128 位 UUID 的 16 位简写：0x5347 = "SG"）。
pub const SERVICE_UUID16: u16 = 0x5347;

/// 广播载荷长度（字节）。
pub const BEACON_LEN: usize = 24;

/// 广播载荷版本。
pub const BEACON_VERSION: u8 = 1;

/// 错误类型。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BleError {
    /// 载荷长度不对。
    #[error("beacon 长度必须是 {BEACON_LEN} 字节，实际 {0}")]
    BadLength(usize),
    /// 版本不支持。
    #[error("不支持的 beacon 版本：{0}")]
    BadVersion(u8),
}

/// 一条 SgLink 蓝牙广播载荷。
///
/// 布局（24 字节）：
/// ```text
/// [0]      版本 = 1
/// [1]      标志位：bit0 = 电脑端，bit1 = 请求唤醒，bit2 = 已完成配对
/// [2..10]  连接码（u64，大端，实际用 6 位数字）
/// [10..12] 局域网端口（u16，大端）
/// [12..24] 设备 ID 前 12 字节（Ed25519 指纹）
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleBeacon {
    /// 版本号。
    pub version: u8,
    /// 标志位。
    pub flags: u8,
    /// 连接码（6 位数字，跨网配对用）。
    pub connection_code: u64,
    /// 局域网监听端口。
    pub lan_port: u16,
    /// 设备 ID（取前 12 字节）。
    pub device_id: [u8; 12],
}

impl BleBeacon {
    /// 构造电脑端 Beacon。
    pub fn pc(connection_code: u64, lan_port: u16, device_id: [u8; 12]) -> Self {
        Self {
            version: BEACON_VERSION,
            flags: FLAG_PC,
            connection_code,
            lan_port,
            device_id,
        }
    }

    /// 构造手机端 Beacon（请求电脑唤醒）。
    pub fn phone(connection_code: u64, device_id: [u8; 12]) -> Self {
        Self {
            version: BEACON_VERSION,
            flags: FLAG_PHONE | FLAG_WAKE_REQUEST,
            connection_code,
            lan_port: 0,
            device_id,
        }
    }

    /// 是否来自电脑端。
    pub fn is_pc(&self) -> bool {
        self.flags & FLAG_PC != 0
    }

    /// 是否请求唤醒。
    pub fn is_wake_request(&self) -> bool {
        self.flags & FLAG_WAKE_REQUEST != 0
    }

    /// 编码为广播载荷。
    pub fn encode(&self) -> [u8; BEACON_LEN] {
        let mut out = [0u8; BEACON_LEN];
        out[0] = self.version;
        out[1] = self.flags;
        out[2..10].copy_from_slice(&self.connection_code.to_be_bytes());
        out[10..12].copy_from_slice(&self.lan_port.to_be_bytes());
        out[12..24].copy_from_slice(&self.device_id);
        out
    }

    /// 从广播载荷解析。
    pub fn decode(data: &[u8]) -> Result<Self, BleError> {
        if data.len() != BEACON_LEN {
            return Err(BleError::BadLength(data.len()));
        }
        if data[0] != BEACON_VERSION {
            return Err(BleError::BadVersion(data[0]));
        }
        let mut code = [0u8; 8];
        code.copy_from_slice(&data[2..10]);
        let mut port = [0u8; 2];
        port.copy_from_slice(&data[10..12]);
        let mut device_id = [0u8; 12];
        device_id.copy_from_slice(&data[12..24]);
        Ok(Self {
            version: data[0],
            flags: data[1],
            connection_code: u64::from_be_bytes(code),
            lan_port: u16::from_be_bytes(port),
            device_id,
        })
    }

    /// 连接码的 6 位显示形式。
    pub fn connection_code_display(&self) -> String {
        format!("{:06}", self.connection_code % 1_000_000)
    }
}

/// 标志位：电脑端。
pub const FLAG_PC: u8 = 0b0000_0001;
/// 标志位：手机端。
pub const FLAG_PHONE: u8 = 0b0000_0010;
/// 标志位：请求唤醒。
pub const FLAG_WAKE_REQUEST: u8 = 0b0000_0100;
/// 标志位：已完成配对。
pub const FLAG_PAIRED: u8 = 0b0000_1000;

/// 蓝牙可用性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// 平台不支持（例如容器 / 无蓝牙栈）。
    Unsupported,
    /// 有适配器但未开启。
    Disabled,
    /// 可用。
    Ready,
}

impl Availability {
    /// 用于界面显示的中文描述。
    pub fn label(self) -> &'static str {
        match self {
            Self::Unsupported => "不可用（无蓝牙支持）",
            Self::Disabled => "已关闭",
            Self::Ready => "可用",
        }
    }

    /// 是否可用于配对/唤醒。
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// 探测当前系统的蓝牙可用性。
///
/// 只做**轻量探测**，不引入 BLE 依赖：
/// - Linux：`/sys/class/bluetooth` 是否存在适配器
/// - macOS：`system_profiler SPBluetoothDataType` 里 `State: On`
/// - Windows：`Get-PnpDevice -Class Bluetooth` 是否有设备
pub fn availability() -> Availability {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_dir("/sys/class/bluetooth") {
            Ok(entries) => {
                if entries.flatten().next().is_some() {
                    Availability::Ready
                } else {
                    Availability::Disabled
                }
            }
            Err(_) => Availability::Unsupported,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("system_profiler")
            .args(["SPBluetoothDataType"])
            .output();
        match output {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout);
                if text.contains("State: On") {
                    Availability::Ready
                } else if text.contains("Bluetooth Controller") {
                    Availability::Disabled
                } else {
                    Availability::Unsupported
                }
            }
            Err(_) => Availability::Unsupported,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-PnpDevice -Class Bluetooth -Status OK | Select-Object -First 1",
            ])
            .output();
        match output {
            Ok(output) if !output.stdout.is_empty() => Availability::Ready,
            Ok(_) => Availability::Disabled,
            Err(_) => Availability::Unsupported,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Availability::Unsupported
    }
}
