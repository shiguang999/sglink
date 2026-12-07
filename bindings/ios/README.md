# SgLink iOS 绑定（Swift + Rust 静态库）

## 产物

- `SgLinkCore.xcframework`（设备 arm64 + 模拟器 x86_64 两个切片，构建生成，不入库）
- `SgLinkCore-Bridging-Header.h`：Swift 桥接（`#include "sglink.h"`）
- `SgLinkDemo.swift`：最小 Swift 客户端（身份、链路握手、剪贴板/电量/通知、事件轮询）

## 构建

```bash
./bindings/ios/build.sh
# -> bindings/ios/SgLinkCore.xcframework
```

依赖：Xcode（含 iOS SDK）+ `rustup target add aarch64-apple-ios x86_64-apple-ios`。

## 验证（2026-12-07，本机实测）

- Xcode **13.4.1**，iOS SDK **15.5**（macOS 12.6.9 Intel）
- `cargo build --release -p sglink-ffi --target aarch64-apple-ios` → 设备静态库
- `cargo build --release -p sglink-ffi --target x86_64-apple-ios` → 模拟器静态库
- `xcodebuild -create-xcframework` 生成双切片 xcframework（`lipo -archs` 校验 arm64 / x86_64）
- Swift 代码对 **iOS 模拟器切片编译+链接成功**（`swiftc -target x86_64-apple-ios15.5-simulator`）
- Swift↔Rust 运行时互通（macOS 宿主同 ABI）：身份创建成功、`link_open` 连接 PC 监听端口成功、
  收到 `battery/clipboard/notification` 事件；PC 侧收到 Swift 发的 `battery 42%` 与 `swift clipboard`

## 限制

- iOS **App 打包/真机运行**需要 Xcode 工程与签名（个人自签可离线）；本仓库未建 Xcode 工程
- 通知镜像在 iOS 受限（系统不允许读其他 App 通知），见 `docs/iOS-绑定方案.md`
