/**
 * 屏幕采集（PRD FR-4.1）。
 *
 * 用 ffmpeg 子进程抓屏并编码成 MJPEG，每帧是一个完整 JPEG，因此：
 * - 主控端不需要解析 SPS/PPS，也不需要处理关键帧依赖；
 * - 浏览器用 `createImageBitmap(blob)` 一行就能解码；
 * - 丢一帧不影响后续帧。
 *
 * 代价是带宽高（1080p 约 20–40 Mbps），所以 M1 默认 720p/15fps。
 * M2 会换成 H.264 + WebCodecs 硬解（见 docs/PLAN.md）。
 *
 * 帧切分：ffmpeg 输出的是连续字节流，JPEG 的边界靠 SOI(0xFFD8)/EOI(0xFFD9)
 * 标记切分。这里实现一个流式切分器，避免依赖外部库。
 */

import { spawn, type ChildProcessByStdio } from 'node:child_process';
import { EventEmitter } from 'node:events';
import type { Readable } from 'node:stream';

/** 采集配置。 */
export interface CaptureConfig {
  /** 显示器编号（0 = 主屏）。 */
  display: number;
  width: number;
  height: number;
  fps: number;
  /** MJPEG 质量 2..31，越小越好，默认 5。 */
  quality?: number;
  /** ffmpeg 可执行文件路径，默认从 PATH 找。 */
  ffmpegPath?: string;
}

export interface CaptureEvents {
  /** 一帧 JPEG 数据。 */
  frame: [data: Uint8Array, isKey: boolean];
  /** 采集错误。 */
  error: [error: Error];
  /** 采集停止。 */
  stop: [reason: string];
}

/** 采集状态。 */
export type CaptureState = 'idle' | 'running' | 'stopped';

/**
 * 屏幕采集器。
 *
 * 一个实例对应一个 ffmpeg 子进程。多显示器场景下每块屏一个实例
 * （PRD FR-4.6）。
 */
export class ScreenCapture extends EventEmitter<CaptureEvents> {
  private child: ChildProcessByStdio<null, Readable, Readable> | null = null;
  private _state: CaptureState = 'idle';
  private splitter = new JpegSplitter();
  private stderrTail: string[] = [];
  private frames = 0;

  constructor(private config: CaptureConfig) {
    super();
  }

  get state(): CaptureState {
    return this._state;
  }

  /** 已产出的帧数。 */
  get frameCount(): number {
    return this.frames;
  }

  /** 开始采集。 */
  start(): void {
    if (this._state === 'running') return;
    this._state = 'running';
    this.frames = 0;
    this.splitter = new JpegSplitter();

    const args = buildFfmpegArgs(this.config);
    const ffmpeg = this.config.ffmpegPath ?? 'ffmpeg';
    const child = spawn(ffmpeg, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    this.child = child;

    child.stdout.on('data', (chunk: Buffer) => {
      for (const jpeg of this.splitter.push(new Uint8Array(chunk))) {
        this.frames += 1;
        // MJPEG 每帧都是独立可解码的，因此都是"关键帧"
        this.emit('frame', jpeg, true);
      }
    });

    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk: string) => {
      // ffmpeg 的进度信息走 stderr，只保留末尾用于报错诊断
      this.stderrTail.push(chunk);
      if (this.stderrTail.length > 20) this.stderrTail.shift();
    });

    child.on('error', (error) => {
      this._state = 'stopped';
      this.emit('error', new Error(`无法启动 ffmpeg（${ffmpeg}）：${error.message}`));
    });

    child.on('exit', (code, signal) => {
      this._state = 'stopped';
      this.child = null;
      if (code !== 0 && code !== null) {
        const detail = this.stderrTail.join('').slice(-800);
        this.emit(
          'error',
          new Error(`ffmpeg 退出，代码 ${code}${signal ? ` (${signal})` : ''}：${detail}`),
        );
      }
      this.emit('stop', `ffmpeg exited (${code ?? signal ?? 'unknown'})`);
    });
  }

  /** 运行时调整（通过重启 ffmpeg 实现，M1 简化处理）。 */
  reconfigure(patch: Partial<CaptureConfig>): void {
    this.config = { ...this.config, ...patch };
    if (this._state === 'running') {
      this.stop();
      this.start();
    }
  }

  /** 停止采集。 */
  stop(): void {
    if (this.child !== null) {
      const child = this.child;
      this.child = null;
      // stdin 为 'ignore'，无法发 'q'，直接终止；ffmpeg 对 SIGTERM 会正常收尾。
      child.kill();
    }
    this._state = 'stopped';
  }
}

/**
 * 构造 ffmpeg 参数。
 *
 * Windows 用 `ddagrab`（DXGI Desktop Duplication，效率最高），失败可回退
 * `gdigrab`。这里先用 `gdigrab`：它在无管理员权限、无特定 GPU 的环境下
 * 最稳，且不需要额外 filter 图。
 */
export function buildFfmpegArgs(config: CaptureConfig): string[] {
  const quality = config.quality ?? 5;
  if (process.platform === 'win32') {
    return [
      '-hide_banner',
      '-loglevel', 'error',
      '-f', 'gdigrab',
      '-framerate', String(config.fps),
      '-draw_mouse', '1',
      '-i', 'desktop',
      '-vf', `scale=${config.width}:${config.height}:flags=fast_bilinear`,
      '-c:v', 'mjpeg',
      '-q:v', String(quality),
      '-pix_fmt', 'yuvj420p',
      '-f', 'mjpeg',
      'pipe:1',
    ];
  }
  if (process.platform === 'darwin') {
    return [
      '-hide_banner',
      '-loglevel', 'error',
      '-f', 'avfoundation',
      '-framerate', String(config.fps),
      '-i', '1',
      '-vf', `scale=${config.width}:${config.height}`,
      '-c:v', 'mjpeg',
      '-q:v', String(quality),
      '-f', 'mjpeg',
      'pipe:1',
    ];
  }
  return [
    '-hide_banner',
    '-loglevel', 'error',
    '-f', 'x11grab',
    '-framerate', String(config.fps),
    '-i', process.env['DISPLAY'] ?? ':0.0',
    '-vf', `scale=${config.width}:${config.height}`,
    '-c:v', 'mjpeg',
    '-q:v', String(quality),
    '-f', 'mjpeg',
    'pipe:1',
  ];
}

/**
 * JPEG 流式切分器。
 *
 * JPEG 以 `FF D8` 开始、以 `FF D9` 结束。这里扫描字节流找出成对标记。
 * 注意 EOI 可能出现在熵编码数据里（`FF D9` 前若有 `FF` 则是填充），
 * 但对 MJPEG 这种"每个 JPEG 独立拼接"的流，直接按标记切分足够可靠；
 * 若切错，浏览器解码会失败并被丢弃，不会污染后续帧。
 */
export class JpegSplitter {
  private buffer: Uint8Array = new Uint8Array(0);

  /** 喂入一块数据，返回本次切出的完整 JPEG。 */
  push(chunk: Uint8Array): Uint8Array[] {
    this.buffer = this.buffer.length === 0 ? chunk.slice() : concat(this.buffer, chunk);
    const frames: Uint8Array[] = [];

    let searchFrom = 0;
    for (;;) {
      const start = findMarker(this.buffer, 0xff, 0xd8, searchFrom);
      if (start < 0) {
        // 没有 SOI。注意必须保留**最后一个字节**：它可能是被切开的
        // SOI 的 0xFF 半截，直接清空会丢掉帧头（逐字节喂入时必现）。
        const keepFrom = this.buffer.length > 0 ? this.buffer.length - 1 : 0;
        const tail = this.buffer.subarray(keepFrom);
        // 只有确实是 0xFF 才保留，否则清空，避免无限累积垃圾。
        this.buffer = tail.length === 1 && tail[0] === 0xff ? tail.slice() : new Uint8Array(0);
        break;
      }
      const end = findMarker(this.buffer, 0xff, 0xd9, start + 2);
      if (end < 0) {
        // 还没收全，保留从 SOI 开始的部分
        this.buffer = this.buffer.slice(start);
        break;
      }
      const frameEnd = end + 2;
      frames.push(this.buffer.slice(start, frameEnd));
      searchFrom = frameEnd;
      if (searchFrom >= this.buffer.length) {
        this.buffer = new Uint8Array(0);
        break;
      }
    }
    return frames;
  }

  /** 清空缓冲。 */
  reset(): void {
    this.buffer = new Uint8Array(0);
  }
}

/** 在 buf 中从 from 开始找连续两个字节。 */
function findMarker(buf: Uint8Array, a: number, b: number, from: number): number {
  for (let i = from; i + 1 < buf.length; i++) {
    if (buf[i] === a && buf[i + 1] === b) return i;
  }
  return -1;
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}
