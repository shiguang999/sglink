/**
 * 会话层（PRD FR-2.2 / FR-3）。
 *
 * 一条 {@link Session} = 一条已加密的双向通道 + 多路复用 + 请求/响应 + 心跳。
 *
 * 关键设计：
 *
 * 1. **路径无关**：Session 只依赖 {@link Transport} 接口。传输层换路径时，
 *    只要新的 Transport 接上来，Session 继续用它发送，密钥与序列号不变。
 * 2. **请求/响应**：`request()` 返回 Promise，按 id 匹配应答，超时自动拒绝。
 * 3. **流**：`openStream()` 得到一个带背压的二进制通道，用于媒体与文件。
 * 4. **心跳**：定时 ping，连续 N 次无响应判定会话失效（区分"慢"与"死"）。
 *
 * 注意：Session 本身**不做加密**。加密在 {@link SecureChannel} 里，
 * 由调用方在创建 Session 前建立好并把 `send`/`receive` 注入进来。
 * 这样测试可以注入明文通道，生产用真加密。
 */

import { EventEmitter } from 'node:events';

import {
  Envelope,
  ErrorCode,
  MsgType,
  ProtocolError,
  RemoteError,
  decodeEnvelope,
  encodeEnvelope,
  errorReply,
  expectBody,
  message,
  request as makeRequest,
} from '@sglink/protocol';
import { PathKind, Transport } from '@sglink/transport';

import {
  StreamFlags,
  WireKind,
  decodeWire,
  encodeEnvelopeWire,
  encodeStreamWire,
} from './wire.js';

/** 会话状态。 */
export type SessionState = 'open' | 'closing' | 'closed';

/** 会话事件。 */
export interface SessionEvents {
  /** 收到一条非应答消息（事件/通知）。 */
  message: [env: Envelope];
  /** 收到一个流块。 */
  stream: [streamId: number, payload: Uint8Array, flags: number];
  /** 对端打开了流（需要本端注册处理器）。 */
  streamOpen: [streamId: number];
  /** 会话关闭。 */
  close: [reason: string];
  /** 质量快照更新（每秒一次）。 */
  quality: [snapshot: QualitySnapshot];
  /** 路径切换。 */
  path: [kind: PathKind];
}

/** 质量快照（PRD FR-8.1）。 */
export interface QualitySnapshot {
  path: PathKind;
  rtt: number;
  bytesOut: number;
  bytesIn: number;
  framesOut: number;
  framesIn: number;
}

export interface SessionOptions {
  /** 底层通道。 */
  transport: Transport;
  /** 本端标识（用于日志）。 */
  localId: string;
  /** 对端标识。 */
  peerId: string;
  /** 加密发送：明文 → 密文。 */
  seal: (plaintext: Uint8Array) => Uint8Array;
  /** 解密接收：密文 → 明文。 */
  open: (sealed: Uint8Array) => Uint8Array;
  /** 请求超时，默认 15 秒。 */
  requestTimeoutMs?: number;
  /** 心跳间隔，默认 5 秒。 */
  heartbeatMs?: number;
  /** 连续多少次心跳无应答判定失效，默认 3。 */
  heartbeatMissLimit?: number;
  /** 质量统计间隔，默认 1 秒。 */
  qualityIntervalMs?: number;
}

interface PendingRequest {
  resolve: (env: Envelope) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
  type: string;
}

/**
 * 一条会话。
 */
export class Session extends EventEmitter<SessionEvents> {
  private transport: Transport;
  private readonly localId: string;
  private readonly peerId: string;
  private readonly seal: (plaintext: Uint8Array) => Uint8Array;
  private readonly openFn: (sealed: Uint8Array) => Uint8Array;
  private readonly requestTimeoutMs: number;
  private readonly heartbeatMs: number;
  private readonly heartbeatMissLimit: number;
  private readonly qualityIntervalMs: number;

  private nextRequestId = 1;
  private readonly pending = new Map<number, PendingRequest>();
  private _state: SessionState = 'open';
  private closeReason = '';

  private heartbeatTimer: NodeJS.Timeout | null = null;
  private qualityTimer: NodeJS.Timeout | null = null;
  private heartbeatMisses = 0;
  private lastPingSent = 0;
  private rtt = 0;

  private framesOut = 0;
  private framesIn = 0;
  private bytesOut = 0;
  private bytesIn = 0;

  constructor(options: SessionOptions) {
    super();
    this.transport = options.transport;
    this.localId = options.localId;
    this.peerId = options.peerId;
    this.seal = options.seal;
    this.openFn = options.open;
    this.requestTimeoutMs = options.requestTimeoutMs ?? 15_000;
    this.heartbeatMs = options.heartbeatMs ?? 5_000;
    this.heartbeatMissLimit = options.heartbeatMissLimit ?? 3;
    this.qualityIntervalMs = options.qualityIntervalMs ?? 1_000;

    this.attach(options.transport);
    this.startHeartbeat();
    this.startQuality();
  }

  get state(): SessionState {
    return this._state;
  }

  get path(): PathKind {
    return this.transport.path;
  }

  get peer(): string {
    return this.peerId;
  }

  get quality(): QualitySnapshot {
    return {
      path: this.transport.path,
      rtt: this.rtt,
      bytesOut: this.bytesOut,
      bytesIn: this.bytesIn,
      framesOut: this.framesOut,
      framesIn: this.framesIn,
    };
  }

  /**
   * 切换底层通道（PRD FR-2.2 / AC-3）。
   *
   * 加密状态、请求表、流状态全部保留；只换"送信的路"。
   */
  switchTransport(transport: Transport): void {
    if (this._state !== 'open') {
      transport.close('session closed');
      return;
    }
    const previous = this.transport;
    previous.removeAllListeners();
    this.transport = transport;
    this.attach(transport);
    // 旧通道可能已被传输层关闭；显式关闭保证资源释放。
    if (previous.state !== 'closed') previous.close('switched');
    this.emit('path', transport.path);
  }

  /** 发送一条消息（不需要应答）。 */
  send(type: string, body?: unknown): boolean {
    if (this._state !== 'open') return false;
    const env = message(type, body);
    return this.writeEnvelope(env);
  }

  /**
   * 发请求并等待应答。
   *
   * @throws RemoteError 对端返回错误
   * @throws ProtocolError 超时或会话关闭
   */
  async request<T = unknown>(
    type: string,
    body?: unknown,
    timeoutMs?: number,
  ): Promise<T> {
    if (this._state !== 'open') {
      throw new ProtocolError(`session is ${this._state}`, 'closed');
    }
    const id = this.nextRequestId++;
    const env = makeRequest(type, id, body);

    const promise = new Promise<Envelope>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new ProtocolError(`request ${type} timed out`, 'closed'));
      }, timeoutMs ?? this.requestTimeoutMs);
      timer.unref?.();
      this.pending.set(id, { resolve, reject, timer, type });
    });

    if (!this.writeEnvelope(env)) {
      const entry = this.pending.get(id);
      if (entry !== undefined) {
        clearTimeout(entry.timer);
        this.pending.delete(id);
      }
      throw new ProtocolError('failed to send request', 'closed');
    }

    const reply = await promise;
    return expectBody<T>(reply, `${type}.ok`);
  }

  /** 应答一个请求。 */
  respond(re: number, type: string, body?: unknown): void {
    if (this._state !== 'open') return;
    const env: Envelope = { t: type, re };
    if (body !== undefined) env.b = body;
    this.writeEnvelope(env);
  }

  /** 用错误应答一个请求。 */
  respondError(re: number | undefined, code: number, msg?: string): void {
    if (this._state !== 'open') return;
    this.writeEnvelope(errorReply(re, code, msg));
  }

  /** 在指定流上发送一块。 */
  sendStream(streamId: number, payload: Uint8Array, flags: number = StreamFlags.None): boolean {
    if (this._state !== 'open') return false;
    const wire = encodeStreamWire(streamId, flags, payload);
    const sealed = this.seal(wire);
    this.framesOut += 1;
    this.bytesOut += sealed.length;
    return this.transport.send(sealed);
  }

  /** 关闭会话。 */
  close(reason = 'closed by local'): void {
    if (this._state === 'closed') return;
    this._state = 'closing';
    this.closeReason = reason;
    // 尽力通知对端，失败也无所谓
    this.send(MsgType.Bye, { reason });
    this.finish(reason);
  }

  /** 内部：真正释放资源。 */
  private finish(reason: string): void {
    if (this._state === 'closed') return;
    this._state = 'closed';
    this.closeReason = reason;
    this.stopTimers();
    for (const [, entry] of this.pending) {
      clearTimeout(entry.timer);
      entry.reject(new ProtocolError(`session closed while awaiting ${entry.type}`, 'closed'));
    }
    this.pending.clear();
    this.transport.removeAllListeners();
    if (this.transport.state !== 'closed') this.transport.close(reason);
    this.emit('close', reason);
  }

  private attach(transport: Transport): void {
    transport.on('data', (sealed) => this.onFrame(sealed));
    transport.on('close', (reason) => {
      if (this.transport === transport) this.finish(`transport closed: ${reason}`);
    });
    transport.on('error', () => {
      // 统一在 close 里收尾
    });
  }

  /** 收到一个加密帧。 */
  private onFrame(sealed: Uint8Array): void {
    if (this._state === 'closed') return;
    this.framesIn += 1;
    this.bytesIn += sealed.length;

    let plaintext: Uint8Array;
    try {
      plaintext = this.openFn(sealed);
    } catch {
      // 认证失败：可能是攻击，也可能对端已重连换了密钥。
      // 这里直接断开会话，由上层决定重连（不静默忽略，避免攻击者试探）。
      this.finish('frame authentication failed');
      return;
    }

    let wire;
    try {
      wire = decodeWire(plaintext);
    } catch (e) {
      this.finish(`malformed frame: ${(e as Error).message}`);
      return;
    }

    if (wire.kind === WireKind.Envelope) {
      this.onEnvelope(wire.bytes);
    } else {
      this.emit('stream', wire.streamId, wire.payload, wire.flags);
    }
  }

  /** 处理信封。 */
  private onEnvelope(bytes: Uint8Array): void {
    let env: Envelope;
    try {
      env = decodeEnvelope(bytes);
    } catch (e) {
      this.finish(`malformed envelope: ${(e as Error).message}`);
      return;
    }

    // 应答：按 re 找到等待者
    if (env.re !== undefined) {
      const entry = this.pending.get(env.re);
      if (entry !== undefined) {
        this.pending.delete(env.re);
        clearTimeout(entry.timer);
        entry.resolve(env);
        return;
      }
      // 未知 re：可能是超时后迟到的应答，丢弃即可（不是错误）
      return;
    }

    // 心跳应答：更新 RTT
    if (env.t === MsgType.Pong) {
      this.heartbeatMisses = 0;
      if (this.lastPingSent > 0) {
        this.rtt = Date.now() - this.lastPingSent;
        this.lastPingSent = 0;
      }
      return;
    }
    if (env.t === MsgType.Ping) {
      // 对端 ping，回 pong（把对端 id 带回去便于诊断）
      const pong: Envelope = { t: MsgType.Pong, re: env.id };
      this.writeEnvelope(pong);
      return;
    }

    // 对端主动关闭
    if (env.t === MsgType.Bye) {
      const body = (env.b ?? {}) as { reason?: string };
      this.finish(`peer closed: ${body.reason ?? ''}`);
      return;
    }

    // 其余交给上层（事件、请求）
    this.emit('message', env);
  }

  /** 编码 → 加密 → 发送。 */
  private writeEnvelope(env: Envelope): boolean {
    if (this._state !== 'open' && env.t !== MsgType.Bye) return false;
    const wire = encodeEnvelopeWire(encodeEnvelope(env));
    let sealed: Uint8Array;
    try {
      sealed = this.seal(wire);
    } catch {
      return false;
    }
    this.framesOut += 1;
    this.bytesOut += sealed.length;
    return this.transport.send(sealed);
  }

  private startHeartbeat(): void {
    this.heartbeatTimer = setInterval(() => {
      if (this._state !== 'open') return;
      // 上一次 ping 还没回，说明对端可能失联
      if (this.lastPingSent > 0) {
        this.heartbeatMisses += 1;
        if (this.heartbeatMisses >= this.heartbeatMissLimit) {
          this.finish('heartbeat timed out');
          return;
        }
      }
      this.lastPingSent = Date.now();
      const ping: Envelope = { t: MsgType.Ping, id: this.nextRequestId++, b: { ts: Date.now() } };
      this.writeEnvelope(ping);
    }, this.heartbeatMs);
    this.heartbeatTimer.unref?.();
  }

  private startQuality(): void {
    this.qualityTimer = setInterval(() => {
      if (this._state !== 'open') return;
      this.emit('quality', this.quality);
    }, this.qualityIntervalMs);
    this.qualityTimer.unref?.();
  }

  private stopTimers(): void {
    if (this.heartbeatTimer !== null) clearInterval(this.heartbeatTimer);
    if (this.qualityTimer !== null) clearInterval(this.qualityTimer);
    this.heartbeatTimer = null;
    this.qualityTimer = null;
  }
}

/** 把对端错误码转成可展示文案。 */
export function describeRemoteError(error: unknown): string {
  if (error instanceof RemoteError) {
    return error.message.length > 0 ? error.message : `对端错误 ${error.code}`;
  }
  if (error instanceof ProtocolError) return error.message;
  return (error as Error)?.message ?? String(error);
}

/** 便捷：构造一个"拒绝"应答。 */
export function deny(reason: string): { code: number; msg: string } {
  return { code: ErrorCode.Denied, msg: reason };
}
