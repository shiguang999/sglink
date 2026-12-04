# 架构决策记录（ADR）

本目录记录影响深远的技术决策。格式：背景 → 决策 → 后果。

| 编号 | 决策 | 状态 |
|---|---|---|
| [0001](#adr-0001全栈-typescript-而非-rust) | 全栈 TypeScript 而非 Rust | 已采纳 |
| [0002](#adr-0002webcodecs--canvas-而非-webrtc-原生绑定) | WebCodecs/Canvas 而非 WebRTC 原生绑定 | 已采纳 |
| [0003](#adr-0003自研零知识中继-而非-turn) | 自研零知识中继而非 TURN | 已采纳 |
| [0004](#adr-0004cbor-信封-而非-protobuf) | CBOR 信封而非 protobuf | 已采纳 |
| [0005](#adr-0005xcrypto20-poly1305-而非-aes-gcm) | XChaCha20-Poly1305 而非 AES-GCM | 已采纳 |
| [0006](#adr-0006单-WebSocket-多路复用-而非多连接) | 单 WebSocket 多路复用而非多连接 | 已采纳 |
| [0007](#adr-0007c-助手做输入注入) | C# 助手做输入注入 | 已采纳 |

---

## ADR 0001：全栈 TypeScript 而非 Rust

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

参考项目 nectarlink 与 RustDesk 都用 Rust，性能与系统集成更好。但本机实测：

- 无 `rustc`/`cargo`；
- 无 MSVC、无 Windows SDK（Rust 在 Windows 上链接需要 MSVC 或 MinGW）；
- 无管理员权限（无法安装工具链到系统目录）。

硬上 Rust 会卡在第一步，且无法验证任何功能。

### 决策

全栈 TypeScript（Node 24 + Electron + 浏览器），编解码交给 ffmpeg 与 Chromium。

### 后果

**正面**：
- 立刻可编译、可测试、可运行（当前已有 150 项测试通过）；
- 协议层与浏览器同构，控制端免安装；
- 零原生编译依赖，CI 简单。

**负面**：
- CPU 密集任务（高帧率编解码、大量并发）性能不如 Rust；
- 无法直接复用 RustDesk/nectarlink 代码，只能参考设计；
- 内存占用高于 Rust 实现。

**缓解**：把性能敏感的部分外包给 ffmpeg（C，自带硬件编码）与 Chromium（C++，自带硬解），Node 只做字节转发与协议处理。

**重新评估条件**：若需要 4K60 或单机 >10 路并发，应重新考虑 Rust 内核。

---

## ADR 0002：WebCodecs/Canvas 而非 WebRTC 原生绑定

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

远程桌面的标准方案是 WebRTC（自带 NAT 穿透、拥塞控制、FEC、硬解）。但：

- `wrtc` 已 6 年未更新，仅支持到 Node 14；
- `node-datachannel` 有预编译包，但在 Electron 主进程使用需处理 ABI；
- Electron renderer 内建 WebRTC，但用它意味着把会话内核搬进 renderer，与"主进程持有 Agent"的架构冲突。

### 决策

M1 用"ffmpeg 采集 → MJPEG/H.264 → 自定义流块 → Canvas/WebCodecs 渲染"。
M2 评估在 renderer 内用 WebRTC 只做媒体传输，控制面仍走自定义协议。

### 后果

**正面**：
- 无原生模块，零编译依赖；
- 采集在主进程（ffmpeg），渲染在 renderer（Chromium），职责清晰；
- 协议完全可控，便于加端到端加密（WebRTC 的 DTLS 只到端点，但 SRTP 密钥由 DTLS 协商，中继仍不可见；不过要在其上再加一层应用层加密反而冗余）。

**负面**：
- 需要自己实现拥塞控制与丢包恢复（M2 的主要工作量）；
- 没有 WebRTC 的 FEC/NACK，弱网表现需要自己调；
- 浏览器兼容性依赖 WebCodecs 支持度（Chrome 94+，Safari 16.4+）。

**缓解**：M1 用 MJPEG 保证"一定能看见"；M2 加 H.264 + 自适应码率；若弱网表现不足，再引入 WebRTC 媒体轨。

---

## ADR 0003：自研零知识中继而非 TURN

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

跨网必须有中继（PRD FR-2.4/2.5）。标准方案是 TURN（coturn），但：

- TURN 是 UDP 转发，需要解析 STUN 头，且依赖外部进程；
- TURN 的认证模型（长期凭证/短期凭证）与"无账号"定位不符；
- 本产品的"端到端加密"承诺要求中继**在代码层面无法接触明文**，而 TURN 的转发逻辑不透明。

### 决策

自研 WebSocket 中继：服务端按 `room` 把一端的二进制消息原样转给另一端，不解析内容。

### 后果

**正面**：
- 零知识是结构性保证（中继连接与信令连接代码隔离）；
- 部署简单（一个 Node 进程，一个端口）；
- 房间授权模型直接对应"一次性配对/授权"语义。

**负面**：
- 基于 TCP，弱网下 head-of-line blocking；
- 没有 UDP 的低延迟优势（M2 打洞成功时绕过中继）；
- 需要自己做带宽限流（当前未实现）。

**缓解**：M2 实现 UDP 打洞，直连成功时不走中继；中继只作兜底。

---

## ADR 0004：CBOR 信封而非 protobuf

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

RustDesk 用 protobuf。protobuf 的优点：schema 强约束、跨语言代码生成、体积小。缺点：需要 `.proto` 编译步骤（`protoc`），TypeScript 侧需要 `protobufjs` 或 `ts-proto`。

### 决策

用 CBOR（`cbor-x`）+ 手写 TypeScript 接口。

### 后果

**正面**：
- 无编译步骤，改字段立即生效；
- CBOR 原生支持二进制（`Uint8Array`），不需要 base64；
- 未知字段忽略是天然行为，前后兼容容易；
- 体积接近 MessagePack，远小于 JSON。

**负面**：
- 没有 schema 强约束，字段错误只能在运行时发现（靠单元测试覆盖）；
- 跨语言实现需要找 CBOR 库（成熟度尚可）；
- 消息定义分散在 TS interface 里，没有单一权威 schema 文件。

**缓解**：`messages.ts` 集中定义所有消息体，测试覆盖往返；未来若需要代码生成，可从 TS 类型导出 JSON Schema。

---

## ADR 0005：XChaCha20-Poly1305 而非 AES-GCM

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

两者都是 AEAD。AES-GCM 有硬件加速（AES-NI），通常更快；XChaCha20 在无 AES 加速的环境更快，且 nonce 空间更大（192 bit vs 96 bit）。

### 决策

XChaCha20-Poly1305（`@noble/ciphers`）。

### 后果

**正面**：
- 24 字节 nonce，可以用"16 字节零 + 8 字节计数器"，不必担心计数器耗尽；
- 纯 JS 实现（noble），Node 与浏览器同构，无 WebCrypto 的异步 API 负担；
- 常量时间实现，无时序侧信道。

**负面**：
- 比 AES-NI 慢（实测约 2–3 倍）；
- 非 WebCrypto 标准算法，不能直接用浏览器原生加速。

**缓解**：加密不是瓶颈（瓶颈是编码与网络）。1 MiB 帧的加解密在测试中耗时 <10ms。若未来成为瓶颈，可换 AES-GCM 并保留算法标识以便协商。

---

## ADR 0006：单 WebSocket 多路复用而非多连接

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

媒体流、控制消息、文件传输是否各用一条连接？

### 决策

单连接 + 1 字节类型前缀 + streamId 多路复用（见 `PROTOCOL.md` §4）。

### 后果

**正面**：
- 中继按连接限流，单连接成本低；
- 路径切换只需处理一处；
- 加密握手只做一次。

**负面**：
- TCP head-of-line blocking：大文件块会延迟控制消息；
- 需要自己做流控（当前靠 `sendStream` 返回 `false` 让上层降码率）。

**缓解**：控制消息走信封（小、优先写），媒体走流块（大、可丢）；`sendStream` 在背压时返回 `false`。

---

## ADR 0007：C# 助手做输入注入

**状态**：已采纳 ｜ **日期**：2026-12-04

### 背景

Windows 输入注入需要 `SendInput`。Node 调用方式：

1. 原生 N-API 模块 —— 需要 MSVC；
2. `koffi` FFI —— 预编译，但结构体对齐易错；
3. C# 助手 —— 需要 .NET 编译器。

实测本机有 `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe`，Windows 自带。

### 决策

写一个 C# 单文件程序，常驻进程，通过 stdin/stdout 收 JSON 指令。

### 后果

**正面**：
- 零额外依赖（`csc.exe` 系统自带）；
- C# 的 `SendInput` 互操作代码比 FFI 清晰，类型安全；
- 进程常驻，无启动开销。

**负面**：
- 多一个进程要管理（生命周期、崩溃重启）；
- IPC 增加一点延迟（实测 <1ms）；
- 需要随应用分发 exe。

**缓解**：助手崩溃时自动重启；IPC 用长度前缀 JSON，简单可靠。

---

## 参考

- `docs/PLAN.md` —— 分批计划
- `docs/ARCHITECTURE.md` —— 架构总览
- `docs/PROTOCOL.md` —— 协议规范
- `docs/SECURITY.md` —— 安全模型
