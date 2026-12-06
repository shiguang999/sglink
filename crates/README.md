# crates/ — SgLink Rust 业务核心（M1 起）

> 定位：协议 / 身份 / 授权 / 互联 / 会话 / FFI 的跨平台核心；媒体与平台能力由 C++（CrossDesk/MiniRTC）负责，通过 C ABI/UniFFI/NAPI 接入各端壳。

| crate | 职责 | 来源 | 许可 |
|---|---|---|---|
| `sglink-proto` | 分帧、CBOR 信封、消息类型、能力协商、配对 URI、视频包格式 | 复制自 NectarLink protocol 并重命名（ALPN/URI/包名 → sglink） | MPL-2.0（文件级义务） |
| `sglink-identity` | Ed25519 设备身份、DeviceId、配对记录、信任库、签名/验签 | 新写（参考 NectarLink identity 设计） | AGPL-3.0-or-later |
| `sglink-authz` | 宿端签名限时票据、Scope、会话授权、审计记录 | 新写 | AGPL-3.0-or-later |
| `sglink-session` | 会话状态机、流多路复用、抽象 Transport、请求号 | 新写 | AGPL-3.0-or-later |
| `sglink-interconnect` | 互联模式事件（剪贴板/文件/通知/消息/通话）与能力开关 | 新写（参考 NectarLink core） | AGPL-3.0-or-later |
| `sglink-ffi` | C ABI（设备身份/版本），供 Flutter/Java/ArkTS 调用 | 新写 | AGPL-3.0-or-later |
| `sglink-cli` | 命令行：身份、邀请票据签发/验签、控制面注册/票据提交/审计 | 新写 | AGPL-3.0-or-later |
| `sglink-control` | 控制面服务：设备注册、票据记录/撤销、审计（HTTP/JSON） | 新写 | AGPL-3.0-or-later |

构建与测试：

```bash
cargo build --workspace
cargo test --workspace
```

后续（M1 剩余项）：

1. 把 `sglink-proto` 与 `sglink-authz` 接通：票据/能力协商进入握手。
2. `sglink-session` 增加与 C++ 客户端的 C ABI 适配（帧收发、会话生命周期）。
3. `sglink-ffi` 增加 UniFFI（Kotlin/Swift）与 NAPI（ArkTS）生成配置。
4. 与 `services/server` 对接：设备注册/票据撤销/审计上报。
