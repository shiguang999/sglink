<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-ble

BLE 辅助通道（**L1** / M1，未接主流程）：局域网不通、服务器也连不上时用蓝牙广播完成
**发现 / 配对 / 唤醒**。蓝牙不承载视频流。

## 内容

| 项 | 说明 |
|---|---|
| `BleBeacon` | 24 字节广播载荷（版本、标志位、设备 ID、连接码、局域网端口等）的编解码 |
| `availability()` | 当前系统是否有可用蓝牙适配器（`Availability`） |
| `radio` | 平台 BLE 广播/扫描 I/O 的抽象与占位实现（真实 I/O 需平台栈） |
| `SERVICE_UUID16 = 0x5347`、`BEACON_LEN = 24`、`BEACON_VERSION = 1`、`BleError` | 常量与错误 |

## 测试

```bash
cargo test -p sglink-ble
```

`tests/beacon_codec.rs`（4 个）：PC/手机 beacon 往返、唤醒标志、长度/版本校验、可用性探测。

## 规范与相关文档

- [架构总览与目录规范](../../../docs/dev/架构总览与目录规范.md) · [ADR-0005](../../../docs/dev/adr/0005-工作区目录与命名规范.md)
- 当前仅 `sglink-ui` 用于状态展示；是否退役见 [目录清理清单](../../../docs/ai/调研-目录清理清单.md) P4。
