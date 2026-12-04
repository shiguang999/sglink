/**
 * 路径管理（PRD FR-2.1 / FR-2.2 / FR-2.4）。
 *
 * 负责"用哪条路"以及"路断了怎么办"：
 *
 * - **选择**：同时尝试局域网、直连、中继，谁先连上且优先级高就用谁；
 *   一段时间内更优路径连上了，就平滑切换过去。
 * - **切换不重建会话**：{@link PathManager} 只换底层 `Transport`，
 *   会话层的加密密钥与序列号都不受影响——上层感知到的只是"某几帧延迟变高"。
 * - **降级**：当前路径断开时，按优先级依次尝试剩余路径；全失败才报错。
 *
 * 与 nectarlink 的 `ConnectionPath::{Lan, Usb, Relay}` 同构，但额外实现
 * 了"更优路径晚到时的升级"，这是 PRD FR-2.2 与 AC-3 的关键。
 */

import { EventEmitter } from 'node:events';

import {
  PATH_PRIORITY,
  PathKind,
  Transport,
  TransportError,
  describePath,
} from './transport.js';

/** 一条候选路径。 */
export interface PathCandidate {
  kind: PathKind;
  /** 建立连接；失败请抛 {@link TransportError}。 */
  connect(): Promise<Transport>;
  /** 人类可读的地址（用于日志与 UI）。 */
  label: string;
}

export interface PathManagerEvents {
  /** 一条路径已就绪并成为当前路径。 */
  path: [kind: PathKind, transport: Transport];
  /** 当前路径断开，正在切换。 */
  lost: [kind: PathKind, reason: string];
  /** 所有路径都失败。 */
  exhausted: [errors: Error[]];
  /** 收到数据（来自当前路径）。 */
  data: [frame: Uint8Array];
}

export interface PathManagerOptions {
  /** 候选路径，按期望优先级排列（内部会再按 PATH_PRIORITY 排序）。 */
  candidates: PathCandidate[];
  /**
   * 是否在连上低优先级路径后，继续尝试更高优先级路径并升级。
   * 默认 true（PRD FR-2.4「稳定后自动切直连」）。
   */
  allowUpgrade?: boolean;
  /** 升级探测的超时，默认 6 秒。 */
  upgradeTimeoutMs?: number;
}

/** 路径管理器。 */
export class PathManager extends EventEmitter<PathManagerEvents> {
  private readonly candidates: PathCandidate[];
  private readonly allowUpgrade: boolean;
  private readonly upgradeTimeoutMs: number;

  private current: Transport | null = null;
  private currentKind: PathKind | null = null;
  private disposed = false;
  /** 正在进行的升级探测，避免重复发起。 */
  private upgrading = false;

  constructor(options: PathManagerOptions) {
    super();
    this.candidates = [...options.candidates].sort(
      (a, b) => PATH_PRIORITY[a.kind] - PATH_PRIORITY[b.kind],
    );
    this.allowUpgrade = options.allowUpgrade ?? true;
    this.upgradeTimeoutMs = options.upgradeTimeoutMs ?? 6_000;
  }

  /** 当前路径类型；未连上时为 null。 */
  get kind(): PathKind | null {
    return this.currentKind;
  }

  /** 当前通道。 */
  get transport(): Transport | null {
    return this.current;
  }

  /**
   * 建立连接：并发尝试所有路径，取最先成功且优先级最高者。
   *
   * 并发而非串行，是因为中继往往比局域网慢但比"等局域网超时"快；
   * 串行会让跨网首连时间翻倍（PRD NFR-5 要求直连 ≤5s、中继 ≤8s）。
   */
  async connect(): Promise<Transport> {
    if (this.current !== null) return this.current;

    const attempts = this.candidates.map(async (candidate) => {
      const transport = await candidate.connect();
      return { candidate, transport };
    });

    // 等第一个成功；其余成功的通道若优先级更低则关闭，更高则升级。
    const settled = await firstSuccess(attempts);
    if (this.disposed) {
      settled.transport.close('disposed');
      throw new TransportError('path manager disposed', 'closed', false);
    }

    this.adopt(settled.candidate, settled.transport);
    if (this.allowUpgrade) this.maybeUpgrade();
    return settled.transport;
  }

  /** 通过当前路径发送。 */
  send(frame: Uint8Array): boolean {
    return this.current?.send(frame) ?? false;
  }

  /** 主动断开并释放。 */
  dispose(): void {
    this.disposed = true;
    this.current?.close('disposed');
    this.current = null;
    this.currentKind = null;
  }

  /** 采纳一条通道，接管其事件。 */
  private adopt(candidate: PathCandidate, transport: Transport): void {
    this.current?.removeAllListeners();
    this.current = transport;
    this.currentKind = candidate.kind;

    transport.on('data', (frame) => this.emit('data', frame));
    transport.on('close', (reason) => {
      if (this.current !== transport) return;
      const kind = candidate.kind;
      this.current = null;
      this.currentKind = null;
      this.emit('lost', kind, reason);
      if (!this.disposed) void this.fallback(kind, reason);
    });
    transport.on('error', () => {
      // 错误后 close 事件会跟上，统一在 close 里处理，避免重复切换。
    });

    this.emit('path', candidate.kind, transport);
  }

  /**
   * 当前路径断开后的降级。
   *
   * 只尝试"比当前更差"的路径：更优路径刚断说明它不可用，再试只会拖慢恢复。
   */
  private async fallback(lostKind: PathKind, reason: string): Promise<void> {
    const lostPriority = PATH_PRIORITY[lostKind];
    const remaining = this.candidates.filter((c) => PATH_PRIORITY[c.kind] > lostPriority);
    const errors: Error[] = [];

    for (const candidate of remaining) {
      if (this.disposed) return;
      try {
        const transport = await candidate.connect();
        if (this.disposed) {
          transport.close('disposed');
          return;
        }
        this.adopt(candidate, transport);
        // 降级成功后，仍可尝试回到更优路径
        if (this.allowUpgrade) this.maybeUpgrade();
        return;
      } catch (e) {
        errors.push(e as Error);
      }
    }

    this.emit(
      'exhausted',
      errors.length > 0
        ? errors
        : [new TransportError(`${describePath(lostKind)} 断开：${reason}`, 'closed')],
    );
  }

  /**
   * 后台探测更高优先级的路径；连上则切换。
   *
   * 只在当前不是最高优先级时进行，且同一时刻只有一个探测。
   */
  private maybeUpgrade(): void {
    if (this.upgrading || this.currentKind === null) return;
    const currentPriority = PATH_PRIORITY[this.currentKind];
    if (currentPriority === 0) return;

    const better = this.candidates.filter(
      (c) => PATH_PRIORITY[c.kind] < currentPriority,
    );
    if (better.length === 0) return;

    this.upgrading = true;
    const upgrade = async (): Promise<void> => {
      try {
        for (const candidate of better) {
          if (this.disposed || this.current === null) return;
          try {
            const transport = await withTimeout(
              candidate.connect(),
              this.upgradeTimeoutMs,
            );
            if (this.disposed || this.current === null) {
              transport.close('disposed');
              return;
            }
            // 只有在当前仍比它差时才切换（期间可能已经切换过）
            if (
              this.currentKind !== null &&
              PATH_PRIORITY[candidate.kind] < PATH_PRIORITY[this.currentKind]
            ) {
              this.adopt(candidate, transport);
            } else {
              transport.close('not needed');
            }
            return;
          } catch {
            // 该路径不可用，试下一个更优路径
          }
        }
      } finally {
        this.upgrading = false;
      }
    };
    void upgrade();
  }
}

/** 等第一个成功的结果，其余成功者关闭。 */
async function firstSuccess<T extends { transport: Transport }>(
  attempts: Array<Promise<T>>,
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const errors: Error[] = [];
    let remaining = attempts.length;
    let settled = false;

    for (const attempt of attempts) {
      attempt.then(
        (value) => {
          if (settled) {
            // 迟到的成功通道直接关掉，避免泄漏
            value.transport.close('redundant');
            return;
          }
          settled = true;
          resolve(value);
        },
        (error: Error) => {
          errors.push(error);
          remaining -= 1;
          if (remaining === 0 && !settled) {
            settled = true;
            reject(
              new TransportError(
                `所有连接路径均失败：${errors.map((e) => e.message).join('；')}`,
                'connect-failed',
              ),
            );
          }
        },
      );
    }
  });
}

/** 给 Promise 加超时。 */
export function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new TransportError(`timed out after ${ms}ms`, 'timeout'));
    }, ms);
    timer.unref?.();
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error as Error);
      },
    );
  });
}
