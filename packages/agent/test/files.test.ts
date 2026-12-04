import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import {
  DEFAULT_CHUNK_SIZE,
  FileReceiver,
  FileSender,
  blake3File,
  sanitizeName,
} from '../src/files.js';

let dir: string;

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'sglink-files-'));
});

afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

describe('文件名净化', () => {
  it('去掉路径分隔符', () => {
    expect(sanitizeName('../../etc/passwd')).toBe('.._.._etc_passwd');
    // 'C:\Windows\system32\x.dll'：冒号被删，反斜杠各变一个下划线
    expect(sanitizeName('C:\\Windows\\system32\\x.dll')).toBe('C_Windows_system32_x.dll');
  });

  it('去掉控制字符与非法字符', () => {
    expect(sanitizeName('a\u0000b')).toBe('ab');
    expect(sanitizeName('a<b>c:d"e|f?g*h')).toBe('abcdefgh');
  });

  it('限制长度', () => {
    expect(sanitizeName('x'.repeat(500)).length).toBe(200);
  });

  it('保留中文与空格', () => {
    expect(sanitizeName('我的 文件.txt')).toBe('我的 文件.txt');
  });
});

describe('文件摘要', () => {
  it('相同内容摘要一致', async () => {
    const a = join(dir, 'a.bin');
    const b = join(dir, 'b.bin');
    await writeFile(a, 'hello world');
    await writeFile(b, 'hello world');
    expect(await blake3File(a)).toBe(await blake3File(b));
  });

  it('不同内容摘要不同', async () => {
    const a = join(dir, 'a.bin');
    const b = join(dir, 'b.bin');
    await writeFile(a, 'hello');
    await writeFile(b, 'world');
    expect(await blake3File(a)).not.toBe(await blake3File(b));
  });

  it('摘要为十六进制且长度固定', async () => {
    const path = join(dir, 'x.bin');
    await writeFile(path, 'data');
    const digest = await blake3File(path);
    expect(digest).toMatch(/^[0-9a-f]+$/);
    expect(digest.length).toBe(64); // BLAKE3 默认 32 字节
  });
});

describe('文件传输', () => {
  it('完整传输一个小文件', async () => {
    const source = join(dir, 'source.txt');
    const content = '这是一个测试文件的内容。'.repeat(100);
    await writeFile(source, content);

    const sender = await FileSender.open(source, 'tx-1');
    expect(sender.offer.size).toBe(Buffer.byteLength(content));
    expect(sender.offer.name).toBe('source.txt');
    expect(sender.chunkCount).toBe(1);

    const downloadDir = join(dir, 'downloads');
    const receiver = new FileReceiver({ downloadDir });
    const accept = await receiver.offer(sender.offer);
    expect(accept).not.toBeNull();

    const chunk = await sender.readChunk(0);
    expect(chunk).not.toBeNull();
    await receiver.chunk('tx-1', 0, chunk!);

    const ok = await receiver.done('tx-1', sender.offer.digest!);
    expect(ok).toBe(true);

    const received = await readFile(join(downloadDir, 'source.txt'), 'utf8');
    expect(received).toBe(content);
  });

  it('多块文件按序重组', async () => {
    const source = join(dir, 'big.bin');
    // 3.5 个块大小
    const size = DEFAULT_CHUNK_SIZE * 3 + 1234;
    const data = Buffer.alloc(size);
    for (let i = 0; i < size; i++) data[i] = i & 0xff;
    await writeFile(source, data);

    const sender = await FileSender.open(source, 'tx-2');
    expect(sender.chunkCount).toBe(4);

    const downloadDir = join(dir, 'downloads');
    const receiver = new FileReceiver({ downloadDir });
    await receiver.offer(sender.offer);

    for (let i = 0; i < sender.chunkCount; i++) {
      const chunk = await sender.readChunk(i);
      expect(chunk).not.toBeNull();
      const ok = await receiver.chunk('tx-2', i, chunk!);
      expect(ok, `chunk ${i}`).toBe(true);
    }
    expect(await receiver.done('tx-2', sender.offer.digest!)).toBe(true);

    const received = await readFile(join(downloadDir, 'big.bin'));
    expect(received.length).toBe(size);
    expect(received.equals(data)).toBe(true);
  });

  it('拒绝乱序的块', async () => {
    const source = join(dir, 'x.bin');
    await writeFile(source, Buffer.alloc(DEFAULT_CHUNK_SIZE * 3));
    const sender = await FileSender.open(source, 'tx-3');
    const receiver = new FileReceiver({ downloadDir: join(dir, 'dl') });
    await receiver.offer(sender.offer);

    const chunk1 = await sender.readChunk(1);
    // 先发第 1 块（应期望第 0 块）
    const ok = await receiver.chunk('tx-3', 1, chunk1!);
    expect(ok).toBe(false);
  });

  it('摘要不匹配时拒绝并清理临时文件', async () => {
    const source = join(dir, 'x.txt');
    await writeFile(source, 'original content');
    const sender = await FileSender.open(source, 'tx-4');
    const downloadDir = join(dir, 'dl');
    const receiver = new FileReceiver({ downloadDir });
    await receiver.offer(sender.offer);

    const chunk = await sender.readChunk(0);
    await receiver.chunk('tx-4', 0, chunk!);

    const failed = new Promise<string>((resolve) => receiver.once('failed', (_t, r) => resolve(r)));
    const ok = await receiver.done('tx-4', 'deadbeef'.repeat(8));
    expect(ok).toBe(false);
    expect(await failed).toContain('摘要不匹配');

    // 临时文件应被清理
    await expect(readFile(join(downloadDir, 'x.txt.part'))).rejects.toThrow();
  });

  it('同名文件自动重命名，不覆盖已有文件', async () => {
    const downloadDir = join(dir, 'dl');
    const receiver = new FileReceiver({ downloadDir });

    // 第一次
    const first = join(dir, 'a.txt');
    await writeFile(first, 'first');
    const sender1 = await FileSender.open(first, 'tx-5a');
    await receiver.offer(sender1.offer);
    await receiver.chunk('tx-5a', 0, (await sender1.readChunk(0))!);
    await receiver.done('tx-5a', sender1.offer.digest!);

    // 第二次同名
    const second = join(dir, 'sub', 'a.txt');
    await rm(join(dir, 'sub'), { recursive: true, force: true });
    const { mkdir } = await import('node:fs/promises');
    await mkdir(join(dir, 'sub'), { recursive: true });
    await writeFile(second, 'second');
    const sender2 = await FileSender.open(second, 'tx-5b');
    await receiver.offer(sender2.offer);
    await receiver.chunk('tx-5b', 0, (await sender2.readChunk(0))!);
    await receiver.done('tx-5b', sender2.offer.digest!);

    expect(await readFile(join(downloadDir, 'a.txt'), 'utf8')).toBe('first');
    expect(await readFile(join(downloadDir, 'a (1).txt'), 'utf8')).toBe('second');
  });

  it('acceptOffer 策略可拒绝传输', async () => {
    const source = join(dir, 'x.txt');
    await writeFile(source, 'data');
    const sender = await FileSender.open(source, 'tx-6');
    const receiver = new FileReceiver({
      downloadDir: join(dir, 'dl'),
      acceptOffer: () => false,
    });
    expect(await receiver.offer(sender.offer)).toBeNull();
  });

  it('空文件也能传输', async () => {
    const source = join(dir, 'empty.txt');
    await writeFile(source, '');
    const sender = await FileSender.open(source, 'tx-7');
    expect(sender.offer.size).toBe(0);
    expect(sender.chunkCount).toBe(0);

    const downloadDir = join(dir, 'dl');
    const receiver = new FileReceiver({ downloadDir });
    await receiver.offer(sender.offer);
    expect(await receiver.done('tx-7', sender.offer.digest!)).toBe(true);
    expect(await readFile(join(downloadDir, 'empty.txt'), 'utf8')).toBe('');
  });

  it('进度事件包含正确比例', async () => {
    const source = join(dir, 'p.bin');
    await writeFile(source, Buffer.alloc(DEFAULT_CHUNK_SIZE * 2));
    const sender = await FileSender.open(source, 'tx-8');
    const receiver = new FileReceiver({ downloadDir: join(dir, 'dl') });
    await receiver.offer(sender.offer);

    const ratios: number[] = [];
    receiver.on('progress', (p) => ratios.push(p.ratio));

    for (let i = 0; i < sender.chunkCount; i++) {
      await receiver.chunk('tx-8', i, (await sender.readChunk(i))!);
    }
    expect(ratios.length).toBe(2);
    expect(ratios[0]).toBeCloseTo(0.5, 1);
    expect(ratios[1]).toBeCloseTo(1, 1);
  });
});
