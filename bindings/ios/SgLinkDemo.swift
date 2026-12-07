// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink iOS 最小示例：Rust 身份 + 与 PC 的互联链路（剪贴板/通知/电量）。
// 通过桥接头使用 C ABI；真机/模拟器工程里把 SgLinkCore.xcframework 拖入并链接。

import Foundation

final class SgLinkClient {
    private var fd: Int32 = -1
    private var deviceIdHex: String = ""

    /// 初始化 Rust 设备身份（seed 应存入 Keychain，这里仅演示）。
    func createIdentity() -> String {
        guard let device = sglink_device_create() else { return "" }
        defer { sglink_device_destroy(device) }
        var id = [CChar](repeating: 0, count: 33)
        guard sglink_device_id_hex(device, &id, 33) == 0 else { return "" }
        deviceIdHex = String(cString: id)
        return deviceIdHex
    }

    /// 连接 PC（PC 需开启 SGLINK_LINK_LISTEN=1 + SGLINK_LINK_PORT）。
    func connect(host: String, port: UInt16) -> Bool {
        fd = sglink_link_open(host, port)
        guard fd > 0 else { return false }
        let rc = deviceIdHex.withCString { id in
            "iphone".withCString { name in
                sglink_link_handshake(fd, 1 /* phone */, id, name)
            }
        }
        if rc != 0 {
            sglink_link_close(fd)
            fd = -1
            return false
        }
        return true
    }

    func sendClipboard(_ text: String) {
        guard fd > 0 else { return }
        _ = text.withCString { sglink_link_send_clipboard(fd, $0) }
    }

    func sendBattery(level: Int32, charging: Bool) {
        guard fd > 0 else { return }
        _ = sglink_link_send_battery(fd, UInt32(max(0, min(100, level))), charging ? 1 : 0)
    }

    func sendNotification(app: String, title: String, body: String) {
        guard fd > 0 else { return }
        _ = app.withCString { a in
            title.withCString { t in
                body.withCString { b in
                    sglink_link_send_notification(fd, a, t, b, 0)
                }
            }
        }
    }

    /// 轮询一个事件；返回 (kind, text)：0 剪贴板 / 1 通知 / 2 电量 / 3 其他。
    func poll() -> (UInt32, String)? {
        guard fd > 0 else { return nil }
        var kind: UInt32 = 0
        var number: Int32 = 0
        var buffer = [CChar](repeating: 0, count: 512)
        let rc = sglink_link_poll(fd, &kind, &buffer, 512, &number)
        guard rc == 0 else { return nil }
        return (kind, String(cString: buffer))
    }

    func disconnect() {
        if fd > 0 { sglink_link_close(fd) }
        fd = -1
    }

    deinit { disconnect() }
}
