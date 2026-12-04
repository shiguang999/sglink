/**
 * 剪贴板同步（PRD FR-5.2）。
 *
 * 三个必须处理的问题：
 *
 * 1. **回环**：A 把内容推给 B，B 写入本地剪贴板，B 的"剪贴板变了"事件又会
 *    把同一内容推回 A。用内容哈希 + origin 字段双重抑制。
 * 2. **敏感内容**：密码管理器会把密码放进剪贴板。默认**不同步**看起来像密码的
 *    内容（FR-6.5），并且完全不进历史。
 * 3. **去重**：同一内容反复复制（例如某些应用每秒重写剪贴板）不应反复发送。
 *
 * 本模块与具体平台解耦：读取/写入剪贴板由调用方注入，这样 Node、Electron、
 * 浏览器都能复用同一套判定逻辑。
 */

import { EventEmitter } from 'node:events';
import { createHash } from 'node:crypto';

import { ClipPushBody } from '@sglink/protocol';

/** 剪贴板内容提供者（平台实现）。 */
export interface ClipboardAdapter {
  /** 读取当前剪贴板；不支持的类型返回 null。 */
  read(): Promise<ClipboardContent | null>;
  /** 写入剪贴板。 */
  write(content: ClipboardContent): Promise<void>;
}

/** 剪贴板内容。 */
export interface ClipboardContent {
  kind: 'text' | 'image';
  /** 文本，或图片的 base64。 */
  data: string;
}

export interface ClipboardBridgeEvents {
  /** 本地剪贴板变化，需要同步给对端。 */
  push: [body: ClipPushBody];
  /** 对端内容已写入本地。 */
  applied: [body: ClipPushBody];
  /** 内容被过滤（敏感/不支持）。 */
  filtered: [reason: string];
  /** 错误。 */
  error: [error: Error];
}

export interface ClipboardBridgeOptions {
  /** 本机标识，用于 origin 回环抑制。 */
  localId: string;
  /** 轮询间隔（毫秒），默认 800。 */
  pollIntervalMs?: number;
  /** 是否同步图片，默认 true。 */
  syncImages?: boolean;
  /** 是否同步疑似密码，默认 false（PRD FR-6.5）。 */
  syncSensitive?: boolean;
  /** 单条内容最大字节数，默认 1 MiB。 */
  maxBytes?: number;
}

/** 疑似密码的判定（启发式，宁可漏同步也不要泄露）。 */
export function looksSensitive(text: string): boolean {
  if (text.length === 0) return false;
  // 纯数字/字母混合且长度在 6..64 之间，且无空格 —— 常见密码形态
  if (text.length <= 64 && !/\s/.test(text)) {
    const hasDigit = /[0-9]/.test(text);
    const hasLetter = /[a-zA-Z]/.test(text);
    const hasSymbol = /[^a-zA-Z0-9]/.test(text);
    if (hasDigit && hasLetter && !hasSymbol) return true;
    if (hasDigit && hasSymbol && !hasLetter) return true;
  }
  return false;
}

/**
 * 剪贴板同步桥。
 */
export class ClipboardBridge extends EventEmitter<ClipboardBridgeEvents> {
  private readonly adapter: ClipboardAdapter;
  private readonly options: Required<Omit<ClipboardBridgeOptions, 'localId'>> & {
    localId: string;
  };
  private timer: NodeJS.Timeout | null = null;
  /** 最近一次已知内容哈希，用于去重。 */
  private lastHash = '';
  /** 最近一次由对端写入的哈希，用于抑制回环。 */
  private lastRemoteHash = '';
  /** 最近一次对端写入的时间。 */
  private lastRemoteAt = 0;

  constructor(adapter: ClipboardAdapter, options: ClipboardBridgeOptions) {
    super();
    this.adapter = adapter;
    this.options = {
      localId: options.localId,
      pollIntervalMs: options.pollIntervalMs ?? 800,
      syncImages: options.syncImages ?? true,
      syncSensitive: options.syncSensitive ?? false,
      maxBytes: options.maxBytes ?? 1024 * 1024,
    };
  }

  /** 开始轮询本地剪贴板。 */
  start(): void {
    if (this.timer !== null) return;
    this.timer = setInterval(() => void this.poll(), this.options.pollIntervalMs);
    this.timer.unref?.();
    // 立即读一次，记录基线
    void this.poll();
  }

  /** 停止轮询。 */
  stop(): void {
    if (this.timer !== null) clearInterval(this.timer);
    this.timer = null;
  }

  /**
   * 把对端推来的内容写入本地剪贴板。
   *
   * 会记住该内容的哈希，避免下一次轮询把它当成"本地变化"推回去。
   */
  async apply(body: ClipPushBody): Promise<boolean> {
    // 自己发出去的内容回来了，忽略
    if (body.origin === this.options.localId) return false;
    if (body.kind === 'image' && !this.options.syncImages) return false;

    this.lastRemoteHash = body.hash;
    this.lastRemoteAt = Date.now();
    this.lastHash = body.hash;

    try {
      await this.adapter.write({ kind: body.kind, data: body.data });
      this.emit('applied', body);
      return true;
    } catch (e) {
      this.emit('error', e as Error);
      return false;
    }
  }

  /**
   * 主动读取本地剪贴板并构造推送体。
   *
   * 与轮询走同一套去重与回环抑制逻辑：刚由对端写入的内容不应被推回去，
   * 否则两台设备会无限来回同步同一条内容。
   */
  async snapshot(): Promise<ClipPushBody | null> {
    const content = await this.adapter.read();
    if (content === null) return null;
    return this.evaluate(content);
  }

  /** 轮询一次。 */
  private async poll(): Promise<void> {
    let content: ClipboardContent | null;
    try {
      content = await this.adapter.read();
    } catch (e) {
      this.emit('error', e as Error);
      return;
    }
    if (content === null) return;

    const push = this.evaluate(content);
    if (push !== null) this.emit('push', push);
  }

  /**
   * 判定一份内容是否应同步，并更新去重状态。
   *
   * @returns 需要推送时返回推送体，否则 null
   */
  private evaluate(content: ClipboardContent): ClipPushBody | null {
    const hash = hashContent(content);

    // 与上次相同：无变化
    if (hash === this.lastHash) return null;

    // 刚由对端写入：抑制回环（2 秒窗口，覆盖轮询延迟）
    if (hash === this.lastRemoteHash && Date.now() - this.lastRemoteAt < 2000) {
      this.lastHash = hash;
      return null;
    }

    const push = this.buildPush(content, hash);
    // 被过滤的内容也记入 lastHash，避免每次轮询都重复判定与重复告警
    this.lastHash = hash;
    return push;
  }

  /** 把内容转成推送体；不合格返回 null。 */
  private buildPush(content: ClipboardContent, knownHash?: string): ClipPushBody | null {
    if (content.kind === 'image' && !this.options.syncImages) {
      this.emit('filtered', '图片同步已关闭');
      return null;
    }
    const size = Buffer.byteLength(content.data, 'utf8');
    if (size > this.options.maxBytes) {
      this.emit('filtered', `内容过大（${size} 字节 > ${this.options.maxBytes}）`);
      return null;
    }
    if (content.kind === 'text' && !this.options.syncSensitive && looksSensitive(content.data)) {
      this.emit('filtered', '疑似密码内容，默认不同步');
      return null;
    }
    return {
      kind: content.kind,
      data: content.data,
      hash: knownHash ?? hashContent(content),
      size,
      origin: this.options.localId,
    };
  }
}

/** 内容哈希：kind + 数据。 */
export function hashContent(content: ClipboardContent): string {
  const hash = createHash('sha256');
  hash.update(content.kind);
  hash.update('\u0000');
  hash.update(content.data);
  return hash.digest('hex');
}
