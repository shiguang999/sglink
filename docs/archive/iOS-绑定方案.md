# SgLink iOS 绑定方案（设计稿，未实施）

> 状态：**已构建并验证静态库/xcframework（2026-12-07）**。
> 本机 Xcode 13.4.1 / iOS SDK 15.5（macOS 12.6.9 Intel）：
> `aarch64-apple-ios` 与 `x86_64-apple-ios` 静态库编译通过，`xcodebuild -create-xcframework`
> 生成双切片 xcframework；Swift 对模拟器切片编译链接成功，并在 macOS 宿主完成 Swift↔Rust 运行时互通
> （身份、链路握手、剪贴板/电量/通知收发）。
> iOS App 工程与真机签名仍需在 Xcode 内完成（本仓库未建工程）。

## 1. 目标

iOS 手机与 PC（Win/Linux/mac）之间的互联：
通知镜像、剪贴板、文件互传、电量/网络状态、查找手机。
远程控制 / 短信 / 远程输入 **不在 iOS 平台能力内**（见 §5）。

## 2. 架构（与 Android/鸿蒙一致，只换 FFI 层）

```
iOS 壳(Swift + SwiftUI)
   │  C ABI（头文件 packages/platform/sglink-ffi/include/sglink.h）
   ▼
libsglink_ffi.a（静态库，aarch64-apple-ios / aarch64-apple-ios-sim）
   │
   ├─ sglink-identity/authz（Ed25519 设备身份、票据）
   ├─ sglink-interconnect::channel（LEB128+CBOR 帧、握手、事件、文件）
   └─ sglink-interconnect::DiscoverySocket（UDP 1716 广播/接收）
```

- 传输：TCP（现有 FFI `sglink_link_open/close` + fd ABI 在 iOS 同样可用）；
  QUIC 阶段统一换 `sglink-transport`，壳层 API 不变。
- 复用 PC 侧同样的 `sglink_link_*` ABI，Swift 侧用 `@_silgen_name` 或桥接头文件直接调用。

## 3. 构建步骤

```bash
# 1) 目标三元组
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios

# 2) 静态库（设备）
cargo build --release -p sglink-ffi --target aarch64-apple-ios
# 产物：target/aarch64-apple-ios/release/libsglink_ffi.a

# 3) 模拟器 / xcframework 合并
cargo build --release -p sglink-ffi --target aarch64-apple-ios-sim
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/libsglink_ffi.a \
  -library target/aarch64-apple-ios-sim/release/libsglink_ffi.a \
  -output SgLinkCore.xcframework

# 4) Xcode 工程：拖入 xcframework + 头文件（module map 可手写）
```

## 4. Swift 侧接口草案

```swift
import SgLinkCore

final class SgLinkLink {
    private var fd: Int32 = -1

    func open(host: String, port: UInt16) -> Bool {
        fd = sglink_link_open(host, port)     // C ABI
        guard fd > 0 else { return false }
        var id = [CChar](repeating: 0, count: 33)
        // 设备身份来自 Keychain 中保存的 seed（sglink_device_from_seed）
        let rc = sglink_link_handshake(fd, 1 /* phone */, id, "iphone")
        return rc == 0
    }

    func sendClipboard(_ text: String) { _ = sglink_link_send_clipboard(fd, text) }

    func poll() {
        var kind: UInt32 = 0
        var number: Int32 = 0
        var text = [CChar](repeating: 0, count: 512)
        if sglink_link_poll(fd, &kind, &text, 512, &number) == 0 {
            switch kind {
            case 0: UIPasteboard.general.string = String(cString: text)  // 剪贴板
            case 1: NotificationCenter.default.post(name: .sgToast,
                                                    object: String(cString: text))
            default: break
            }
        }
    }
}
```

## 5. 平台能力边界（必须如实告知用户）

| 通道 | iOS 可能性 | 说明 |
|---|---|---|
| 剪贴板（双向） | ✅ 前台/后台切换时同步 | `UIPasteboard`；后台无法持续轮询 |
| 文件互传 | ✅ | `UIDocumentPicker` / App Group 沙盒；无全盘访问 |
| 通知镜像 | ⚠️ 受限 | iOS 不允许第三方读取其它 App 通知；只能镜像**本 App** 通知，或通过「快捷指令/通知转发」变通 |
| 电量/网络 | ✅ | `UIDevice`/`NWPathMonitor` |
| 查找手机 | ✅ 响铃 | 播放声音 |
| 短信/通话/远程输入 | ❌ | 系统不允许 |
| 后台常驻 | ⚠️ | 需 `UIBackgroundModes`（voip/network 等），App Store 审核严格；自签个人用途可宽松 |

结论：iOS 定位为**剪贴板 + 文件 + 电量 + 查找手机**的「轻互联」，
通知镜像为受限能力，需要在 UI 上明确说明。

## 6. 里程碑

1. `cargo build -p sglink-ffi --target aarch64-apple-ios` 通过（无需 Xcode，只需 Xcode CLT / iOS SDK）
2. xcframework 合并 + 最小 Swift demo（连接 PC 监听端口，收发剪贴板）
3. 文件互传 + 电量上报
4. 查找手机/响铃
5. （视审核策略）后台保活与通知变通方案

## 7. 实测结果（2026-12-07）

```bash
$ ./bindings/ios/build.sh
>> create xcframework
xcframework successfully written out to: .../bindings/ios/SgLinkCore.xcframework
  .../ios-arm64/libsglink_ffi.a: arm64
  .../ios-x86_64-simulator/libsglink_ffi.a: x86_64

$ swiftc -target x86_64-apple-ios15.5-simulator -import-objc-header SgLinkCore-Bridging-Header.h     -L SgLinkCore.xcframework/ios-x86_64-simulator -lsglink_ffi SgLinkDemo.swift
（编译+链接成功）

# macOS 宿主上跑同一份 Swift 代码验证运行时互通：
$ /tmp/swifttest/sglink_swift_test
device: d628941f4448e4c7cbe639e8c3b18f5a
connect: true
event kind=2 text=            # 电量
event kind=0 text=clipboard from phone
event kind=1 text=wechat: new message - hello from android
swift interop: ok
```

PC 侧 listener 同时记录：`battery: 42% charging=false`、`clipboard: swift clipboard`。

## 8. 剩余工作

- Xcode 工程（App target + Info.plist + 签名）与真机运行
- 后台保活策略、通知镜像变通方案
- iOS 真机文件互传/剪贴板真机行为复测
