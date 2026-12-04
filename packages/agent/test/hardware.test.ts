/**
 * 真实环境集成测试：真的调 ffmpeg 抓屏、真的用 SendInput 注入。
 *
 * 这些测试会**移动鼠标**并短暂启动子进程。它们只在 Windows 上跑，
 * 且可以通过 `SGLINK_SKIP_HARDWARE_TESTS=1` 跳过（例如 CI 无显示环境）。
 */

import { describe, expect, it } from 'vitest';

import { ScreenCapture } from '../src/capture.js';
import { InputInjector } from '../src/input.js';

const skip =
  process.platform !== 'win32' || process.env['SGLINK_SKIP_HARDWARE_TESTS'] === '1';
const describeHardware = skip ? describe.skip : describe;

describeHardware('真实屏幕采集（ffmpeg）', () => {
  it('能抓到至少一帧 JPEG', async () => {
    const capture = new ScreenCapture({
      display: 0,
      width: 320,
      height: 180,
      fps: 10,
      quality: 8,
    });

    const frame = await new Promise<Uint8Array>((resolve, reject) => {
      const timer = setTimeout(() => {
        capture.stop();
        reject(new Error('10 秒内没有收到帧'));
      }, 10_000);
      capture.once('frame', (data) => {
        clearTimeout(timer);
        resolve(data);
      });
      capture.once('error', (error) => {
        clearTimeout(timer);
        reject(error);
      });
      capture.start();
    });
    capture.stop();

    // 必须是合法 JPEG：SOI 开头、EOI 结尾
    expect(frame.length).toBeGreaterThan(500);
    expect(frame[0]).toBe(0xff);
    expect(frame[1]).toBe(0xd8);
    expect(frame[frame.length - 2]).toBe(0xff);
    expect(frame[frame.length - 1]).toBe(0xd9);
  }, 20_000);

  it('能连续产出多帧', async () => {
    const capture = new ScreenCapture({
      display: 0,
      width: 320,
      height: 180,
      fps: 10,
      quality: 8,
    });
    const frames: Uint8Array[] = [];
    const done = new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('帧数不足')), 12_000);
      capture.on('frame', (data) => {
        frames.push(data);
        if (frames.length >= 3) {
          clearTimeout(timer);
          resolve();
        }
      });
      capture.once('error', (error) => {
        clearTimeout(timer);
        reject(error);
      });
    });
    capture.start();
    await done;
    capture.stop();
    expect(frames.length).toBeGreaterThanOrEqual(3);
  }, 20_000);
});

describeHardware('真实输入注入（SendInput）', () => {
  it('能启动并读到屏幕尺寸', async () => {
    const injector = new InputInjector();
    try {
      const size = await injector.start();
      expect(size.width).toBeGreaterThan(0);
      expect(size.height).toBeGreaterThan(0);
    } finally {
      injector.dispose();
    }
  }, 30_000);

  it('能把鼠标移动到指定归一化坐标', async () => {
    const injector = new InputInjector();
    try {
      const size = await injector.start();
      // 移到屏幕 25%, 75% 处；不校验光标位置（那需要额外 API），
      // 只要求指令成功且后端报告 ok。
      await injector.moveMouse(0.25, 0.75);
      await injector.moveMouse(0.75, 0.25);
      expect(size.width).toBeGreaterThan(0);
    } finally {
      injector.dispose();
    }
  }, 30_000);

  it('能发送按键与文本', async () => {
    const injector = new InputInjector();
    try {
      await injector.start();
      // 只验证协议通路，不真的往某个窗口输入内容。
      await injector.key('ShiftLeft', true);
      await injector.key('ShiftLeft', false);
      await injector.text('sg');
    } finally {
      injector.dispose();
    }
  }, 30_000);

  it('未知键码会报错而不是静默失败', async () => {
    const injector = new InputInjector();
    try {
      await injector.start();
      await expect(injector.key('NotARealKey', true)).rejects.toThrow(/unknown key code/);
    } finally {
      injector.dispose();
    }
  }, 30_000);

  it('未启动时调用会报错', async () => {
    const injector = new InputInjector();
    await expect(injector.moveMouse(0.5, 0.5)).rejects.toThrow(/not running/);
  });

  it('dispose 后可重复调用而不抛错', async () => {
    const injector = new InputInjector();
    await injector.start();
    injector.dispose();
    expect(() => injector.dispose()).not.toThrow();
  }, 30_000);
});
