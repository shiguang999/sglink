import { describe, expect, it } from 'vitest';

import {
  ClipboardBridge,
  hashContent,
  looksSensitive,
  type ClipboardAdapter,
  type ClipboardContent,
} from '../src/clipboard.js';

/** 内存剪贴板，用于测试。 */
class MemoryClipboard implements ClipboardAdapter {
  current: ClipboardContent | null = null;
  writes = 0;

  async read(): Promise<ClipboardContent | null> {
    return this.current;
  }

  async write(content: ClipboardContent): Promise<void> {
    this.current = content;
    this.writes += 1;
  }
}

function bridge(adapter: ClipboardAdapter, overrides: Record<string, unknown> = {}) {
  return new ClipboardBridge(adapter, {
    localId: 'device-a',
    pollIntervalMs: 10_000, // 测试里手动调用 snapshot，不靠轮询
    ...overrides,
  });
}

describe('敏感内容判定', () => {
  it('识别典型的密码形态', () => {
    expect(looksSensitive('abc123')).toBe(true);
    expect(looksSensitive('Passw0rd')).toBe(true);
    expect(looksSensitive('123-456')).toBe(true);
  });

  it('不误判普通文本', () => {
    expect(looksSensitive('hello world')).toBe(false); // 有空格
    expect(looksSensitive('这是一段中文')).toBe(false);
    expect(looksSensitive('')).toBe(false);
    expect(looksSensitive('abcdefgh')).toBe(false); // 无数字
    expect(looksSensitive('a'.repeat(200))).toBe(false); // 过长
  });

  it('不误判 URL 与长文本', () => {
    expect(looksSensitive('https://example.com/path?q=1')).toBe(false);
  });
});

describe('内容哈希', () => {
  it('相同内容哈希一致', () => {
    const a = { kind: 'text' as const, data: 'hello' };
    expect(hashContent(a)).toBe(hashContent(a));
  });

  it('不同类型或内容哈希不同', () => {
    expect(hashContent({ kind: 'text', data: 'x' })).not.toBe(
      hashContent({ kind: 'image', data: 'x' }),
    );
    expect(hashContent({ kind: 'text', data: 'x' })).not.toBe(
      hashContent({ kind: 'text', data: 'y' }),
    );
  });
});

describe('ClipboardBridge', () => {
  it('把本地文本变成推送体', async () => {
    const adapter = new MemoryClipboard();
    adapter.current = { kind: 'text', data: '复制的内容' };
    const b = bridge(adapter);

    const push = await b.snapshot();
    expect(push).not.toBeNull();
    expect(push!.kind).toBe('text');
    expect(push!.data).toBe('复制的内容');
    expect(push!.origin).toBe('device-a');
    expect(push!.hash).toBe(hashContent({ kind: 'text', data: '复制的内容' }));
  });

  it('空剪贴板不产生推送', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter);
    expect(await b.snapshot()).toBeNull();
  });

  it('过滤疑似密码（PRD FR-6.5）', async () => {
    const adapter = new MemoryClipboard();
    adapter.current = { kind: 'text', data: 'MyP4ssw0rd' };
    const b = bridge(adapter);

    const filtered = new Promise<string>((resolve) => b.once('filtered', resolve));
    const push = await b.snapshot();
    expect(push).toBeNull();
    expect(await filtered).toContain('密码');
  });

  it('显式开启后可同步敏感内容', async () => {
    const adapter = new MemoryClipboard();
    adapter.current = { kind: 'text', data: 'MyP4ssw0rd' };
    const b = bridge(adapter, { syncSensitive: true });
    const push = await b.snapshot();
    expect(push).not.toBeNull();
  });

  it('图片可关闭同步', async () => {
    const adapter = new MemoryClipboard();
    adapter.current = { kind: 'image', data: 'base64data' };
    const b = bridge(adapter, { syncImages: false });
    expect(await b.snapshot()).toBeNull();
  });

  it('超限内容被过滤', async () => {
    const adapter = new MemoryClipboard();
    adapter.current = { kind: 'text', data: 'x'.repeat(2000) };
    const b = bridge(adapter, { maxBytes: 100 });
    expect(await b.snapshot()).toBeNull();
  });

  it('应用对端内容并抑制回环', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter);

    const applied = new Promise<void>((resolve) => b.once('applied', () => resolve()));
    const ok = await b.apply({
      kind: 'text',
      data: '来自对端',
      hash: hashContent({ kind: 'text', data: '来自对端' }),
      size: 12,
      origin: 'device-b',
    });
    expect(ok).toBe(true);
    await applied;
    expect(adapter.current?.data).toBe('来自对端');

    // 立刻快照：不应把刚写入的内容当成"本地新变化"推回去
    expect(await b.snapshot()).toBeNull();
  });

  it('忽略自己发出的内容（origin 回环）', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter);
    const ok = await b.apply({
      kind: 'text',
      data: 'x',
      hash: 'h',
      size: 1,
      origin: 'device-a', // 就是自己
    });
    expect(ok).toBe(false);
    expect(adapter.writes).toBe(0);
  });

  it('轮询检测到新内容后发出 push', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter, { pollIntervalMs: 20 });
    const pushed = new Promise<string>((resolve) =>
      b.once('push', (body) => resolve(body.data)),
    );
    b.start();
    adapter.current = { kind: 'text', data: '轮询发现' };
    expect(await pushed).toBe('轮询发现');
    b.stop();
  });

  it('相同内容不重复推送', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter, { pollIntervalMs: 20 });
    let count = 0;
    b.on('push', () => {
      count += 1;
    });
    b.start();
    adapter.current = { kind: 'text', data: 'stable' };
    await new Promise((r) => setTimeout(r, 120));
    b.stop();
    expect(count).toBe(1);
  });

  it('stop 后不再轮询', async () => {
    const adapter = new MemoryClipboard();
    const b = bridge(adapter, { pollIntervalMs: 20 });
    let count = 0;
    b.on('push', () => {
      count += 1;
    });
    b.start();
    b.stop();
    adapter.current = { kind: 'text', data: 'after stop' };
    await new Promise((r) => setTimeout(r, 80));
    expect(count).toBe(0);
  });
});
