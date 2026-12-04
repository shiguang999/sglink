/**
 * 文件传输（PRD FR-5.1）。
 *
 * 设计参考 RustDesk 的三段式（元数据 → 块 → 确认）与 LocalSend 的
 * "逐文件 token + 摘要校验"，但简化为适合本协议的形式：
 *
 * ```
 * 发送方                                    接收方
 * file.offer {transfer, name, size, digest, chunkSize}
 *                    ──────────────────────►
 *                                          检查磁盘空间、决定接受
 *                    ◄──── file.accept {transfer, offset}
 *                                           （offset 支持断点续传）
 * 流块（streamId=文件流）逐块发送
 * file.done {transfer, digest}
 *                    ──────────────────────►
 *                                          校验摘要，落盘
 * ```
 *
 * 为什么摘要放在最后而不是边传边校验：BLAKE3 需要完整数据才能算。
 * 但接收方可以在写入时增量计算，收到 `done` 时比对，不匹配就删除。
 */

import { EventEmitter } from 'node:events';
import { createWriteStream, type WriteStream } from 'node:fs';
import { mkdir, open, rename, rm, stat } from 'node:fs/promises';
import { dirname, join } from 'node:path';

import { FileAcceptBody, FileChunkBody, FileDoneBody, FileOfferBody } from '@sglink/protocol';

/** 默认分块大小：64 KiB。足够小以保持交互性，足够大以减少开销。 */
export const DEFAULT_CHUNK_SIZE = 64 * 1024;

/** 传输状态。 */
export type TransferState =
  | 'offered'
  | 'accepted'
  | 'transferring'
  | 'verifying'
  | 'completed'
  | 'failed'
  | 'cancelled';

/** 传输进度。 */
export interface TransferProgress {
  transfer: string;
  name: string;
  /** 总字节数。 */
  total: number;
  /** 已传输字节数。 */
  transferred: number;
  /** 0..1。 */
  ratio: number;
  /** 每秒字节数。 */
  bytesPerSecond: number;
  state: TransferState;
}

export interface FileReceiverEvents {
  progress: [progress: TransferProgress];
  completed: [transfer: string, path: string];
  failed: [transfer: string, reason: string];
}

/** 接收方的一次传输。 */
interface IncomingTransfer {
  offer: FileOfferBody;
  targetPath: string;
  partPath: string;
  /** 已写入字节数。 */
  written: number;
  /** 期望的下一块序号。 */
  nextIndex: number;
  startedAt: number;
  state: TransferState;
}

export interface FileReceiverOptions {
  /** 落盘目录。 */
  downloadDir: string;
  /** 同名文件处理：`rename` 追加序号，`overwrite` 覆盖，默认 `rename`。 */
  onConflict?: 'rename' | 'overwrite';
  /** 是否允许接收（策略钩子，PRD FR-6.6）。 */
  acceptOffer?: (offer: FileOfferBody) => boolean | Promise<boolean>;
}

/**
 * 文件接收器。
 *
 * 与 `Session` 解耦：它只负责"元数据 + 字节"的处理，网络由调用方接。
 */
export class FileReceiver extends EventEmitter<FileReceiverEvents> {
  private readonly transfers = new Map<string, IncomingTransfer>();
  private readonly options: FileReceiverOptions;

  constructor(options: FileReceiverOptions) {
    super();
    this.options = options;
  }

  /** 当前所有传输的进度。 */
  get progress(): TransferProgress[] {
    const now = Date.now();
    return [...this.transfers.values()].map((t) => ({
      transfer: t.offer.transfer,
      name: t.offer.name,
      total: t.offer.size,
      transferred: t.written,
      ratio: t.offer.size === 0 ? 1 : t.written / t.offer.size,
      bytesPerSecond:
        t.written === 0 ? 0 : t.written / Math.max(0.001, (now - t.startedAt) / 1000),
      state: t.state,
    }));
  }

  /**
   * 处理 `file.offer`，返回应回的 `file.accept` 或 null（拒绝）。
   */
  async offer(body: FileOfferBody): Promise<FileAcceptBody | null> {
    if (this.transfers.has(body.transfer)) {
      return null; // 重复的传输标识
    }
    if (this.options.acceptOffer !== undefined) {
      const allowed = await this.options.acceptOffer(body);
      if (!allowed) return null;
    }
    // 文件名安全：只取 basename，防止 `../` 路径穿越
    const safeName = sanitizeName(body.name);
    if (safeName.length === 0) return null;

    await mkdir(this.options.downloadDir, { recursive: true });
    const targetPath = await this.uniquePath(this.options.downloadDir, safeName);
    const partPath = `${targetPath}.part`;

    this.transfers.set(body.transfer, {
      offer: body,
      targetPath,
      partPath,
      written: 0,
      nextIndex: 0,
      startedAt: Date.now(),
      state: 'accepted',
    });

    return { transfer: body.transfer, offset: 0 };
  }

  /**
   * 处理一个数据块。
   *
   * @param transfer 传输标识
   * @param index    块序号（必须连续）
   * @param data     块数据
   */
  async chunk(transfer: string, index: number, data: Uint8Array): Promise<boolean> {
    const state = this.transfers.get(transfer);
    if (state === undefined) return false;
    if (state.state !== 'accepted' && state.state !== 'transferring') return false;
    if (index !== state.nextIndex) {
      this.fail(transfer, `块序号不连续：期望 ${state.nextIndex}，收到 ${index}`);
      return false;
    }

    state.state = 'transferring';
    state.nextIndex += 1;
    state.written += data.length;

    try {
      await appendFile(state.partPath, data);
    } catch (e) {
      this.fail(transfer, `写入失败：${(e as Error).message}`);
      return false;
    }

    this.emit('progress', this.progressOf(state));
    return true;
  }

  /**
   * 处理 `file.done`：校验摘要并落盘。
   *
   * @param transfer 传输标识
   * @param digest   发送方计算的 BLAKE3 十六进制摘要
   */
  async done(transfer: string, digest: string): Promise<boolean> {
    const state = this.transfers.get(transfer);
    if (state === undefined) return false;

    state.state = 'verifying';
    try {
      // 空文件不会产生任何块，因此 `.part` 从未被创建；先确保它存在，
      // 否则摘要校验会因 ENOENT 失败。
      await ensureFile(state.partPath);
      const actual = await blake3File(state.partPath);
      if (actual !== digest) {
        await rm(state.partPath, { force: true });
        this.fail(transfer, `摘要不匹配：期望 ${digest}，实际 ${actual}`);
        return false;
      }
      // 原子重命名：`.part` → 最终文件
      await rename(state.partPath, state.targetPath);
      state.state = 'completed';
      this.transfers.delete(transfer);
      this.emit('completed', transfer, state.targetPath);
      return true;
    } catch (e) {
      await rm(state.partPath, { force: true });
      this.fail(transfer, `校验失败：${(e as Error).message}`);
      return false;
    }
  }

  /** 取消一个传输并清理临时文件。 */
  async cancel(transfer: string, reason: string): Promise<void> {
    const state = this.transfers.get(transfer);
    if (state === undefined) return;
    this.transfers.delete(transfer);
    await rm(state.partPath, { force: true });
    this.emit('failed', transfer, reason);
  }

  /** 丢弃所有传输并清理临时文件。 */
  async dispose(): Promise<void> {
    for (const [, state] of this.transfers) {
      await rm(state.partPath, { force: true });
    }
    this.transfers.clear();
  }

  private fail(transfer: string, reason: string): void {
    const state = this.transfers.get(transfer);
    if (state !== undefined) {
      state.state = 'failed';
      this.transfers.delete(transfer);
    }
    this.emit('failed', transfer, reason);
  }

  private progressOf(state: IncomingTransfer): TransferProgress {
    const now = Date.now();
    return {
      transfer: state.offer.transfer,
      name: state.offer.name,
      total: state.offer.size,
      transferred: state.written,
      ratio: state.offer.size === 0 ? 1 : state.written / state.offer.size,
      bytesPerSecond: state.written / Math.max(0.001, (now - state.startedAt) / 1000),
      state: state.state,
    };
  }

  /** 避免覆盖：同名时追加 ` (1)`、` (2)`… */
  private async uniquePath(dir: string, name: string): Promise<string> {
    if (this.options.onConflict === 'overwrite') return join(dir, name);
    const dot = name.lastIndexOf('.');
    const stem = dot > 0 ? name.slice(0, dot) : name;
    const ext = dot > 0 ? name.slice(dot) : '';
    for (let i = 0; i < 1000; i++) {
      const candidate = join(dir, i === 0 ? name : `${stem} (${i})${ext}`);
      try {
        await stat(candidate);
      } catch {
        return candidate;
      }
    }
    return join(dir, `${stem}-${Date.now()}${ext}`);
  }
}

/**
 * 文件发送器。
 *
 * 只负责"读文件 + 切块"，网络发送由调用方驱动。
 */
export class FileSender {
  private constructor(
    readonly offer: FileOfferBody,
    private readonly path: string,
  ) {}

  /**
   * 准备发送一个文件。
   *
   * @param path        本地路径
   * @param transfer    传输标识（由调用方生成，需双方一致）
   * @param chunkSize   分块大小
   */
  static async open(
    path: string,
    transfer: string,
    chunkSize: number = DEFAULT_CHUNK_SIZE,
  ): Promise<FileSender> {
    const info = await stat(path);
    if (!info.isFile()) throw new Error(`不是普通文件：${path}`);
    const digest = await blake3File(path);
    const sender = new FileSender(
      {
        transfer,
        name: path.split(/[\\/]/).pop() ?? 'file',
        size: info.size,
        digest,
        chunkSize,
      },
      path,
    );
    return sender;
  }

  /** 读第 `index` 块；返回 null 表示已到文件末尾。 */
  async readChunk(index: number): Promise<Uint8Array | null> {
    const { chunkSize, size } = this.offer;
    const start = index * chunkSize;
    if (start >= size) return null;
    const length = Math.min(chunkSize, size - start);
    const buffer = new Uint8Array(length);
    const handle = await open(this.path, 'r');
    try {
      await handle.read(buffer, 0, length, start);
    } finally {
      await handle.close();
    }
    return buffer;
  }

  /** 总块数。 */
  get chunkCount(): number {
    return Math.ceil(this.offer.size / this.offer.chunkSize);
  }

  /** 构造块元信息。 */
  chunkBody(index: number, size: number): FileChunkBody {
    return { transfer: this.offer.transfer, index, size };
  }
}

/** 计算文件的 BLAKE3 摘要（十六进制）。 */
export async function blake3File(path: string): Promise<string> {
  const { createReadStream } = await import('node:fs');
  const { blake3 } = await import('@noble/hashes/blake3.js');
  const hash = blake3.create({});
  const stream = createReadStream(path);
  for await (const chunk of stream) hash.update(chunk as Uint8Array);
  return Buffer.from(hash.digest()).toString('hex');
}

/** 文件名净化：去掉路径分隔符与控制字符。 */
export function sanitizeName(name: string): string {
  return name
    .replace(/[\\/]/g, '_')
    .replace(/[\u0000-\u001f<>:"|?*]/g, '')
    .trim()
    .slice(0, 200);
}
/** 追加写入。 */
async function appendFile(path: string, data: Uint8Array): Promise<void> {
  const handle = await open(path, 'a');
  try {
    await handle.write(data);
  } finally {
    await handle.close();
  }
}

/** 确保文件存在（不存在则创建空文件）。 */
async function ensureFile(path: string): Promise<void> {
  const handle = await open(path, 'a');
  await handle.close();
}
