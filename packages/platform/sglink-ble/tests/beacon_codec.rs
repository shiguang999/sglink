// SPDX-License-Identifier: AGPL-3.0-or-later
//! BLE 广播载荷编解码测试。

use sglink_ble::{BEACON_LEN, BleBeacon, BleError, FLAG_PC, FLAG_WAKE_REQUEST};

#[test]
fn pc_beacon_roundtrip() {
    let device_id = [0x11u8; 12];
    let beacon = BleBeacon::pc(685674, 19222, device_id);
    let bytes = beacon.encode();
    assert_eq!(bytes.len(), BEACON_LEN);
    assert_eq!(bytes[0], 1, "版本号应为 1");

    let decoded = BleBeacon::decode(&bytes).expect("decode");
    assert_eq!(decoded, beacon);
    assert!(decoded.is_pc());
    assert!(!decoded.is_wake_request());
    assert_eq!(decoded.connection_code_display(), "685674");
    assert_eq!(decoded.lan_port, 19222);
    assert_eq!(decoded.device_id, device_id);
}

#[test]
fn phone_beacon_sets_wake_flag() {
    let beacon = BleBeacon::phone(123_456, [0x22u8; 12]);
    let decoded = BleBeacon::decode(&beacon.encode()).expect("decode");
    assert!(!decoded.is_pc());
    assert!(decoded.is_wake_request());
    assert_eq!(decoded.connection_code_display(), "123456");
    assert_eq!(decoded.lan_port, 0);
}

#[test]
fn rejects_bad_length_and_version() {
    assert_eq!(BleBeacon::decode(&[0u8; 10]), Err(BleError::BadLength(10)));
    let mut bytes = BleBeacon::pc(1, 1, [0u8; 12]).encode();
    bytes[0] = 9;
    assert_eq!(BleBeacon::decode(&bytes), Err(BleError::BadVersion(9)));
}

#[test]
fn availability_probe_returns_known_state() {
    // 只验证探测函数在任意平台都能安全返回（容器/CI 无蓝牙时为 Unsupported/Disabled）
    let state = sglink_ble::availability();
    assert!(!state.label().is_empty());
    // Ready 必须 is_usable，非 Ready 一定不可用
    assert_eq!(state.is_usable(), state == sglink_ble::Availability::Ready);
    let _ = sglink_ble::FLAG_PC | sglink_ble::FLAG_PHONE | FLAG_PC | FLAG_WAKE_REQUEST;
}
