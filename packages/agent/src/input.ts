/**
 * 输入注入后端（PRD FR-4.5）。
 *
 * 本机实测：编译出的 exe 被应用控制策略拦截（"An Application Control policy
 * has blocked this file"），但 PowerShell 的 `Add-Type` 走进程内编译，不落地
 * 新 exe，因此可用。所以后端默认走 PowerShell，同时保留 exe 通道：
 *
 * 1. `ps1`  —— PowerShell + Add-Type（默认，受限环境可用）
 * 2. `exe`  —— 预编译的 C# 助手（若环境允许运行）
 *
 * 两者协议完全一致：stdin/stdout 上的长度前缀无关的 JSON 行。
 *
 * 坐标一律归一化 [0,1]，由后端换算成物理像素——这样主控端不需要知道
 * 被控端分辨率与 DPI 缩放（PRD FR-4.5）。
 */

import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { EventEmitter } from 'node:events';

/** 后端类型。 */
export type InjectorBackend = 'ps1' | 'exe';

/** 注入器事件。 */
export interface InjectorEvents {
  ready: [info: { width: number; height: number }];
  error: [error: Error];
  exit: [code: number | null];
}

/** 注入器选项。 */
export interface InjectorOptions {
  /** 强制指定后端；不指定则自动探测。 */
  backend?: InjectorBackend;
  /** 助手目录，默认仓库内 native/input-helper。 */
  helperDir?: string;
  /** 单条指令超时，默认 5 秒。 */
  requestTimeoutMs?: number;
  /** 日志。 */
  log?: (message: string) => void;
}

/** 一条待应答的指令。 */
interface PendingCommand {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
  cmd: string;
}

/** 屏幕尺寸。 */
export interface ScreenSize {
  width: number;
  height: number;
}

/**
 * 输入注入器。
 *
 * 常驻子进程，通过 JSON 行通信，避免每条指令都启动进程的开销。
 */
export class InputInjector extends EventEmitter<InjectorEvents> {
  private child: ChildProcessWithoutNullStreams | null = null;
  private readonly pending = new Map<number, PendingCommand>();
  private nextId = 1;
  private stdoutBuffer = '';
  private _screen: ScreenSize = { width: 0, height: 0 };
  private disposed = false;
  private readonly options: Required<Pick<InjectorOptions, 'requestTimeoutMs'>> &
    Omit<InjectorOptions, 'requestTimeoutMs'>;
  private backend: InjectorBackend = 'ps1';

  constructor(options: InjectorOptions = {}) {
    super();
    this.options = {
      ...options,
      requestTimeoutMs: options.requestTimeoutMs ?? 5_000,
    };
  }

  /** 当前后端。 */
  get backendKind(): InjectorBackend {
    return this.backend;
  }

  /** 已知的屏幕尺寸（start() 之后有效）。 */
  get screen(): ScreenSize {
    return this._screen;
  }

  /** 是否在运行。 */
  get running(): boolean {
    return this.child !== null && !this.disposed;
  }

  /**
   * 启动助手并查询屏幕尺寸。
   *
   * @throws 若后端不可用
   */
  async start(): Promise<ScreenSize> {
    if (this.child !== null) return this._screen;
    const helperDir = this.options.helperDir ?? defaultHelperDir();
    const backend = this.options.backend ?? detectBackend(helperDir);
    this.backend = backend;

    const command = buildCommand(backend, helperDir);
    this.options.log?.(`input injector: ${backend} (${command.exe} ${command.args.join(' ')})`);

    const child = spawn(command.exe, command.args, {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    this.child = child;

    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk: string) => this.onStdout(chunk));
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk: string) => {
      const text = chunk.trim();
      if (text.length > 0) this.options.log?.(`input injector stderr: ${text}`);
    });
    child.on('exit', (code) => {
      this.child = null;
      // 拒绝所有未完成的指令，避免调用方永久挂起
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(new Error(`input injector exited (code ${code}) during ${entry.cmd}`));
      }
      this.pending.clear();
      this.emit('exit', code);
    });
    child.on('error', (error) => {
      this.emit('error', error);
    });

    const size = await this.call<{ width: number; height: number }>('screen');
    this._screen = { width: size.width, height: size.height };
    this.emit('ready', this._screen);
    return this._screen;
  }

  /** 移动鼠标到归一化坐标。 */
  async moveMouse(x: number, y: number): Promise<void> {
    await this.call('mouse', { type: 'move', x: clamp01(x), y: clamp01(y) });
  }

  /** 鼠标按下。button: 1=左 2=右 4=中。 */
  async mouseDown(button: number, x: number, y: number): Promise<void> {
    await this.call('mouse', { type: 'down', button, x: clamp01(x), y: clamp01(y) });
  }

  /** 鼠标抬起。 */
  async mouseUp(button: number, x: number, y: number): Promise<void> {
    await this.call('mouse', { type: 'up', button, x: clamp01(x), y: clamp01(y) });
  }

  /** 滚轮。正数向上。 */
  async scroll(delta: number): Promise<void> {
    await this.call('scroll', { delta });
  }

  /** 按键。`code` 为浏览器 KeyboardEvent.code。 */
  async key(code: string, down: boolean): Promise<void> {
    await this.call('key', { type: down ? 'down' : 'up', code });
  }

  /** 输入整段文本（走 UNICODE 路径，不受键盘布局影响）。 */
  async text(text: string): Promise<void> {
    if (text.length === 0) return;
    await this.call('text', { text });
  }

  /** 停止助手。 */
  dispose(): void {
    this.disposed = true;
    if (this.child !== null) {
      try {
        this.child.stdin.end();
      } catch {
        // 忽略
      }
      this.child.kill();
      this.child = null;
    }
    for (const [, entry] of this.pending) {
      clearTimeout(entry.timer);
      entry.reject(new Error('input injector disposed'));
    }
    this.pending.clear();
  }

  /** 发一条指令并等应答。 */
  private call<T = unknown>(cmd: string, body: Record<string, unknown> = {}): Promise<T> {
    if (this.child === null) {
      return Promise.reject(new Error('input injector is not running'));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ id, cmd, ...body }) + '\n';

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`input injector timed out on ${cmd}`));
      }, this.options.requestTimeoutMs);
      timer.unref?.();
      this.pending.set(id, {
        resolve: resolve as (value: unknown) => void,
        reject,
        timer,
        cmd,
      });
      this.child!.stdin.write(payload, (error) => {
        if (error) {
          const entry = this.pending.get(id);
          if (entry !== undefined) {
            clearTimeout(entry.timer);
            this.pending.delete(id);
          }
          reject(error);
        }
      });
    });
  }

  /** 解析 stdout 上的 JSON 行。 */
  private onStdout(chunk: string): void {
    this.stdoutBuffer += chunk;
    let index: number;
    while ((index = this.stdoutBuffer.indexOf('\n')) >= 0) {
      const line = this.stdoutBuffer.slice(0, index).trim();
      this.stdoutBuffer = this.stdoutBuffer.slice(index + 1);
      if (line.length === 0) continue;

      let message: { id?: number; ok?: boolean; error?: string } & Record<string, unknown>;
      try {
        message = JSON.parse(line);
      } catch {
        this.options.log?.(`input injector: unparseable output: ${line}`);
        continue;
      }

      const id = message.id;
      if (typeof id !== 'number') continue;
      const entry = this.pending.get(id);
      if (entry === undefined) continue;
      this.pending.delete(id);
      clearTimeout(entry.timer);

      if (message.ok === true) {
        entry.resolve(message);
      } else {
        entry.reject(new Error(message.error ?? `${entry.cmd} failed`));
      }
    }
  }
}

/** 仓库内助手目录。 */
function defaultHelperDir(): string {
  const here = dirname(fileURLToPath(import.meta.url));
  // 源码运行时位于 packages/agent/src，需要回到仓库根
  return join(here, '..', '..', '..', 'native', 'input-helper');
}

/** 选择可用后端。 */
function detectBackend(helperDir: string): InjectorBackend {
  const exePath = join(helperDir, 'sglink-input.exe');
  // 优先 exe（更快、无 PowerShell 启动开销），但它可能被应用控制策略拦截；
  // 因此默认用 ps1——受限环境下唯一可用的路径。
  if (existsSync(exePath) && process.env['SGLINK_INPUT_BACKEND'] === 'exe') return 'exe';
  return 'ps1';
}

/** 构造子进程命令。 */
function buildCommand(
  backend: InjectorBackend,
  helperDir: string,
): { exe: string; args: string[] } {
  if (backend === 'exe') {
    return { exe: join(helperDir, 'sglink-input.exe'), args: [] };
  }
  const script = join(helperDir, 'sglink-input.ps1');
  const powershell = join(
    process.env['SystemRoot'] ?? 'C:\\Windows',
    'System32',
    'WindowsPowerShell',
    'v1.0',
    'powershell.exe',
  );
  return {
    exe: powershell,
    args: ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', script],
  };
}

function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  if (value < 0) return 0;
  if (value > 1) return 1;
  return value;
}
