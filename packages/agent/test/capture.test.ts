import { describe, expect, it } from 'vitest';

import { JpegSplitter, buildFfmpegArgs } from '../src/capture.js';

/** 构造一个假的 JPEG：SOI + payload + EOI。 */
function fakeJpeg(payload: number[]): Uint8Array {
  return new Uint8Array([0xff, 0xd8, ...payload, 0xff, 0xd9]);
}

describe('JpegSplitter', () => {
  it('切出单个完整帧', () => {
    const splitter = new JpegSplitter();
    const frames = splitter.push(fakeJpeg([1, 2, 3]));
    expect(frames.length).toBe(1);
    expect(Array.from(frames[0]!)).toEqual([0xff, 0xd8, 1, 2, 3, 0xff, 0xd9]);
  });

  it('一次切出多帧', () => {
    const splitter = new JpegSplitter();
    const stream = new Uint8Array([...fakeJpeg([1]), ...fakeJpeg([2]), ...fakeJpeg([3])]);
    const frames = splitter.push(stream);
    expect(frames.length).toBe(3);
    expect(frames[0]![2]).toBe(1);
    expect(frames[1]![2]).toBe(2);
    expect(frames[2]![2]).toBe(3);
  });

  it('任意切分点都能重组', () => {
    const stream = new Uint8Array([...fakeJpeg([1, 2]), ...fakeJpeg([3, 4])]);
    for (let split = 0; split <= stream.length; split++) {
      const splitter = new JpegSplitter();
      const frames = [
        ...splitter.push(stream.subarray(0, split)),
        ...splitter.push(stream.subarray(split)),
      ];
      expect(frames.length, `split ${split}`).toBe(2);
      expect(frames[0]![2]).toBe(1);
      expect(frames[1]![2]).toBe(3);
    }
  });

  it('逐字节喂入也能重组', () => {
    const stream = new Uint8Array([...fakeJpeg([7, 8, 9])]);
    const splitter = new JpegSplitter();
    const frames: Uint8Array[] = [];
    for (const byte of stream) frames.push(...splitter.push(new Uint8Array([byte])));
    expect(frames.length).toBe(1);
    expect(frames[0]!.length).toBe(stream.length);
  });

  it('丢弃 SOI 之前的垃圾字节', () => {
    const splitter = new JpegSplitter();
    const frames = splitter.push(new Uint8Array([0x00, 0x11, ...fakeJpeg([5])]));
    expect(frames.length).toBe(1);
    expect(frames[0]![0]).toBe(0xff);
    expect(frames[0]![1]).toBe(0xd8);
  });

  it('不完整帧不会交付', () => {
    const splitter = new JpegSplitter();
    const jpeg = fakeJpeg([1, 2, 3]);
    const frames = splitter.push(jpeg.subarray(0, jpeg.length - 1));
    expect(frames.length).toBe(0);
    // 补上最后一字节后应交付
    const more = splitter.push(jpeg.subarray(jpeg.length - 1));
    expect(more.length).toBe(1);
  });

  it('空输入不产生帧', () => {
    const splitter = new JpegSplitter();
    expect(splitter.push(new Uint8Array(0)).length).toBe(0);
  });
});

describe('ffmpeg 参数', () => {
  it('包含必要的输入输出参数', () => {
    const args = buildFfmpegArgs({
      display: 0,
      width: 1280,
      height: 720,
      fps: 15,
    });
    expect(args).toContain('-f');
    expect(args).toContain('mjpeg');
    expect(args).toContain('pipe:1');
    expect(args.join(' ')).toContain('1280:720');
    expect(args.join(' ')).toContain('15');
  });

  it('质量参数可配置', () => {
    const args = buildFfmpegArgs({ display: 0, width: 640, height: 480, fps: 10, quality: 2 });
    const index = args.indexOf('-q:v');
    expect(args[index + 1]).toBe('2');
  });

  it('平台相关的输入格式', () => {
    const args = buildFfmpegArgs({ display: 0, width: 640, height: 480, fps: 10 });
    const joined = args.join(' ');
    if (process.platform === 'win32') {
      expect(joined).toContain('gdigrab');
    } else if (process.platform === 'darwin') {
      expect(joined).toContain('avfoundation');
    } else {
      expect(joined).toContain('x11grab');
    }
  });
});
