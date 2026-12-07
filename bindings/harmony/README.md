# SgLink 鸿蒙绑定（NAPI + ArkTS 壳）

产物：`libsglink_napi.so`（Rust 核心 NAPI 模块，ArkTS 直接 `import`）。

## 1. 编译 NAPI 模块

```bash
export OHOS_SDK_NATIVE=/path/to/ohos-sdk/.../native/native   # OpenHarmony SDK native 目录
./bindings/harmony/build.sh                                   # -> bindings/harmony/libs/arm64-v8a/
```

脚本会交叉编译 `crates/sglink-ffi` 与 `crates/sglink-napi`（aarch64-unknown-linux-ohos）。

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

## 4. 当前验证状态

- OpenHarmony SDK 7.0（API 26）aarch64 交叉编译：**通过**
- Node E2E（握手 + 电量/剪贴板/通知/文件双向）：**通过**
- DevEco 工程壳：**已提供骨架，未在本机构建 HAP（本机未装 DevEco Studio）**
