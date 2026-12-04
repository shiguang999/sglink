/**
 * 消息体类型定义（协议 §8）。
 *
 * 每个消息体都是纯数据结构，与信封分离。这样做的好处：
 * - 序列化/校验逻辑集中在协议层，业务层只处理强类型对象；
 * - 新增字段不需要改信封，向后兼容自然成立；
 * - 单元测试可以只测"消息 ↔ 字节"的往返。
 */

import { Capabilities, DeviceId, DeviceInfo, DeviceKind } from './identity.js';

// ---------------------------------------------------------------------------
// 握手
// ---------------------------------------------------------------------------

export interface HelloBody {
  /** 发起方临时 X25519 公钥。 */
  eph: Uint8Array;
  /** 发起方长期 Ed25519 公钥。 */
  identity: Uint8Array;
  /** 握手签名。 */
  sig: Uint8Array;
  /** 发起方设备信息。 */
  device: DeviceInfoBody;
}

export interface HelloOkBody {
  /** 响应方临时 X25519 公钥。 */
  eph: Uint8Array;
  /** 响应方长期 Ed25519 公钥。 */
  identity: Uint8Array;
  /** 握手签名。 */
  sig: Uint8Array;
  /** 响应方设备信息。 */
  device: DeviceInfoBody;
}

/** 设备信息的线上形式：`DeviceId` 是 Uint8Array，直接走 CBOR 字节串。 */
export interface DeviceInfoBody {
  id: Uint8Array;
  publicKey: Uint8Array;
  name: string;
  kind: DeviceKind;
  capabilities: Capabilities;
  protocol: number;
}

export function deviceInfoToBody(info: DeviceInfo): DeviceInfoBody {
  return {
    id: info.id,
    publicKey: info.publicKey,
    name: info.name,
    kind: info.kind,
    capabilities: info.capabilities,
    protocol: info.protocol,
  };
}

export function deviceInfoFromBody(body: DeviceInfoBody): DeviceInfo {
  return {
    id: body.id as DeviceId,
    publicKey: body.publicKey,
    name: body.name,
    kind: body.kind,
    capabilities: body.capabilities,
    protocol: body.protocol,
  };
}

// ---------------------------------------------------------------------------
// 配对
// ---------------------------------------------------------------------------

/** 发起方开始配对：给出自己的设备信息与（扫码流程下的）配对证明。 */
export interface PairBeginBody {
  device: DeviceInfoBody;
  /** 扫码流程：`HMAC(secret, joiningId || hostId)`。数字码流程不填。 */
  proof?: Uint8Array;
  /** 数字码流程：发起方 nonce 的承诺。 */
  commit?: Uint8Array;
}

/** 被控端挑战：给出自己的设备信息与 nonce（数字码流程）。 */
export interface PairChallengeBody {
  device: DeviceInfoBody;
  /** 数字码流程：被控端 nonce。 */
  nonce?: Uint8Array;
}

/** 发起方公开 nonce（数字码流程）。 */
export interface PairProofBody {
  nonce: Uint8Array;
}

/** 配对结果。 */
export interface PairResultBody {
  /** 是否成功。 */
  ok: boolean;
  /** 失败原因（人话）。 */
  reason?: string;
  /** 已配对的对端设备信息（成功时给出）。 */
  peer?: DeviceInfoBody;
}

// ---------------------------------------------------------------------------
// 远程控制
// ---------------------------------------------------------------------------

/** 远程控制请求（PRD FR-6.3）：主控端发起。 */
export interface RemoteRequestBody {
  /** 希望控制的显示器编号；`null` 表示主显示器。 */
  display: number | null;
  /** 是否请求控制权（false = 只看）。 */
  control: boolean;
  /** 是否请求音频。 */
  audio: boolean;
  /** 请求的画质档位。 */
  quality: 'smooth' | 'balanced' | 'sharp';
  /** 主控端显示的会话用途说明（给被控端的人看）。 */
  purpose?: string;
}

/** 远程控制被接受。 */
export interface RemoteAcceptBody {
  /** 本次会话票据（被控端签名）。 */
  ticket: string;
  /** 实际授权的屏幕。 */
  display: number;
  /** 实际授权的能力。 */
  control: boolean;
  audio: boolean;
}

/** 远程控制被拒绝。 */
export interface RemoteRejectBody {
  reason: string;
}

/** 票据内容（被控端签名的明文结构）。 */
export interface TicketBody {
  /** 票据版本。 */
  v: number;
  /** 主控端设备标识。 */
  subject: Uint8Array;
  /** 被控端设备标识（签发者）。 */
  issuer: Uint8Array;
  /** 会话标识。 */
  session: string;
  /** 授权能力。 */
  control: boolean;
  audio: boolean;
  /** 授权屏幕编号；-1 表示全部。 */
  display: number;
  /** 生效时间（Unix 毫秒）。 */
  notBefore: number;
  /** 失效时间（Unix 毫秒）。 */
  notAfter: number;
}

// ---------------------------------------------------------------------------
// 屏幕流
// ---------------------------------------------------------------------------

/** 屏幕流配置。 */
export interface ScreenStartBody {
  display: number;
  /** 编码格式。M1 为 MJPEG，M2 增加 H.264。 */
  codec: 'mjpeg' | 'h264';
  width: number;
  height: number;
  fps: number;
  /** 目标码率（bps），0 表示不限制。 */
  bitrate: number;
}

/** 运行时调整。 */
export interface ScreenConfigBody {
  width?: number;
  height?: number;
  fps?: number;
  bitrate?: number;
}

/** 一帧屏幕数据的元信息。像素数据走独立的二进制流（见 StreamOpen）。 */
export interface ScreenFrameBody {
  /** 帧序号，单调递增。 */
  seq: number;
  /** 采集时间戳（Unix 毫秒）。 */
  ts: number;
  /** 该帧是否为关键帧。 */
  key: boolean;
  /** 该帧字节数（用于统计）。 */
  size: number;
  /** 显示器编号。 */
  display: number;
  /** 宽高（编码后）。 */
  width: number;
  height: number;
}

// ---------------------------------------------------------------------------
// 输入
// ---------------------------------------------------------------------------

/** 鼠标事件。坐标为被控端屏幕的归一化坐标 [0,1]，与分辨率解耦。 */
export interface InputMouseBody {
  /** 事件类型。 */
  type: 'move' | 'down' | 'up' | 'wheel';
  /** 归一化 x（0..1）。 */
  x: number;
  /** 归一化 y（0..1）。 */
  y: number;
  /** 按键：1=左 2=右 4=中。 */
  button?: number;
  /** 滚轮增量（正=向上）。 */
  delta?: number;
  /** 显示器编号，便于多屏定位。 */
  display?: number;
}

/** 键盘事件。 */
export interface InputKeyBody {
  type: 'down' | 'up';
  /** 浏览器 KeyboardEvent.code，例如 "KeyA"、"ControlLeft"。 */
  code: string;
  /** 是否按下了修饰键（Ctrl/Alt/Shift/Meta）。 */
  modifiers?: number;
}

/** 文本粘贴（整段输入，避免逐字符注入）。 */
export interface InputTextBody {
  text: string;
}

/** 触屏事件（手机 → PC 的手势映射，PRD FR-3）。 */
export interface InputTouchBody {
  type: 'start' | 'move' | 'end' | 'tap' | 'scroll';
  /** 归一化坐标。 */
  x: number;
  y: number;
  /** 触点标识，支持多指。 */
  pointer: number;
  /** scroll 时的增量。 */
  delta?: number;
}

// ---------------------------------------------------------------------------
// 文件
// ---------------------------------------------------------------------------

/** 文件传输提议。 */
export interface FileOfferBody {
  /** 传输标识，由发起方生成。 */
  transfer: string;
  /** 文件名（不含路径）。 */
  name: string;
  /** 字节数。 */
  size: number;
  /** BLAKE3 十六进制摘要；未知时为 null。 */
  digest: string | null;
  /** 分块大小。 */
  chunkSize: number;
}

export interface FileAcceptBody {
  transfer: string;
  /** 从第几块开始（断点续传）。 */
  offset: number;
}

export interface FileChunkBody {
  transfer: string;
  /** 块序号。 */
  index: number;
  /** 块字节数。 */
  size: number;
}

export interface FileDoneBody {
  transfer: string;
  /** 实际 BLAKE3 摘要，供接收方校验。 */
  digest: string;
}

export interface FileCancelBody {
  transfer: string;
  reason: string;
}

// ---------------------------------------------------------------------------
// 剪贴板
// ---------------------------------------------------------------------------

/** 剪贴板内容（PRD FR-5.2）。 */
export interface ClipPushBody {
  kind: 'text' | 'image';
  /** 文本内容，或图片的 base64（M1 简化实现）。 */
  data: string;
  /** 内容哈希，用于去重与回环抑制。 */
  hash: string;
  /** 内容长度（字节）。 */
  size: number;
  /** 来源设备，避免 A→B→A 回环。 */
  origin: string;
}

// ---------------------------------------------------------------------------
// 质量与诊断（PRD FR-8.1）
// ---------------------------------------------------------------------------

/** 连接质量快照。 */
export interface QualityBody {
  /** 当前路径。 */
  path: 'lan' | 'direct' | 'relay';
  /** 往返时延（毫秒）。 */
  rtt: number;
  /** 估算带宽（bps）。 */
  bandwidth: number;
  /** 丢包率 0..1。 */
  loss: number;
  /** 已发送字节数。 */
  bytesOut: number;
  /** 已接收字节数。 */
  bytesIn: number;
  /** 当前帧率。 */
  fps: number;
}

/** 能力交换。 */
export interface CapabilitiesBody {
  capabilities: Capabilities;
}

/** 设备信息更新（改名、能力变化）。 */
export interface DeviceInfoBodyUpdate {
  name?: string;
  capabilities?: Capabilities;
}
