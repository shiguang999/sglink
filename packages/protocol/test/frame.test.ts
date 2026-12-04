import { describe, expect, it } from 'vitest';

import {
  FrameDecoder,
  FrameError,
  MAX_FRAME_LEN,
  decodeFrame,
  encodeFrame,
  encodeLength,
} from '../src/frame.js';

describe('LEB128 长度前缀', () => {
  it('在边界值上使用正确的字节数', () => {
    const cases: Array<[number, number]> = [
      [0, 1],
      [127, 1],
      [128, 2],
      [16_383, 2],
      [16_384, 3],
      [2_097_151, 3],
      [2_097_152, 4],
    ];
    for (const [len, expectedPrefix] of cases) {
      const prefix: number[] = [];
      encodeLength(len, prefix);
      expect(prefix.length, `len ${len}`).toBe(expectedPrefix);
    }
  });
});

describe('encodeFrame / decodeFrame', () => {
  it('往返任意负载', () => {
    for (const len of [0, 1, 127, 128, 300, 65_535]) {
      const payload = new Uint8Array(len).fill(0xab);
      const frame = encodeFrame(payload);
      const decoded = decodeFrame(frame);
      expect(decoded).not.toBeNull();
      expect(decoded!.consumed).toBe(frame.length);
      expect(Array.from(decoded!.payload)).toEqual(Array.from(payload));
    }
  });

  it('数据不完整时返回 null 而不是抛错', () => {
    const frame = encodeFrame(new TextEncoder().encode('hello'));
    for (let cut = 0; cut < frame.length; cut++) {
      expect(decodeFrame(frame.subarray(0, cut))).toBeNull();
    }
  });

  it('拒绝超过上限的帧', () => {
    expect(() => encodeFrame(new Uint8Array(MAX_FRAME_LEN + 1))).toThrow(FrameError);
    // 构造一个声明超大长度的前缀
    const prefix: number[] = [];
    encodeLength(MAX_FRAME_LEN + 1, prefix);
    expect(() => decodeFrame(new Uint8Array(prefix))).toThrow(FrameError);
  });

  it('拒绝超过 4 字节的长度前缀', () => {
    expect(() => decodeFrame(new Uint8Array([0x80, 0x80, 0x80, 0x80]))).toThrow(
      FrameError,
    );
  });

  it('支持独立的媒体面上限', () => {
    const big = new Uint8Array(2 * 1024 * 1024);
    // 默认上限下拒绝
    expect(() => encodeFrame(big)).toThrow(FrameError);
    // 显式放宽后接受
    const frame = encodeFrame(big, 8 * 1024 * 1024);
    expect(decodeFrame(frame, 8 * 1024 * 1024)!.payload.length).toBe(big.length);
  });
});

describe('FrameDecoder（增量解码）', () => {
  it('一次喂入多帧', () => {
    const decoder = new FrameDecoder();
    const payloads = [
      new TextEncoder().encode('one'),
      new TextEncoder().encode('two'),
      new Uint8Array(0),
      new Uint8Array(500).fill(7),
    ];
    const stream = concat(payloads.map((p) => encodeFrame(p)));
    const frames = decoder.push(stream);
    expect(frames.length).toBe(4);
    expect(new TextDecoder().decode(frames[0])).toBe('one');
    expect(new TextDecoder().decode(frames[1])).toBe('two');
    expect(frames[2]!.length).toBe(0);
    expect(frames[3]!.length).toBe(500);
    expect(decoder.buffered).toBe(0);
  });

  it('逐字节喂入也能正确重组', () => {
    const decoder = new FrameDecoder();
    const payload = new TextEncoder().encode('streaming test payload');
    const stream = encodeFrame(payload);
    const out: Uint8Array[] = [];
    for (const byte of stream) {
      out.push(...decoder.push(new Uint8Array([byte])));
    }
    expect(out.length).toBe(1);
    expect(new TextDecoder().decode(out[0])).toBe('streaming test payload');
  });

  it('任意切分点都能重组', () => {
    const payloads = [
      new Uint8Array(10).fill(1),
      new Uint8Array(200).fill(2),
      new Uint8Array(3).fill(3),
    ];
    const stream = concat(payloads.map((p) => encodeFrame(p)));
    for (let split = 0; split <= stream.length; split++) {
      const decoder = new FrameDecoder();
      const frames = [
        ...decoder.push(stream.subarray(0, split)),
        ...decoder.push(stream.subarray(split)),
      ];
      expect(frames.length, `split ${split}`).toBe(3);
      expect(frames[0]!.length).toBe(10);
      expect(frames[1]!.length).toBe(200);
      expect(frames[2]!.length).toBe(3);
    }
  });

  it('交付的帧不随后续输入被改写', () => {
    const decoder = new FrameDecoder();
    const first = decoder.push(encodeFrame(new TextEncoder().encode('aaa')));
    decoder.push(encodeFrame(new TextEncoder().encode('bbb')));
    expect(new TextDecoder().decode(first[0])).toBe('aaa');
  });

  it('流结束时残留半帧视为截断', () => {
    const decoder = new FrameDecoder();
    const frame = encodeFrame(new TextEncoder().encode('partial'));
    decoder.push(frame.subarray(0, frame.length - 2));
    expect(() => decoder.end()).toThrow(FrameError);
  });

  it('干净结束不抛错', () => {
    const decoder = new FrameDecoder();
    decoder.push(encodeFrame(new TextEncoder().encode('complete')));
    expect(() => decoder.end()).not.toThrow();
  });
});

describe('fuzz：随机字节不应导致崩溃或越界', () => {
  it('10k 组随机输入', () => {
    let seed = 0x517cc1b727220a95n;
    const next = (): number => {
      seed ^= seed << 13n;
      seed &= 0xffffffffffffffffn;
      seed ^= seed >> 7n;
      seed ^= seed << 17n;
      seed &= 0xffffffffffffffffn;
      return Number(seed & 0xffn);
    };

    for (let i = 0; i < 10_000; i++) {
      const len = next() % 64;
      const buf = new Uint8Array(len);
      for (let j = 0; j < len; j++) buf[j] = next();

      let decoded;
      try {
        decoded = decodeFrame(buf);
      } catch (e) {
        // 随机字节只可能触发这两类分帧错误，其它异常都是 bug
        expect(e).toBeInstanceOf(FrameError);
        continue;
      }
      if (decoded !== null) {
        expect(decoded.consumed).toBeLessThanOrEqual(buf.length);
        expect(decoded.consumed).toBeGreaterThan(decoded.payload.length);
        // 合法帧必须能被规范化重新编码，且长度一致（非规范前缀已被拒绝）
        const reencoded = encodeFrame(decoded.payload);
        expect(reencoded.length).toBe(decoded.consumed);
      }
    }
  });

  it('拒绝非规范（补零）长度前缀', () => {
    // 0x80 0x00 表示长度 0，但规范编码应为单字节 0x00
    expect(() => decodeFrame(new Uint8Array([0x80, 0x00]))).toThrow(FrameError);
    // 0x81 0x00 表示长度 1，规范编码为 0x01
    expect(() => decodeFrame(new Uint8Array([0x81, 0x00, 0xaa]))).toThrow(FrameError);
    // 0x80 0x80 0x00 三字节补零
    expect(() => decodeFrame(new Uint8Array([0x80, 0x80, 0x00]))).toThrow(FrameError);
  });
});

function concat(parts: Uint8Array[]): Uint8Array {
  const total = parts.reduce((n, p) => n + p.length, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.length;
  }
  return out;
}
