/**
 * 分帧层（协议 §3）：`unsigned LEB128 长度前缀 || 负载`。
 *
 * 与 nectarlink `core/nectarlink-protocol/src/frame.rs` 同一设计：长度前缀最多
 * 4 字节（编码上限 2^28-1），但本项目把控制面负载上限设为 1 MiB，媒体面另有
 * 独立上限（见 {@link MAX_MEDIA_FRAME_LEN}）。
 *
 * 这里同时提供同步（Buffer 上解析）与增量（流式）两种解码入口，因为 Node 的
 * socket 与浏览器的 WebSocket 都只能拿到"任意切分的字节块"。
 */

/** 控制面与 RPC 流的单帧负载上限：1 MiB。 */
export const MAX_FRAME_LEN = 1 << 20;

/** 媒体面（视频/音频/文件块）单帧负载上限：8 MiB。 */
export const MAX_MEDIA_FRAME_LEN = 8 << 20;

/** 长度前缀最多 4 字节，可编码到 2^28-1。 */
const MAX_PREFIX_LEN = 4;

export class FrameError extends Error {
  constructor(
    message: string,
    readonly kind: 'too-large' | 'bad-length' | 'closed',
  ) {
    super(message);
    this.name = 'FrameError';
  }
}

/** 把长度编码为无符号 LEB128 追加到 `out`。 */
export function encodeLength(len: number, out: number[]): void {
  let rem = len;
  for (;;) {
    const byte = rem & 0x7f;
    rem >>>= 7;
    if (rem === 0) {
      out.push(byte);
      return;
    }
    out.push(byte | 0x80);
  }
}

/**
 * 把一帧负载编码为 `长度前缀 || 负载`。
 *
 * @param payload 负载字节
 * @param maxLen  该通道的负载上限，默认 {@link MAX_FRAME_LEN}
 */
export function encodeFrame(
  payload: Uint8Array,
  maxLen: number = MAX_FRAME_LEN,
): Uint8Array {
  if (payload.length > maxLen) {
    throw new FrameError(
      `frame of ${payload.length} bytes exceeds limit ${maxLen}`,
      'too-large',
    );
  }
  const prefix: number[] = [];
  encodeLength(payload.length, prefix);
  const out = new Uint8Array(prefix.length + payload.length);
  out.set(prefix, 0);
  out.set(payload, prefix.length);
  return out;
}

export interface DecodedFrame {
  /** 负载视图（指向输入缓冲区，调用方需要保留时请自行复制）。 */
  readonly payload: Uint8Array;
  /** 本帧共消耗的字节数（前缀 + 负载）。 */
  readonly consumed: number;
}

/**
 * 从缓冲区头部解出一帧。
 *
 * - 数据不足时返回 `null`（不是错误：只是还没收全）。
 * - 前缀非法、超长或非规范（补零）时抛 {@link FrameError}。
 *
 * 返回的 `payload` 是输入的子视图，零拷贝。
 */
export function decodeFrame(
  buf: Uint8Array,
  maxLen: number = MAX_FRAME_LEN,
): DecodedFrame | null {
  let len = 0;
  for (let i = 0; i < MAX_PREFIX_LEN; i++) {
    if (i >= buf.length) return null;
    const byte = buf[i]!;
    len |= (byte & 0x7f) << (7 * i);
    if ((byte & 0x80) === 0) {
      // 规范化检查：多字节编码的末字节若为 0，说明高位补了零。
      // 接受这种编码会让"同一长度有多种字节表示"，给协议指纹与实现差异留口子。
      if (i > 0 && byte === 0) {
        throw new FrameError('non-canonical length prefix', 'bad-length');
      }
      if (len > maxLen) {
        throw new FrameError(
          `frame length ${len} exceeds limit ${maxLen}`,
          'too-large',
        );
      }
      const start = i + 1;
      const end = start + len;
      if (buf.length < end) return null;
      return { payload: buf.subarray(start, end), consumed: end };
    }
  }
  throw new FrameError('length prefix longer than 4 bytes', 'bad-length');
}

/**
 * 增量分帧解码器：把任意切分的字节块喂进去，吐出完整帧。
 *
 * 内部只在"跨块帧"时拼接缓冲区，单块内含完整帧时零拷贝直接产出。
 * 用于 socket / WebSocket 的 `data` 事件。
 */
export class FrameDecoder {
  private buffer: Uint8Array = new Uint8Array(0);
  private readonly maxLen: number;

  constructor(maxLen: number = MAX_FRAME_LEN) {
    this.maxLen = maxLen;
  }

  /** 已缓存但尚未构成完整帧的字节数。 */
  get buffered(): number {
    return this.buffer.length;
  }

  /** 喂入一块数据，返回本次能解出的全部帧（按到达顺序）。 */
  push(chunk: Uint8Array): Uint8Array[] {
    // 先把新块与残留拼接；没有残留时直接引用新块，避免一次复制。
    const data =
      this.buffer.length === 0 ? chunk : concat(this.buffer, chunk);

    const frames: Uint8Array[] = [];
    let offset = 0;
    for (;;) {
      const view = offset === 0 ? data : data.subarray(offset);
      const decoded = decodeFrame(view, this.maxLen);
      if (decoded === null) break;
      // 复制出来：后续 buffer 复用不应让已交付的帧被改写。
      frames.push(decoded.payload.slice());
      offset += decoded.consumed;
    }

    this.buffer =
      offset >= data.length ? new Uint8Array(0) : data.slice(offset);
    return frames;
  }

  /** 连接关闭时调用：有残留字节说明流被截断。 */
  end(): void {
    if (this.buffer.length > 0) {
      const leftover = this.buffer.length;
      this.buffer = new Uint8Array(0);
      throw new FrameError(
        `stream closed with ${leftover} bytes of a partial frame`,
        'closed',
      );
    }
  }

  /** 丢弃残留（例如连接重置后准备复用解码器）。 */
  reset(): void {
    this.buffer = new Uint8Array(0);
  }
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}
