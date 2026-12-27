# SgLink 鸿蒙绑定（NAPI + ArkTS 壳）

产物：`libsglink_napi.so`（Rust 核心 NAPI 模块，ArkTS 直接 `import`）。

## 1. 编译 NAPI 模块

```bash
export OHOS_SDK_NATIVE=/path/to/ohos-sdk/.../native/native   # OpenHarmony SDK native 目录
./bindings/harmony/build.sh                                   # -> bindings/harmony/libs/arm64-v8a/
```

脚本会交叉编译 `crates/platform/sglink-ffi` 与 `crates/platform/sglink-napi`（aarch64-unknown-linux-ohos）。

## 2. 桌面 Node 验证（同一模块）

```bash
cargo build -p sglink-napi
cp target/debug/libsglink_napi{.dylib,.node} 2>/dev/null || cp target/debug/libsglink_napi.so /tmp/sglink_napi.node
node bindings/harmony/test-napi.js /tmp/sglink_napi.node     # 身份/签名/票据冒烟
./target/release/examples/link_probe listen 19223 /tmp/napi-recv &
node bindings/harmony/test-link.js /tmp/sglink_napi.node     # 链路 E2E（握手/事件/文件）
```

## 3. DevEco 工程壳（`app/`）

`bindings/harmony/app/` 是 Stage Model 工程骨架（`EntryAbility` + `Index.ets` 页面）：

```bash
# 1) 把 NAPI 库放进 entry 的 libs（按 ABI 目录）
mkdir -p bindings/harmony/app/entry/src/main/libs/arm64-v8a
cp bindings/harmony/libs/arm64-v8a/libsglink_napi.so bindings/harmony/app/entry/src/main/libs/arm64-v8a/

# 2) DevEco Studio 打开 bindings/harmony/app，配置签名（自动签名即可），Build Hap
```

页面代码在 `app/entry/src/main/ets/pages/Index.ets`，调用 `linkOpen/linkHandshake/linkSend*/linkPoll`。
`192.168.1.10:19222` 是示例 PC 地址，按实际局域网修改。

## 3.5 HAP 构建（命令行，无需打开 IDE）

```bash
# 前置：DevEco Studio 安装于 ~/Applications/DevEco-Studio.app（26.0.1，自带 hvigor 6.26 / HarmonyOS 26.0.1 SDK / jbr）
./scripts/build-harmony-hap.sh
# -> bindings/harmony/app/entry/build/default/outputs/default/entry-default-unsigned.hap
```

实测（2026-12-08）：BUILD SUCCESSFUL，HAP 内含

```
libs/arm64-v8a/libsglink_napi.so    1257304  (crates/platform/sglink-napi 交叉编译产物)
libs/arm64-v8a/libentry_native.so   13216
libs/arm64-v8a/libc++_shared.so     1262504
```

说明：hvigor 不会自动收集 `src/main/libs` 下的 `*.so`，因此用 `externalNativeOptions`
指向 `entry/src/main/cpp/CMakeLists.txt`，以 CMake `IMPORTED` 目标（`sglink_napi`）把预编译
Rust NAPI 库带入打包流程；`nativeLib.filter` 在 26.0.1 的 schema 里被忽略，故未使用。
HAP 目前为**未签名**（无 signingConfigs），安装到设备需 DevEco 自动签名或自签 profile。

## 4. 当前验证状态

- OpenHarmony SDK 7.0（API 26）aarch64 交叉编译：**通过**
- Node E2E（握手 + 电量/剪贴板/通知/文件双向）：**通过**
- DevEco 工程壳：**已用 DevEco 26.0.1 命令行构建出未签名 HAP（2026-12-08）**；未安装未签名 HAP 到设备/模拟器（需签名）
