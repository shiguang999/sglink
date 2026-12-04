# SgLink 协议规范

> 版本：v0（协议号 `PROTOCOL_VERSION = 1`）
> 状态：已实现并通过 150 项测试
> 对应源码：`packages/protocol/src/`、`packages/session/src/`、`packages/server/src/`

本文描述 SgLink 的线上协议。目标是**让另一个实现者只读本文就能与现有实现互通**，因此每个字段、每个字节的位置都写清楚，并标注对应源码位置。

---

## 1. 分层

```
┌───────────────────────────────────────────────┐
│ 应用层   remote / files / clipboard / notify  │  packages/agent
├───────────────────────────────────────────────┤
│ 会话层   多路复用 · 请求响应 · 心跳 · 质量      │  packages/session
├───────────────────────────────────────────────┤
│ 加密层   X25519 → HKDF → XChaCha20-Poly1305   │  packages/protocol/crypto.ts
├───────────────────────────────────────────────┤
│ 分帧层   LEB128 长度前缀                       │  packages/protocol/frame.ts
├───────────────────────────────────────────────┤
│ 传输层   WebSocket（局域网 / 直连 / 中继）      │  packages/transport
└───────────────────────────────────────────────┘
```

每层只依赖下一层。**加密层在会话层之下**：会话层看到的是明文帧，加密对它透明。

---

## 2. 分帧层

源码：`packages/protocol/src/frame.ts`

### 2.1 格式

```
┌──────────────────────┬─────────────────────┐
│ 长度前缀（LEB128）    │ 负载（N 字节）       │
└──────────────────────┴─────────────────────┘
```

- 长度前缀为**无符号 LEB128**，最多 4 字节（可编码至 2²⁸−1）。
- 前缀描述的是**负载长度**，不含前缀自身。

### 2.2 上限

| 通道 | 上限 | 常量 |
|---|---|---|
| 控制面 / RPC | 1 MiB | `MAX_FRAME_LEN` |
| 媒体面（视频/音频/文件块） | 8 MiB | `MAX_MEDIA_FRAME_LEN` |

超限必须断开连接，不得截断后继续。

### 2.3 规范化要求

**长度前缀必须是规范 LEB128**：多字节编码的末字节不得为 `0x00`。

例如长度 0 只能编码为 `0x00`，不能是 `0x80 0x00`。

实现必须拒绝非规范编码。原因：同一长度有多种字节表示会让不同实现的解析产生分歧，是协议指纹与攻击面。测试见 `frame.test.ts` → 「拒绝非规范（补零）长度前缀」。

### 2.4 流式解码

`FrameDecoder` 接受任意切分的字节块，产出完整帧。要求：

- 数据不足时返回 `null`（不是错误）；
- 交付的帧必须与后续输入隔离（实现内部做复制）；
- 连接关闭时若仍有残留字节，视为**截断错误**（`FrameError{kind:'closed'}`）。

---

## 3. 信封层

源码：`packages/protocol/src/envelope.ts`

### 3.1 格式

CBOR map，键为短字符串：

```cbor
{
  "t": "screen.start",   // 必填，消息类型
  "id": 42,              // 可选，请求号
  "re": 42,              // 可选，应答号（指向被应答的 id）
  "b": { ... }           // 可选，消息体
}
```

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `t` | text | 是 | 消息类型，非空字符串 |
| `id` | integer | 否 | 请求号，单调递增，安全整数 |
| `re` | integer | 否 | 应答号，等于被应答请求的 `id` |
| `b` | any | 否 | 消息体，通常为 map |

### 3.2 编码约束

- 使用 **CBOR**（`cbor-x`），不开启 record/结构化克隆等扩展，保证跨语言互通。
- **未知字段必须忽略**，不得报错——这是前后兼容的基础。
- 缺少 `b` 时按空 map 解码，因此"全可选字段"的消息体可以省略。
- 非 map 负载、缺少 `t`、`t` 非字符串或为空、`id`/`re` 非整数，一律视为协议错误。

### 3.3 错误应答

对端返回错误时，`t = "error"`，体为 `{ code, msg? }`。调用方应把它转换为本地异常，而不是继续解析。

### 3.4 错误码

源码：`packages/protocol/src/errors.ts`

| 码 | 名称 | 含义 |
|---|---|---|
| 1 | `BadRequest` | 请求体不合法 |
| 2 | `Unauthorized` | 未配对或身份验证失败 |
| 3 | `Denied` | 已配对但权限不足 |
| 4 | `NotFound` | 目标不存在/离线 |
| 5 | `Incompatible` | 版本不兼容 |
| 6 | `Busy` | 对端忙（独占会话） |
| 7 | `Internal` | 内部错误 |
| 8 | `Timeout` | 请求超时 |
| 9 | `Cancelled` | 请求被取消 |
| 255 | `Unknown` | 未知/未来错误码 |

**未知错误码必须降级为 `Unknown`**，不得让连接失败。

---

## 4. 会话层线格式

源码：`packages/session/src/wire.ts`

解密后的明文以 1 字节类型开头，实现多路复用：

```
┌──────┬──────────────────────────────────────────────┐
│ kind │ 负载                                          │
├──────┼──────────────────────────────────────────────┤
│ 0x00 │ CBOR 信封（见 §3）                             │
│ 0x01 │ streamId(u32BE) │ flags(1) │ payload          │
└──────┴──────────────────────────────────────────────┘
```

### 4.1 流块

| 偏移 | 长度 | 字段 | 说明 |
|---|---|---|---|
| 0 | 1 | `kind` | `0x01` |
| 1 | 4 | `streamId` | 大端 u32，0..2³²−1 |
| 5 | 1 | `flags` | 见下表 |
| 6 | n | `payload` | 流数据 |

标志位：

| 位 | 名称 | 含义 |
|---|---|---|
| `0x01` | `End` | 该块是流的最后一帧 |
| `0x02` | `Key` | 该块为关键帧（媒体） |

### 4.2 为什么单连接多路复用

不用"每条流一条连接"的原因：

1. 中继按连接计费/限流，多连接成本高；
2. 单连接能天然共享拥塞控制与路径切换（PRD FR-2.2 要求切路径不重建会话）；
3. 加密握手只需做一次。

---

## 5. 握手（密钥协商）

源码：`packages/protocol/src/crypto.ts`

### 5.1 时序

```
发起方 I                                        响应方 R
（已配对，持有 R 的长期公钥）                     （已配对，持有 I 的长期公钥）

ephI = X25519 临时密钥对
sigI = Sign_I("sglink-hs-v0" || ephPubI || idPubI)

           ── hello {ephI, idPubI, sigI} ──────────────►

                                        ① 校验 idPubI == 配对记录中的公钥
                                        ② 验签 sigI
                                        ③ 通过后才生成 ephR
                                        ephR = X25519 临时密钥对
                                        h    = SHA-256(ephPubI || idPubI)
                                        sigR = Sign_R("sglink-hs-v0" || ephPubR || idPubR || h)

           ◄── hello.ok {ephR, idPubR, sigR} ──────────

① 校验 idPubR == 配对记录中的公钥
② 验签 sigR（含 h，绑定整个 hello）
③ 计算共享秘密

Z  = X25519(ephPrivI, ephPubR) = X25519(ephPrivR, ephPubI)
```

### 5.2 签名载荷

| 角色 | 载荷 |
|---|---|
| 发起方 | `"sglink-hs-v0" ‖ ephPub ‖ idPub` |
| 响应方 | `"sglink-hs-v0" ‖ ephPub ‖ idPub ‖ SHA-256(ephPubI ‖ idPubI)` |

响应方额外绑定 `h`，确保应答不能被移植到另一条握手上（防重放到不同会话）。

### 5.3 密钥派生

```
salt = SHA-256(ephPubI ‖ ephPubR)
OKM  = HKDF-SHA256(ikm = Z, salt, info = "sglink-session-v0", len = 64)

initiatorToResponder = OKM[0..32]
responderToInitiator = OKM[32..64]
sessionId            = hex(SHA-256(salt ‖ Z)[0..8])
```

两个方向使用**不同密钥**，避免同一密钥同时用于收发导致 nonce 空间重叠。

### 5.4 身份校验（必须）

`InitiatorHandshake.complete()` 与 `ResponderHandshake.accept()` 都要求调用方传入**配对记录里的对端长期公钥**，并做常量时间比较。不匹配立即抛错。

这一步是防中间人的关键：攻击者即使能截获/替换握手消息，也无法伪造配对设备的签名。

---

## 6. 配对

源码：`packages/protocol/src/pairing.ts`

两条路径，最终都建立"双方记录对方长期公钥"的信任。

### 6.1 扫码配对（QR）

URI 格式：

```
sglink://pair?v=0&id=<base64url(16B)>&s=<base64url(16B)>&n=<name>[&a=ip:port,ip:port]
```

| 参数 | 必填 | 说明 |
|---|---|---|
| `v` | 是 | 版本，当前 `0` |
| `id` | 是 | 被控端设备标识（16 字节） |
| `s` | 是 | 一次性配对密钥（16 字节） |
| `n` | 否 | 被控端显示名 |
| `a` | 否 | 候选地址，逗号分隔 |

配对证明：

```
proof = HMAC-SHA256(secret, "sglink-pair-v0" ‖ joiningId ‖ hostId)
```

验证方用常量时间比较。错误密钥、任一身份变化、截断的证明都必须失败。

### 6.2 数字码配对（SAS，用于同网段自动发现）

```
发起方 I                                   响应方 R
nonceA = random(16)
commitA = SHA-256(nonceA)

        ── pair.begin {commitA, deviceI} ───►
        ◄── pair.challenge {nonceB, deviceR} ──
        ── pair.proof {nonceA} ────────────►

                                          ① 校验 SHA-256(nonceA) == commitA
                                          ② 双方计算 SAS

SAS = HMAC-SHA256(key = nonceA ‖ nonceB,
                  msg = "sglink-sas-v0" ‖ idA ‖ idB)[0..4]
      取 u32 大端，mod 1,000,000，补零到 6 位
```

两端各自显示这 6 位数字，由**人眼核对**。中间人因看到的两组 nonce 不同，无法让两侧算出同一个值。

commit-reveal 的作用：防止响应方在看到发起方 nonce 后才挑选自己的 nonce（否则可能构造出碰撞）。

---

## 7. 会话层语义

源码：`packages/session/src/session.ts`

### 7.1 请求 / 响应

- 请求方分配 `id`（从 1 单调递增），填 `re` 的应答与之匹配。
- 应答的 `t` 约定为 `<请求类型>.ok`，例如 `screen.start` → `screen.start.ok`。
- 超时（默认 15 秒）后拒绝 Promise；超时后到达的迟到应答**直接丢弃**（不是错误）。
- 会话关闭时，所有未完成请求立即被拒绝。

### 7.2 心跳

- 默认每 5 秒发一次 `ping`，体为 `{ ts }`。
- 收到 `pong` 时计算 `rtt = now - lastPingSent`。
- 连续 3 次心跳无应答 → 判定会话失效并关闭（区分"慢"与"死"）。
- 收到对端 `ping` 必须回 `pong`。

### 7.3 关闭

- `bye` 消息体为 `{ reason }`。
- 收到 `bye` 立即关闭，不再尝试发送。
- 关闭是幂等的。

### 7.4 质量统计

每秒发出 `quality` 事件：`{ path, rtt, bytesOut, bytesIn, framesOut, framesIn }`（PRD FR-8.1）。

---

## 8. 消息类型清单

源码：`packages/protocol/src/envelope.ts` 的 `MsgType`，体结构见 `packages/protocol/src/messages.ts`。

### 8.1 会话控制

| 类型 | 方向 | 体 | 说明 |
|---|---|---|---|
| `hello` | I→R | `{eph, identity, sig}` | 握手第一步 |
| `hello.ok` | R→I | `{eph, identity, sig}` | 握手应答 |
| `ping` | 双向 | `{ts}` | 心跳 |
| `pong` | 双向 | — | 心跳应答（带 `re`） |
| `error` | 双向 | `{code, msg?}` | 错误应答 |
| `bye` | 双向 | `{reason}` | 断开 |

### 8.2 配对

| 类型 | 方向 | 体 | 说明 |
|---|---|---|---|
| `pair.begin` | 加入方→主机 | `{device, proof?, commit?}` | 开始配对 |
| `pair.challenge` | 主机→加入方 | `{device, nonce?}` | 挑战 |
| `pair.proof` | 加入方→主机 | `{nonce}` | 公开 nonce |
| `pair.result` | 主机→加入方 | `{ok, reason?, peer?}` | 结果 |

### 8.3 远程控制

| 类型 | 方向 | 体 | 说明 |
|---|---|---|---|
| `remote.request` | 主控→被控 | `RemoteRequestBody` | 请求接管 |
| `remote.accept` | 被控→主控 | `RemoteAcceptBody` | 接受并给票据 |
| `remote.reject` | 被控→主控 | `{reason}` | 拒绝 |
| `remote.ticket` | 被控→主控 | `TicketBody` | 限时/限权票据 |

`RemoteRequestBody`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `display` | `number \| null` | 目标屏幕，null = 主屏 |
| `control` | `boolean` | true = 可控，false = 只看 |
| `audio` | `boolean` | 是否要音频 |
| `quality` | `'smooth' \| 'balanced' \| 'sharp'` | 画质档位 |
| `purpose` | `string?` | 用途说明（给被控端的人看） |

`TicketBody`：

| 字段 | 类型 | 说明 |
|---|---|---|
| `v` | `number` | 票据版本 |
| `subject` | `Uint8Array` | 主控端设备标识 |
| `issuer` | `Uint8Array` | 被控端设备标识（签发者） |
| `session` | `string` | 会话标识 |
| `control` | `boolean` | 是否可控 |
| `audio` | `boolean` | 是否含音频 |
| `display` | `number` | 授权屏幕，-1 = 全部 |
| `notBefore` | `number` | 生效时间（Unix 毫秒） |
| `notAfter` | `number` | 失效时间（Unix 毫秒） |

### 8.4 屏幕流

| 类型 | 体 | 说明 |
|---|---|---|
| `screen.start` | `{display, codec, width, height, fps, bitrate}` | 开始推流 |
| `screen.config` | `{width?, height?, fps?, bitrate?}` | 运行时调整 |
| `screen.stop` | — | 停止 |
| `screen.frame` | `ScreenFrameBody` | 帧元信息（像素走流块） |
| `screen.keyframe` | — | 请求关键帧 |
| `stream.open` / `stream.close` | — | 流生命周期 |

`codec` 取值：`'mjpeg'`（M1）、`'h264'`（M2）。

`ScreenFrameBody`：`{seq, ts, key, size, display, width, height}`。

### 8.5 输入

| 类型 | 体 | 说明 |
|---|---|---|
| `input.mouse` | `{type, x, y, button?, delta?, display?}` | 坐标为归一化 [0,1] |
| `input.key` | `{type, code, modifiers?}` | `code` 用 `KeyboardEvent.code` |
| `input.text` | `{text}` | 整段文本粘贴 |
| `input.touch` | `{type, x, y, pointer, delta?}` | 触屏手势 |

**归一化坐标**是关键设计：主控端不需要知道被控端分辨率，被控端自己换算（PRD FR-4.5）。

### 8.6 文件

| 类型 | 体 | 说明 |
|---|---|---|
| `file.offer` | `{transfer, name, size, digest, chunkSize}` | 提议 |
| `file.accept` | `{transfer, offset}` | 接受，可指定断点 |
| `file.chunk` | `{transfer, index, size}` | 块元信息（数据走流块） |
| `file.done` | `{transfer, digest}` | 完成 + 摘要 |
| `file.cancel` | `{transfer, reason}` | 取消 |

### 8.7 剪贴板

| 类型 | 体 | 说明 |
|---|---|---|
| `clip.push` | `{kind, data, hash, size, origin}` | 推送内容 |
| `clip.pull` | — | 请求对端当前剪贴板 |

`origin` 字段用于抑制 A→B→A 回环。

### 8.8 设备与质量

| 类型 | 体 | 说明 |
|---|---|---|
| `device.info` | `DeviceInfoBody` | 设备信息 |
| `capabilities` | `{capabilities}` | 能力交换 |
| `quality` | `QualityBody` | 质量快照 |

`Capabilities` 字段：`capture`、`injectInput`、`receiveFiles`、`sendFiles`、`clipboard`、`notifications`、`audio`、`displays`。默认全部 `false`（PRD FR-5.7「默认保守」）。

---

## 9. 信令协议（客户端 ↔ 服务端）

源码：`packages/server/src/protocol.ts`

信令**不加密业务数据**，只做设备发现与房间分配。它与会话数据走不同连接，因此服务端无法接触会话密钥。

### 9.1 传输

- `GET /signal` —— WebSocket，二进制 CBOR 信封。
- `GET /relay` —— WebSocket，原始二进制字节转发。
- `GET /health` —— HTTP，返回 `{ok, devices, rooms, uptime}`。

### 9.2 注册

```ts
// 请求
{ t: "signal.register", id: 1, b: {
    id, publicKey, name, kind, protocol, ts, nonce, sig
} }
// 应答
{ t: "signal.register.ok", re: 1, b: { ts, heartbeatMs } }
```

签名载荷：

```
"sglink-register-v0" ‖ id(16) ‖ publicKey(32) ‖ ts(u64BE) ‖ nonce(16)
```

服务端校验：

1. 字段长度（id 16、公钥 32、nonce 16、签名 64）；
2. `|now - ts| ≤ 5 分钟`；
3. nonce 未使用过（防重放）；
4. 签名有效；
5. **公钥 pinning**：同一设备 id 已登记时，公钥必须一致，否则拒绝。

### 9.3 查询

```ts
{ t: "signal.lookup", id: 2, b: { id: <targetId> } }
→ { t: "signal.lookup.result", re: 2, b: { online, publicKey?, name?, addrs?, relay? } }
```

**调用方必须自行校验返回的公钥与目标 id 一致**（`isConsistentDeviceInfo`），不能盲信服务端。

### 9.4 中继房间

```ts
{ t: "signal.relay.request", id: 3, b: { peer: <peerId>, session: "..." } }
→ { t: "signal.relay.grant", re: 3, b: { room, url, expiresAt } }
```

服务端同时把同一 grant 以事件形式推给对端（无 `re`）。

### 9.5 中继连接

```
wss://<host>/relay?room=<roomId>&member=<deviceIdHex>
```

- 只有被服务端预分配到该房间的成员才能连入（防止猜 room id 窃听）；
- 房间最多 2 个成员；
- 连入后服务端**原样转发**二进制消息给另一成员，不解析内容；
- 一端离开时对端收到 `close(1001, 'peer left')`。

### 9.6 信令应答约定

**应答必须用 `re` 指向请求的 `id`**。写成 `id` 会导致客户端永远等不到应答——这是实现时踩过的真实 bug，已在 `sendReply()` 里统一。

---

## 10. 版本兼容

1. **能力集**：`Capabilities` 声明支持哪些功能，对端据此降级，而不是靠版本号猜测。
2. **未知消息类型**：忽略（或回 `BadRequest`），不得断开连接。
3. **未知字段**：忽略。
4. **未知错误码**：降级为 `Unknown`。
5. **协议号**：`PROTOCOL_VERSION = 1`，不兼容时回 `Incompatible`。

---

## 11. 待补充（后续批次）

| 项 | 批次 |
|---|---|
| H.264 码流封装（Annex-B → AVCC）与关键帧请求细节 | M2 |
| UDP 打洞的信令扩展（候选地址交换） | M2 |
| 票据签名的具体编码与校验 | M3 |
| 审计日志格式 | M3 |
