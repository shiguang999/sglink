# M1：Rust 业务核心（packages/）设计与进度

> 版本：v0.1 ｜ 日期：2026-12-06 ｜ 状态：骨架已建立并通过编译/测试，接线待做
> 关联：《融合架构 v2.0》《包结构设计》《开发规范》

## 1. 定位

融合架构 v2 的分工：**媒体/采集/编码/各端壳/服务端基座 = C++（CrossDesk/MiniRTC）**；**业务与安全核心 = Rust（本目录）**。

```
C++ 客户端（桌面/Android/鸿蒙壳）
        │  C ABI / UniFFI / NAPI
        ▼
sglink-ffi  ──►  sglink-session  ──►  Transport 适配器（iroh / WebRTC / WS）
        │                │
        ├── sglink-authz（票据/Scope/审计）
        ├── sglink-identity（设备身份/配对/信任库）──► OS 安全存储（各端实现）
        ├── sglink-proto（帧/信封/消息/配对/视频包）
        └── sglink-interconnect（剪贴板/文件/通知/消息/通话）
```

**约束**：本目录不依赖任何 C++ 头文件、不依赖平台 API；平台能力通过 trait 注入；L0/L1（proto/identity/session）保持零平台耦合、可编 wasm。

## 2. crate 清单与状态

| crate | 状态 | 说明 |
|---|---|---|
| `sglink-proto` | ✅ 编译/122 测试通过 | 复制自 NectarLink protocol（MPL-2.0），ALPN/URI/包名改为 sglink；含分帧、CBOR 信封、消息、配对、视频包 |
| `sglink-identity` | ✅ 5 测试通过 | Ed25519 设备身份、DeviceId（BLAKE3 派生）、配对记录、信任库 trait + 内存实现 |
| `sglink-authz` | ✅ 3 测试通过 | 宿端签名限时票据（Scope：view/control/files/clipboard/audio）、离线验签、过期/受众/篡改校验、审计记录结构 |
| `sglink-session` | ✅ 6 测试通过 | 状态机、流多路复用、抽象 Transport；已接入 proto 的 LEB128 分帧与 CBOR 信封；HELLO 握手 + 版本协商 + **票据/交互确认两种认证**（`send_ticket`/`accept_ticket`/`accept_interactive`） |
| `sglink-interconnect` | ✅ 2 测试通过 | 互联能力开关（默认保守）、剪贴板/文件/通知/消息/通话事件、能力校验 |
| `sglink-ffi` | ✅ 3 测试通过 | C ABI：设备身份；**会话**（回调解传输、HELLO 握手、票据/交互认证、帧收发、请求号）；头文件 `packages/platform/sglink-ffi/include/sglink.h` |

## 3. 构建与测试

```bash
# 本机 rustup 已装 1.100.1；若 ~/.cargo 配置的镜像不可用，使用独立 CARGO_HOME：
CARGO_HOME=/tmp/cargo-home cargo build --workspace
CARGO_HOME=/tmp/cargo-home cargo test --workspace     # 12 个测试套件全绿
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

> 根目录 `Cargo.toml` 为 workspace；`client/`、`services/`、`third_party/` 不在该 workspace 内（各自独立构建）。

## 4. 下一步（M1 剩余）

1. ~~协议接线 + 票据进握手~~（已完成初步）：session 用 proto 分帧/信封，HELLO 协商版本；认证走宿主签名的 `Ticket` 验签或交互确认，认证成功后进入 Active。剩余：能力集协商细化、HTTP/WSS 客户端接入。
2. **票据进握手**：`sglink-authz` 接入会话授权（交互确认 / 票据二选一），宿端策略校验。
3. **C ABI 扩展**：会话建立/收发/文件传输/剪贴板事件；生成 `sglink.h`（cbindgen）+ UniFFI（Kotlin）+ NAPI（ArkTS）。
4. **与 C++ 客户端对接**：在 CrossDesk 会话建立处调用 FFI，替换其自研授权/设备身份部分。
5. **与服务端对接**：设备注册/在线/票据撤销/审计上报走 `services/server` 的 HTTP/WSS。
6. **测试**：协议 golden vector（Rust/Dart/TS/ArkTS 四端互解）、票据重放/越权测试、会话状态机属性测试。

## 5. 已知事项

- `sglink-proto` 为 MPL-2.0 派生代码：修改过的文件需保持 MPL-2.0 并提供源码（已在 `third_party/ATTRIBUTION.md` 登记上游与改动）。
- 本机 `~/.cargo` 配置的 USTC 镜像当前不可达，构建需用 `CARGO_HOME=/tmp/cargo-home`（临时绕过，后续在开发规范里给出统一方案）。
- FFI 的 `unsafe` 只允许出现在 `sglink-ffi`，且每个函数有 SAFETY 注释（workspace 其它 crate `unsafe_code = deny`）。


## 6. FFI 使用（C/C++ 壳）

头文件：`packages/platform/sglink-ffi/include/sglink.h`；传输由壳提供回调（send/recv），Rust 不假设网络栈。

```c
static int32_t on_send(void *user, const uint8_t *data, size_t len);          /* 发送一帧 */
static int32_t on_recv(void *user, uint8_t *buf, size_t cap, size_t *out_len); /* 0=有帧 1=暂无 */

SglinkCallbacks cb = { ctx, on_send, on_recv };
SglinkSession *s = sglink_session_create(&cb);
sglink_session_send_hello(s, pubkey32, "host,screen,files", "my-pc");   /* -> 0 */
while (sglink_session_accept_hello(s) == 1) { /* 等对端 HELLO */ }
sglink_session_accept_interactive(s, peer_id_hex, SGLINK_SCOPE_VIEW | SGLINK_SCOPE_CONTROL);
sglink_session_send_frame(s, 2 /*Clipboard*/, 0, data, len);
```

集成计划：CrossDesk C++ 客户端把「会话建立后」的身份/授权/剪贴板/文件通道切到这一层；传输回调先接现有 WSS/WebRTC DataChannel，后续再替换为 iroh。


## 7. C++ 客户端接入验证（2026-12-06）

首个 "Rust 核心被 C++ 客户端实际加载" 的端到端验证已完成：

- 新增 `client/apps/desktop/src/sglink/ffi_bridge.{h,cpp}`：`dlopen` 动态加载 `libsglink_ffi.so`（优先可执行文件同目录，其次 `../lib` 与系统路径）；找不到时优雅降级为 `unavailable`，不阻塞客户端启动。
- `git_application.cpp` 启动日志新增：`SgLink FFI bridge: <version>`。
- `xmake` 目标加入 `apps/desktop/src/sglink/*.cpp`，Linux 链接 `dl`。
- Rust 侧构建（容器内）：

```bash
docker run --rm -v "$PWD:/src" -w /src -e CARGO_HOME=/data/cargo-home IMAGE bash -c \
  'export PATH=/opt/cargo/bin:$PATH; cargo build --release -p sglink-ffi'
# 产物：target/release/libsglink_ffi.so（与 crossdesk 一起放到可执行文件目录）
```

实测日志（sglink-host 容器内运行）：

```
[2026-12-06 01:22:11.611] [crossdesk] [info] [gui_application.cpp:1530] SgLink FFI bridge: 0.2.0
Device ID: 621359144  Status: Online
```

> 说明：当前只验证了"加载 + 版本调用"链路；下一步把设备身份/授权/剪贴板/文件通道真正切到该 FFI（会话建立处），逐步替换 CrossDesk 自研实现。


## 8. Rust 托管设备身份接入客户端（2026-12-06）

在"只加载 FFI"的基础上，客户端启动时已把**设备身份交给 Rust 核心**：

- FFI 新增：`sglink_device_from_seed` / `sglink_device_seed` / `sglink_device_sign` / `sglink_ticket_issue`（宿主签名限时票据，CBOR 输出）。
- C++ 桥新增：`EnsureIdentity(seed_path)` / `LocalDeviceId()` / `SignHex()`。
  - 首次运行：Rust 生成 Ed25519 身份，C++ 只把 32 字节种子写入 `~/.cache/SgLink/sglink_identity.seed`（权限 `0600`）；
  - 后续运行：从种子恢复身份，设备 ID 稳定。
- 启动日志实测：

```
[2026-12-06 01:39:17.270] [crossdesk] [info] [gui_application.cpp:1530] SgLink FFI bridge: 0.2.0
[2026-12-06 01:39:17.270] [crossdesk] [info] [gui_application.cpp:1535] SgLink identity: 1652fb9bb3a7324b9a9d5e6007d2866a
```

- 种子文件：`~/.cache/SgLink/sglink_identity.seed`（32 字节，`-rw-------`）。
- 同时验证：主机在线（设备 621359144），Web 客户端仍可连接（`active_connection_count=1`，1280x800@30fps）。

> 与 CrossDesk 自有的设备身份（`identity.json`/`secure_cache`）目前并存；下一步把会话授权与可信设备校验切到 Rust 身份，再逐步下线旧身份。

### 后续安全增强

1. 种子迁移到 OS 安全存储（Windows DPAPI/CNG、macOS Keychain、Linux Secret Service、Android Keystore、鸿蒙 Asset Store），文件仅作为兜底。
2. 票据签发接入 UI（生成邀请码/二维码，展示 TTL 与 Scope）。
3. 身份变更/重置流程（换钥、撤销配对、审计）。


## 9. 互联通道接入 + 构建部署流水线（2026-12-06）

- FFI 新增互联事件 ABI：clipboard（UTF-8 文本）、file offer（名称/大小/BLAKE3）、notification（应用/标题/正文/时间）的 CBOR 编解码。
- C++ 桥新增 `ClipboardEncode/ClipboardDecode/InterconnectSelfTest`；启动时做剪贴板与文件卡片两类事件的编码→解码自检并记录：
  `SgLink interconnect: ok`。
- 身份跨重启稳定：两次启动日志中 `SgLink identity` 均为 `1652fb9bb3a7324b9a9d5e6007d2866a`。
- 新增可重复流水线脚本：
  - `scripts/build-and-deploy-linux.sh`：构建 Rust FFI → 构建 Linux 客户端 → 部署到 `sglink-host` → 重启并回显 FFI/identity/interconnect 日志；
  - `scripts/e2e/host-run.sh`：容器内启动 Xvfb 主机（含 Slint 库路径探测、无头控制台 FIFO）。


## 10. M1 栈端到端回环验证（2026-12-06）

新增集成测试 `packages/core/sglink-session/tests/loopback.rs`，用内存传输把两个 `Session` 对接，覆盖完整链路：

1. 双向 `HELLO`（设备公钥、能力集）→ 版本协商 → `Handshaking`
2. 宿主用 `TicketSigner` 签发 **只读票据**（Scope::VIEW_ONLY，TTL 600s）
3. 控制器 `send_ticket` + `finish_auth` 进入 `Active`；宿主 `accept_ticket` 验签成功并拿到 `SessionGrant`
4. 双向多路复用帧：宿主发 `Screen`，控制器发 `Input`，均正确路由
5. 反向用例：过期票据被拒（`SessionError::Protocol`），宿主停留在 `Handshaking`，不误激活

```
test ticket_authenticated_session_exchanges_frames ... ok
test expired_ticket_is_rejected_over_the_wire ... ok
```

`cargo test --workspace`：**13 个测试套件全绿**。


## 11. 设备信任密钥与 Rust 身份合流（2026-12-06，部分验证）

- `TrustedDevices`（CrossDesk 的可信设备 Ed25519 密钥）在**首次初始化**时优先采用 Rust 核心托管的种子：
  `EnsureDefaultIdentity()` 加载/创建 Rust 身份，`LocalSeed()` 取出 32 字节种子后直接构造 EVP Ed25519 私钥。
  既有安装（已有 `identity.json`）保持原密钥不动，避免让已配对设备与服务端绑定失效。
- 桥新增 `LocalSeed/LocalPublicKeyHex/EnsureDefaultIdentity`，启动日志新增 `SgLink public key: <hex>`。
- 重要发现（运维注意）：`~/.config/SgLink/trusted-devices/identity.json` 与**服务端登录凭据绑定**。
  在已注册设备上删除/替换该文件会导致服务端拒绝登录（WS 1008 / 重连循环）；
  本次实测中恢复该文件并重启后立即恢复在线。**不要**在已配对设备上手工删除它；换钥需走重新注册流程。
- **新装路径已验证**（独立容器 `sglink-test`，全新 HOME，无旧 identity.json）：
  - 首次启动日志：`SgLink identity: 94ab008b5f24546063a68858f23aa226`、
    `SgLink public key: cde7171e223f3df3db95d0e1e1a2b2571e3f99c483b5cd7e00e4ad57df02f7ad`
  - 生成的 `identity.json`：`trust_private_key = c6b129640f578c5b06cf38782e76a411b70abd9d84118bb740a1e75d21162e27`
  - 用该种子离线派生公钥 = `cde7171e...f7ad`，与 Rust 日志公钥**完全一致** → 可信设备密钥确实来自 Rust 种子。
  - 该测试实例注册为新设备 `964051121` 并在线；验证后已停止容器，避免污染设备列表。
- 运维结论：既有安装（已注册设备）不要替换 `identity.json`；新装/重装自动由 Rust 身份接管。


## 12. `sglink` 命令行工具（2026-12-06）

新增 crate `sglink-cli`（bin `sglink`），用于本机设备身份与邀请票据的离线管理：

```bash
cargo run -p sglink-cli -- identity ./host.seed        # 生成/读取身份，打印 device_id 与公钥
cargo run -p sglink-cli -- issue ./host.seed <peer-id-hex> view,control 600 "临时协助"  # 输出 ticket.cbor
cargo run -p sglink-cli -- verify <host-pubkey-hex> <peer-id-hex> ticket.cbor           # 验签并打印 scope
```

实测（2026-12-06）：

```
device_id: a361dc13c333da86ea78fd84486a0650
public_key: 897c361079d569ac1a4d4e36b211c14c3fcc23b1166f7c5fa829b7643c8cc702
issued: 55b02be77ec0feac3613aceeb5fa3088
scope: view,control
verified: scope=view,control peer=9083c2827143a43c49f498448d89b0a7
（错误受众）error: ticket error: ticket audience mismatch（退出码 1）
```

用途：手动签发/校验邀请票据、给移动端/服务端联调提供固定身份、排障时确认票据语义。


## 13. Rust 控制面服务 `sglink-control`（2026-12-06）

新增 crate `sglink-control`（lib + bin），实现 M1 服务端对接的第一版"控制面"：

- **设备注册**：`POST /v1/devices`，要求 `device_id` 必须由 `public_key` 派生（Ed25519），不匹配返回 400。
- **票据记录**：`POST /v1/tickets`，接收宿端签名的 CBOR 票据（base64），用已注册宿主公钥**服务端验签**，记录 ticket_id/peer/scope/expiry/signature；重复提交 409。
- **撤销**：`POST /v1/tickets/{id}/revoke`、`POST /v1/devices/{id}/revoke`（撤销设备同时撤销其票据）。
- **审计**：`GET /v1/audit?limit=N`，注册/票据/撤销事件按时间倒序，内存上限 4096 条。
- **持久化**：JSON 快照原子写入（`.tmp` + rename），启动自动加载。
- 健康检查：`GET /health`。

实测（2026-12-06，`127.0.0.1:9191`）：

```
GET  /health                       -> {"service":"sglink-control","status":"ok"}
POST /v1/devices                   -> 201 {device_id:239d8f90..., kind:host}
POST /v1/devices (id 不匹配)        -> 400 {error:"device id does not match public key"}
POST /v1/tickets (CLI 签发 view,control) -> 201 {scope:"view,control", revoked:false}
POST /v1/tickets/{id}/revoke       -> {"revoked": a6f51f93...}
POST /v1/devices/{id}/revoke       -> {"revoked": 239d8f90...}
GET  /v1/audit                     -> register/ticket/revoke_ticket/revoke_device 事件齐全
```

启动方式：

```bash
SGLINK_CONTROL_ADDR=127.0.0.1:9191 SGLINK_CONTROL_DATA=./sglink-control.json \
  cargo run -p sglink-control
```

下一步：把客户端/CLI 与控制面接通（设备心跳、票据上报与撤销下发、会话审计上报）。


## 14. 移动端/鸿蒙绑定骨架（2026-12-06）

`bindings/` 目录已建立 Android 与 HarmonyOS 的绑定骨架（统一调用 `packages/platform/sglink-ffi/include/sglink.h`）：

| 端 | 文件 | 说明 |
|---|---|---|
| Android | `bindings/android/jni/sglink_jni.cpp` | JNI 桥：version/createDevice/deviceFromSeed/deviceSeed/sign，内部持有 `SglinkDevice*` |
| Android | `bindings/android/kotlin/com/sglink/ffi/SgLinkFfi.kt` | Kotlin 封装（`System.loadLibrary("sglink_jni")`） |
| Android | `bindings/android/CMakeLists.txt` | NDK 构建：链接 `libs/<abi>/libsglink_ffi.a` |
| 鸿蒙 | `bindings/harmony/src/napi_shim.cpp` | NAPI 模块：getVersion/createDevice（句柄生命周期待接入） |
| 鸿蒙 | `bindings/harmony/index.d.ts` / `oh-package.json5` / `CMakeLists.txt` | ArkTS 类型声明与 native 构建骨架 |

构建顺序：先 `cargo build --release -p sglink-ffi --target <android/ohos target>` 产出静态库，再用 NDK/OH SDK 编译桥接层。
**状态说明**：本机未安装 Android NDK 与 HarmonyOS SDK，绑定代码为骨架、未在本机编译；桌面端已用同一 C ABI 实测可用（见第 7–9 节），保证接口一致性。


### 13.1 CLI 接入控制面（2026-12-06 实测）

`sglink` 新增控制面客户端子命令，打通"CLI → 控制面"的完整链路：

```bash
sglink register      http://127.0.0.1:9191 ./host.seed demo-pc
sglink submit-ticket http://127.0.0.1:9191 ticket.cbor
sglink audit         http://127.0.0.1:9191 10
sglink revoke-ticket http://127.0.0.1:9191 <ticket-id>
```

实测输出：

```
registered: {"device_id":"85f29fc3...","public_key":"58bb67fa...","kind":"both","revoked":false}
issued:     937673de30dd844452e2a87f054ddd15 (view,control, TTL 600s)
recorded:   {"scope":"view,control","signature":"39ff2783...","revoked":false}
audit:      ticket + register 事件（倒序）
revoked:    {"revoked":"937673de30dd844452e2a87f054ddd15"}
```


## 15. 客户端接入控制面：注册 + 心跳（2026-12-06）

- 新增 `client/apps/desktop/src/sglink/control_plane.{h,cpp}`：启动时若设置 `SGLINK_CONTROL_URL`，
  用 Rust 托管身份（device_id + 公钥）向控制面 `POST /v1/devices` 注册，并每
  `SGLINK_HEARTBEAT_SECONDS`（默认 30s）重新注册作为心跳；失败只记日志、不阻塞 UI。
- 控制面增强：`DeviceRecord.last_seen_at`、重复注册视为心跳（upsert），新增 `GET /v1/devices/online`
  （120s 窗口内在线且未撤销）；审计新增 `heartbeat` 事件。
- 构建：`crossdesk` 目标加入 `cpp-httplib`/`nlohmann_json`/`openssl3`；`main.cpp` 在 GUI 启动前拉起后台上报线程。

实测（控制面 `0.0.0.0:9191`，客户端 `SGLINK_CONTROL_URL=http://host.docker.internal:9191`）：

```
客户端日志: SgLink control plane: registered 1652fb9bb3a7324b9a9d5e6007d2866a (232 bytes)
GET /v1/devices         -> device_id=1652fb9b..., public_key=5d827bb0..., online=true(last_seen_at 刷新)
GET /v1/devices/online  -> 1 台（last_seen_at 由 1796558001 -> 1796558092，心跳生效）
GET /v1/audit           -> heartbeat, heartbeat, heartbeat, register
信令服务 /stats         -> 设备 621359144 在线（原有远控链路不受影响）
```

启动带控制面注册的主机（测试用）：

```bash
docker exec -d -e SGLINK_CONTROL_URL=http://host.docker.internal:9191 \
  sglink-host bash /tmp/run-host-repo.sh
```


### 15.1 票据状态查询（撤销校验）（2026-12-06）

- 控制面新增：`GET /v1/tickets`（列表）、`GET /v1/tickets/{id}`（状态，供宿端在接受票据前做撤销校验）。
- CLI 新增：`sglink ticket-status <control-url> <ticket-id>`。
- 实测：提交 view 票据 → `revoked:false`；撤销后同接口返回 `revoked:true`（同一签名/过期时间不变）。


## 16. 宿端票据授权：console 命令 + 撤销校验（2026-12-06）

宿端现在可以直接用 Rust 核心签发/验证邀请票据（headless console 命令）：

```
ticket-issue <peer-id-hex> <scope> <ttl-seconds> [label]
ticket-verify <ticket-file> <peer-id-hex>
```

- `ticket-issue`：调用 FFI `sglink_ticket_issue`（宿主 Ed25519 签名，CBOR），输出 ticket id 与 `/tmp/sglink-ticket-<id>.cbor`
- `ticket-verify`：调用 FFI `sglink_ticket_verify` 验签/受众/过期；若设置了 `SGLINK_CONTROL_URL`，
  再向控制面 `GET /v1/tickets/{id}` 查询撤销状态（REVOKED 则拒绝）
- `scope`：`view,control,files,clipboard,audio` 逗号组合或 `full`

实测（host 运行于 sglink-host，控制面 127.0.0.1:9191）：

```
ticket issued: da41f6128b3c2b6856fcd25a491db511  (scope_bits=3, ttl=600)
ticket VERIFY FAILED   (peer 全零 -> 受众不符，正确拒绝)
ticket VALID: da41f612... scope_bits=3 expires=1796560184 (revocation unchecked)
控制面记录: scope="view,control" host=1652fb9b... signature=1e946493...
ticket VALID: da41f612... (revocation checked)      # 控制面可达时自动撤销校验
revoke-ticket -> revoked
ticket REVOKED: da41f6128b3c2b6856fcd25a491db511    # 撤销后宿端拒绝
```

至此宿端"接受前验签 + 撤销校验"的授权链路已由 Rust 核心承担；下一步把它接到真实会话建立入口（控制端 JOIN 时携带票据 proof）。


## 17. Android 绑定实编验证（2026-12-06）

- 安装 Android NDK r26d（`/tmp/ndk-dl/android-ndk-r26d`）+ rustup target `aarch64-linux-android`。
- `cargo build --release -p sglink-ffi --target aarch64-linux-android` → `libsglink_ffi.a`（32MB，纯 Rust 无 C 依赖）。
- NDK clang++ 编译 JNI 桥并链接静态库：

```
libsglink_jni.so: ELF 64-bit LSB shared object, ARM aarch64, 8.9MB
导出符号: Java_com_sglink_ffi_SgLinkFfi_{version,createDevice,deviceFromSeed,deviceSeed,sign}
```

- 新增可复现脚本 `bindings/android/build.sh`（`ANDROID_NDK_HOME` + `ABIS` 环境变量）。
- 鸿蒙：rustup `aarch64-unknown-linux-ohos` target 可安装，但本机无 OHOS SDK，`blake3` C 步骤需要 ohos clang/sysroot；留待 DevEco 环境验证。


## 18. NAPI 绑定实编与 Node 验证（2026-12-06）

- 新增 crate `sglink-napi`（cdylib，napi 3 / napi-derive 3），Rust 直出 ArkTS 可调用的 NAPI 模块：
  `getVersion`、`createDevice`、`deviceFromSeed`、`sign`、`issueTicket`。
- 构建：`cargo build -p sglink-napi` → `libsglink_napi.dylib`（3.8MB）。
- 冒烟测试（macOS Node 22，`bindings/harmony/test-napi.js`）：

```
version: 0.1.0
host: 54f8475997bb73d8763d7f2bc9153ba6 seed bytes: 32
ticket: 487e580c1a236af477165bf807a5df14 cbor b64 len: 524
NAPI smoke test: ok
```

- 鸿蒙侧：同一 crate 用 `--target aarch64-unknown-linux-ohos` 交叉编译，需 DevEco/OHOS SDK sysroot（本机未安装，待补）。


## 19. 会话审计上报（真实远控事件 → 控制面）（2026-12-06）

- 控制面新增 `POST /v1/audit`（`{kind, subject, detail}`），与 `GET /v1/audit` 配对，供客户端上报会话事件。
- 客户端 `control_plane.cpp` 新增 `ReportSessionAudit()`；在 `PeerEventHandler::DispatchConnectionStatus` 中：
  - 连接建立（`MiniRtcConnectionConnected`）→ `session_start`
  - 断开/失败/关闭 → `session_end`
- 实测（Web 客户端连入设备 621359144）：

```
控制面 /v1/audit:
  ('session_start', 'web-98622768', 'controller connected')
  ('heartbeat', '1652fb9bb3a7', 'registration refreshed')  ×N
信令 /stats: device=1, active_connection_count=1
```

至此"设备注册/心跳/在线 + 票据签发/验签/撤销 + 会话审计"的设备侧与控制面链路均已打通。


## 20. 全量验证脚本与 CI 门禁（2026-12-06）

新增 `scripts/verify-all.sh`，一条命令跑完 M1 门禁：

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`（本轮清理了 51 条告警：FFI 安全文档/私有接口/loop 索引等）
3. `cargo test --workspace`（20 个测试套件）
4. 控制面冒烟：启动 `sglink-control` → `/health` → `POST /v1/audit` → `GET /v1/audit` 校验
5. NAPI 构建 + Node 冒烟（`bindings/harmony/test-napi.js`）

实测输出结尾：

```
control plane smoke: ok
version: 0.1.0
ticket: a8f25d507a13f71279758c54b78fe730 cbor b64 len: 532
NAPI smoke test: ok
ALL CHECKS PASSED
```

同时新增 Gitee Go 配置 `.workflow/sglink-ci.yml`（fmt + clippy -D warnings + test）。


## 21. 撤销下发（revocation downlink）与客户端缓存（2026-12-07）

- 控制面：`TicketRecord`/`DeviceRecord` 增加 `revoked_at`；新增 `GET /v1/revocations?since=<ts>`，
  返回 `{now, tickets:[(id,ts)], devices:[(id,ts)]}`（新增测试 `revocations_are_listed_with_timestamps`）。
- 客户端：`control_plane.cpp` 后台按 `SGLINK_REVOCATION_SECONDS`（默认 15s）拉取撤销列表并缓存；
  headless console 的 `ticket-verify` 优先使用缓存，输出后缀区分：
  - `(revocation cache)`：缓存已就绪（正常路径，无需每次 HTTP）
  - `(revocation checked)`：缓存未就绪时回落实时查询
  - `(revocation unchecked)`：未配置控制面
- 目的：宿端接受票据前的撤销校验不依赖阻塞式 HTTP，可在离线/弱网下用最近快照判定。


## 22. 邀请票据透传：控制端 → 服务端 → 宿主（2026-12-07）

第一步（透传链路）已完成：

- **服务端**：`join_transmission` 接受可选 `ticket`（base64 CBOR，≤8192 字节），
  校验为字符串后**原样转发**给宿主消息（`message["ticket"]`），并记录
  `Forwarding join with invite ticket to host, size=<n>`。服务端不解释票据。
- **Web 控制端**：连接表单新增"邀请票据（可选）"输入；`sendJoinRequest()` 在非空时携带 `ticket`。
- **C++ 服务端测试**：`services/server/tests/signal_negotiation_test.cpp` 新增在线宿主用例，
  断言转发消息 `status=success` 且 `ticket` 原样保留、`user_id` 正确（test_rc=0）。

实测（Web 客户端连接 621359144）：

```
服务端日志: Forwarding join with invite ticket to host, size=528
信令 /stats: online_device=1, active_connection_count=1
```

第二步（宿主侧强制）待做：minirtc 增加 join 准入回调 → 宿主用 Rust FFI 验签 +
控制面撤销缓存校验，不通过则拒绝建立会话；通过后把 Scope 写入会话审计。


## 23. 宿主侧票据准入（JOIN proof 强制）（2026-12-07）

第二步（宿主侧强制）完成：

- **FFI** 新增 `sglink_ticket_verify_bearer`：以票据自身 `peer` 字段为受众（bearer 票据模型），
  校验宿主签名、有效期，输出 scope 位掩码/过期时间/ticket id/peer id（FFI 10 个测试通过）。
- **C++ 桥** 新增 `VerifyTicketBearer` 与 `DecodeBase64`。
- **宿主准入**：`PeerEventHandler::OnSignalExchange` 拦截 `user_join_transmission(status=success)`：
  - `SGLINK_REQUIRE_TICKET=1` 且无票据 → 拒绝
  - 票据解码/验签失败 → 拒绝
  - 撤销缓存命中 → 拒绝
  - 通过 → 记录 `ticket_accepted` 审计并放行
  拒绝时向服务端回 `disconnect_peer`，控制端因此断开而不是建立会话。

实测（Web 控制端，host 带 `SGLINK_REQUIRE_TICKET=1`）：

```
无票据        → SgLink admission: ticket required but missing for web-806801295   (active_connection=0)
他人签发票据  → SgLink admission: invalid ticket for web-377715841               (active_connection=0)
宿主签发票据  → SgLink admission: ticket e3afc1a4... accepted (scope_bits=3)     (active_connection=1)
控制面审计    → ticket_accepted(web-792849006) + session_start(web-792849006)
```


## 24. 票据 Scope 到输入权限的强制执行（2026-12-07）

- 准入通过后把票据 scope 位写入 `GuiRuntime`（`SetControllerSgLinkScope`），
  `IsAuthorizedController` 对没有 control 位（bit1）的控制器直接拒绝：
  键盘/鼠标注入、文件传输、剪贴板、自动化等需要授权的通道全部屏蔽，**只保留画面观看**。
- 日志：`SgLink admission: view-only ticket, input disabled for <controller>`。

实测（Web + 宿主 `SGLINK_REQUIRE_TICKET=1`）：

```
view-only 票据 -> admission accepted (scope_bits=1) + view-only ticket, input disabled
               -> active_connection=1, 主机 Web video 1280x800@30fps（画面可看、输入被屏蔽）
过期票据       -> invalid ticket（过期被拒，active=0）
全权票据       -> scope_bits=3（此前已验证）
```


## 25. 准入的撤销校验改为 fail-closed（2026-12-07）

- 配置了 `SGLINK_CONTROL_URL` 时，未就绪撤销缓存 → 实时查询 `GET /v1/tickets/{id}`：
  - 已撤销 → 拒绝（`revoked ticket`）
  - 查询失败/控制面不可达 → **拒绝**（`revocation state unavailable`），不再"盲放行"
- 缓存就绪后走本地缓存（无阻塞 HTTP）。

实测（同一条 view-only 票据）：

```
控制面停止 -> SgLink admission: revocation state unavailable, rejecting ticket a2712d80... (active=0)
控制面恢复 -> SgLink admission: ticket a2712d80... accepted (scope_bits=1) + view-only input disabled (active=1)
```


## 26. 控制面内置管理台（2026-12-07）

- `sglink-control` 新增 `GET /`：单页管理台（内嵌 HTML，无外部资源），显示：
  设备总数/在线数/票据数、设备列表（可撤销）、票据列表（可撤销，显示 scope/过期/状态）、
  最近 20 条审计（register/heartbeat/ticket/session_start/…），每 15s 自动刷新。
- 可直接在浏览器打开 `http://<control-host>:9191/` 使用；接口与 CLI 完全一致。
- 实测：页面正常渲染设备与审计数据（见截图证据）；撤销按钮走 `POST /v1/{devices,tickets}/{id}/revoke`。


## 27. 细粒度能力位（文件/剪贴板）（2026-12-07）

在 ticket scope 基础上增加按能力位的门控：

- `GuiRuntime::SgLinkAllows(remote_id, bit)`：无该位则拒绝；未记录 scope（旧连接/无票）保持全权（兼容）。
- 位定义：bit0 view、bit1 control、bit2 files、bit3 clipboard、bit4 audio。
- 已接入门控：
  - 文件传输入口（`OpenBrowser`/`BrowserConnected`/发送回调）检查 bit2
  - 剪贴板远端读写（`WebSessionActive` 与 Data 处理）检查 bit3
- 回归：view-only 票据连接仍正常（active=1，输入被屏蔽）；两设备同时在线。


## 28. 控制面 HTTP 层集成测试（2026-12-07）

新增 `packages/domain/sglink-control/tests/http.rs`（tower oneshot，不启端口）：

- `/health` 200 且返回 service 名
- `POST /v1/devices` 201，设备 id 由公钥派生；错误 id → 400
- `GET /v1/devices`、`GET /v1/devices/online` 数据一致
- `POST/GET /v1/audit` 往返
- 未知票据 `GET /v1/tickets/{id}` → 404

`cargo test -p sglink-control`：逻辑 6 + HTTP 3 全过；`verify-all` 全绿。


## 29. 鸿蒙 OHOS 交叉编译验证（2026-12-07）

- SDK：OpenHarmony **7.0-Release** 公开包（`repo.huaweicloud.com/harmonyos/os/7.0-Release/ohos-sdk-mac-public.tar.gz`，
  1.35 GB，sha256 `391d76cb...` 校验通过；解开后 native 包 26.0.0.38）。
- 工具链：`native/native/llvm/bin/aarch64-unknown-linux-ohos-clang` + SDK sysroot。
- 产物（`target/aarch64-unknown-linux-ohos/release/`）：

```
libsglink_ffi.so   1.2 MB  ELF64 AArch64 DYN（Rust 核心 C ABI）
libsglink_napi.so  1.1 MB  ELF64 AArch64 DYN，导出 napi_register_module_v1（ArkTS NAPI）
libsglink_ffi.a    32 MB  静态库（供 C++/JNI 链接）
```

- 复现脚本：`bindings/harmony/build.sh`（`OHOS_SDK_NATIVE` 指向 SDK native 目录）。
- 至此三端绑定均有真实产物：Android JNI（NDK r26d）、鸿蒙 NAPI（OHOS 7.0-Release）、桌面 FFI（Linux）。
