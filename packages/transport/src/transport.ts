/**
 * 传输层抽象（协议 §2，PRD FR-2）。
 *
 * 上层（会话层）只认识 {@link Transport}：一个能收发**已加密帧**的双向字节通道。
 * 至于这条通道是局域网 TCP、公网直连、还是经中继转发，上层不关心——这正是
 * PRD FR-2.2「路径切换不重建会话」的实现基础：会话层持有的是 Transport 引用，
 * 切换路径时换掉引用，序列号与加密密钥都不变。
 *
 * 三种路径（PRD FR-2.1 的优先级）：
 *
 * 1. `lan`    —— 同一局域网直连，延迟最低；
 * 2. `direct` —— 公网点对点（打洞成功）；
 * 3. `relay`  —— 中继转发，兜底。
 */

import { EventEmitter } from 'node:events';

/** 连接路径类型（PRD FR-2.1 / FR-8.1）。 */
export type PathKind = 'lan' | 'direct' | 'relay';

/** 路径的优先级数值：越小越优先。 */
export const PATH_PRIORITY: Record<PathKind, number> = {
  lan: 0,
  direct: 1,
  relay: 2,
};

/** 路径的人类可读名称（UI 显示用，PRD FR-8.1）。 */
export function describePath(kind: PathKind): string {
  switch (kind) {
    case 'lan':
      return '局域网直连';
    case 'direct':
      return '公网直连';
    case 'relay':
      return '中继转发';
  }
}

/** 传输通道状态。 */
export type TransportState =
  | 'connecting'
  | 'open'
  | 'closed'
  | 'failed';

/** 传输通道事件。 */
export interface TransportEvents {
  /** 通道就绪，可以发送。 */
  open: [];
  /** 收到一帧原始字节（未解密）。 */
  data: [frame: Uint8Array];
  /** 通道关闭。 */
  close: [reason: string];
  /** 出错。 */
  error: [error: Error];
}

/**
 * 一条双向字节通道。
 *
 * 实现者只需保证：`send()` 写入的字节，对端会按顺序以 `data` 事件交付。
 * 分帧、加密、多路复用都在上层完成，传输层保持"哑管道"语义。
 */
export interface Transport extends EventEmitter<TransportEvents> {
  /** 该通道的路径类型。 */
  readonly path: PathKind;
  /** 对端标识（设备 id 十六进制，或中继分配的 room）。 */
  readonly peer: string;
  /** 当前状态。 */
  readonly state: TransportState;
  /** 发送一帧。返回是否成功入队。 */
  send(frame: Uint8Array): boolean;
  /** 主动关闭。 */
  close(reason?: string): void;
  /** 统计：已发送字节。 */
  readonly bytesOut: number;
  /** 统计：已接收字节。 */
  readonly bytesIn: number;
}

/** 传输层可重试的错误（用于决定是否切换路径）。 */
export class TransportError extends Error {
  constructor(
    message: string,
    readonly kind:
      | 'connect-failed'
      | 'closed'
      | 'timeout'
      | 'unsupported',
    readonly retryable = true,
  ) {
    super(message);
    this.name = 'TransportError';
  }
}

/** 等待通道进入 `open` 状态的超时时间。 */
export const CONNECT_TIMEOUT_MS = 8_000;

/**
 * 带统计与缓冲的 Transport 基类。
 *
 * 具体实现（WebSocket / TCP / 中继）只需实现 {@link open}、{@link write}、
 * {@link shutdown}，其余（状态机、统计、事件顺序）在这里统一。
 */
export abstract class BaseTransport
  extends EventEmitter<TransportEvents>
  implements Transport
{
  abstract readonly path: PathKind;
  abstract readonly peer: string;

  private _state: TransportState = 'connecting';
  private _bytesOut = 0;
  private _bytesIn = 0;
  /** 通道未 open 前发送的帧先排队，避免握手期丢包。 */
  private readonly pending: Uint8Array[] = [];
  private closed = false;

  get state(): TransportState {
    return this._state;
  }

  get bytesOut(): number {
    return this._bytesOut;
  }

  get bytesIn(): number {
    return this._bytesIn;
  }

  send(frame: Uint8Array): boolean {
    if (this.closed || this._state === 'closed' || this._state === 'failed') {
      return false;
    }
    if (this._state !== 'open') {
      this.pending.push(frame);
      return true;
    }
    return this.writeNow(frame);
  }

  /** 子类实现：真正写出字节。返回 false 表示背压/失败。 */
  protected abstract writeNow(frame: Uint8Array): boolean;

  /** 子类实现：关闭底层连接。 */
  protected abstract shutdown(): void;

  /** 子类在连接就绪时调用。 */
  protected markOpen(): void {
    if (this.closed || this._state === 'open') return;
    this._state = 'open';
    this.emit('open');
    // 冲刷握手期排队的帧
    const queued = this.pending.splice(0);
    for (const frame of queued) {
      if (!this.writeNow(frame)) break;
    }
  }

  /** 子类收到字节时调用。 */
  protected deliver(frame: Uint8Array): void {
    if (this.closed) return;
    this._bytesIn += frame.length;
    this.emit('data', frame);
  }

  /** 子类记账发送字节。 */
  protected accountOut(bytes: number): void {
    this._bytesOut += bytes;
  }

  /** 子类在连接失败时调用。 */
  protected fail(error: Error): void {
    if (this.closed) return;
    this._state = 'failed';
    this.emit('error', error);
    this.close(error.message);
  }

  close(reason = 'closed'): void {
    if (this.closed) return;
    this.closed = true;
    this._state = 'closed';
    this.pending.length = 0;
    try {
      this.shutdown();
    } catch {
      // 关闭时的异常不应影响调用方
    }
    this.emit('close', reason);
  }
}

/**
 * 内存传输：两端直接对接，用于单元测试与"同进程内模拟两台设备"。
 *
 * 它不模拟网络延迟/丢包，但可以显式注入这两种行为，方便测弱网逻辑。
 */
export class MemoryTransport extends BaseTransport {
  readonly path: PathKind;
  readonly peer: string;
  private partner: MemoryTransport | null = null;
  private destroyed = false;

  /** 出站延迟（毫秒），模拟网络 RTT/2。 */
  latencyMs = 0;
  /** 出站丢包率 0..1。 */
  dropRate = 0;
  /** 出站是否失败（模拟断网）。 */
  broken = false;

  constructor(path: PathKind, peer: string) {
    super();
    this.path = path;
    this.peer = peer;
  }

  /** 建立一对互连的内存通道。 */
  static pair(
    path: PathKind = 'lan',
    peerA = 'a',
    peerB = 'b',
  ): [MemoryTransport, MemoryTransport] {
    const a = new MemoryTransport(path, peerB);
    const b = new MemoryTransport(path, peerA);
    a.partner = b;
    b.partner = a;
    // 双方立即就绪
    queueMicrotask(() => {
      a.markOpen();
      b.markOpen();
    });
    return [a, b];
  }

  protected writeNow(frame: Uint8Array): boolean {
    if (this.destroyed || this.broken) return false;
    if (Math.random() < this.dropRate) {
      // 丢包：字节仍计入发送统计，但不交付
      this.accountOut(frame.length);
      return true;
    }
    this.accountOut(frame.length);
    const copy = frame.slice();
    const target = this.partner;
    if (target === null) return false;
    const deliver = (): void => {
      if (!target['closed']) target.deliver(copy);
    };
    if (this.latencyMs > 0) setTimeout(deliver, this.latencyMs);
    else queueMicrotask(deliver);
    return true;
  }

  protected shutdown(): void {
    this.destroyed = true;
    const partner = this.partner;
    if (partner !== null && partner.state !== 'closed') {
      // 对端也应感知到断开
      queueMicrotask(() => partner.close('peer closed'));
    }
  }
}
