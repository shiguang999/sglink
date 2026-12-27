// SPDX-License-Identifier: AGPL-3.0-or-later
//! 真实 BLE 广播/扫描 I/O 的接入点。
//!
//! 当前仓库不内置 BLE 协议栈依赖（`btleplug` 等），原因：
//! 1. 需要在有蓝牙硬件的机器上验证（CI 容器没有蓝牙）；
//! 2. 各平台权限差异大（macOS 需 Info.plist + CoreBluetooth，Windows 需 WinRT）。
//!
//! 接入方式（后续迭代）：
//! ```ignore
//! // 1. 电脑端：周期性广播
//! let peripheral = btleplug::platform::Manager::new().await?
//!     .adapters().await?[0]
//!     .start_advertising(&adv).await?;
//!
//! // 2. 手机端：扫描并解析
//! central.start_scan(ScanFilter::default()).await?;
//! for p in central.peripherals().await? {
//!     if let Some(data) = p.properties().await?.and_then(|x| x.manufacturer_data.get(&COMPANY_ID)) {
//!         let beacon = BleBeacon::decode(data)?;
//!     }
//! }
//! ```
//!
//! 载荷格式与 [`crate::BleBeacon`] 一致，因此替换实现不影响上层逻辑。

use crate::{Availability, BleBeacon};

/// 广播/扫描后端（占位：当前返回"不支持"，等待接入 btleplug）。
pub trait BleRadio {
    /// 是否可用。
    fn availability(&self) -> Availability;
    /// 开始广播。
    fn advertise(&self, beacon: &BleBeacon) -> Result<(), String>;
    /// 扫描一次（返回解析到的所有 SgLink Beacon）。
    fn scan(&self) -> Result<Vec<BleBeacon>, String>;
}

/// 未接入真实协议栈时的空实现。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopRadio;

impl BleRadio for NoopRadio {
    fn availability(&self) -> Availability {
        crate::availability()
    }

    fn advertise(&self, _beacon: &BleBeacon) -> Result<(), String> {
        Err("BLE 广播后端尚未接入（需要 btleplug + 蓝牙硬件）".to_string())
    }

    fn scan(&self) -> Result<Vec<BleBeacon>, String> {
        Err("BLE 扫描后端尚未接入（需要 btleplug + 蓝牙硬件）".to_string())
    }
}
