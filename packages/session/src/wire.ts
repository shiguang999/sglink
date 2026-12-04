/**
 * 会话层的线格式（协议 §9）。
 *
 * 传输层交付的是**已加密帧**。解密后的明文以 1 字节类型开头，实现多路复用：
 *
 * ```
 * ┌──────┬────────────────────────────────────────────┐
 * │ kind │ 负载                                        │
 * ├──────┼────────────────────────────────────────────┤
 * │ 0x00 │ CBOR 信封（请求/响应/事件）                  │
 * │ 0x01 │ 流块：streamId(u32BE) flags(1) payload      │
 * └──────┴────────────────────────────────────────────┘
 * ```
 *
 * 为什么不用"每条流一条传输通道"：跨网时中继要按连接计费与限流，多连接
 * 成本高且难以保证同路径；单连接多路复用还能天然共享拥塞控制与路径切换
 * （PRD FR-2.2 要求切路径不重建会话）。
 */

import { FrameError } from '@sglink/protocol';

/** 帧类型。 */
export const WireKind = {
  /** CBOR 信封。 */
  Envelope: 0x00,
  /** 流块。 */
  Stream: 0x01,
} as const;

/** 流块标志位。 */
export const StreamFlags = {
  None: 0x00,
  /** 该块是流的最后一帧。 */
  End: 0x01,
  /** 该块为关键帧（媒体）。 */
  Key: 0x02,
} as const;

export interface EnvelopeWire {
  kind: typeof WireKind.Envelope;
  bytes: Uint8Array;
}

export interface StreamWire {
  kind: typeof WireKind.Stream;
  streamId: number;
  flags: number;
  payload: Uint8Array;
}

export type WireFrame = EnvelopeWire | StreamWire;

/** 编码信封帧。 */
export function encodeEnvelopeWire(envelope: Uint8Array): Uint8Array {
  const out = new Uint8Array(1 + envelope.length);
  out[0] = WireKind.Envelope;
  out.set(envelope, 1);
  return out;
}

/** 编码流块帧。 */
export function encodeStreamWire(
  streamId: number,
  flags: number,
  payload: Uint8Array,
): Uint8Array {
  if (!Number.isInteger(streamId) || streamId < 0 || streamId > 0xffffffff) {
    throw new FrameError(`invalid stream id ${streamId}`, 'bad-length');
  }
  const out = new Uint8Array(1 + 4 + 1 + payload.length);
  out[0] = WireKind.Stream;
  writeU32(out, 1, streamId);
  out[5] = flags;
  out.set(payload, 6);
  return out;
}

/** 解码一个明文帧。 */
export function decodeWire(bytes: Uint8Array): WireFrame {
  if (bytes.length === 0) {
    throw new FrameError('empty session frame', 'bad-length');
  }
  const kind = bytes[0]!;
  if (kind === WireKind.Envelope) {
    return { kind: WireKind.Envelope, bytes: bytes.subarray(1) };
  }
  if (kind === WireKind.Stream) {
    if (bytes.length < 6) {
      throw new FrameError('truncated stream frame', 'bad-length');
    }
    return {
      kind: WireKind.Stream,
      streamId: readU32(bytes, 1),
      flags: bytes[5]!,
      payload: bytes.subarray(6),
    };
  }
  throw new FrameError(`unknown session frame kind 0x${kind.toString(16)}`, 'bad-length');
}

function writeU32(out: Uint8Array, offset: number, value: number): void {
  out[offset] = (value >>> 24) & 0xff;
  out[offset + 1] = (value >>> 16) & 0xff;
  out[offset + 2] = (value >>> 8) & 0xff;
  out[offset + 3] = value & 0xff;
}

function readU32(buf: Uint8Array, offset: number): number {
  return (
    ((buf[offset]! << 24) |
      (buf[offset + 1]! << 16) |
      (buf[offset + 2]! << 8) |
      buf[offset + 3]!) >>>
    0
  );
}
