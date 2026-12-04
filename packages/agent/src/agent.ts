/**
 * 被控端 Agent（PRD FR-3、FR-4）。
 *
 * 职责：常驻、注册到信令服务器、接受会话、按主控端要求推流与注入输入。
 *
 * 一条会话内的数据流：
 *
 * ```
 *   主控端                         被控端 Agent
 *   remote.request ───────────────►  弹出确认（或按策略自动接受）
 *                 ◄─────────────── remote.accept
 *   screen.start  ───────────────►  启动 ffmpeg 采集
 *                 ◄─────────────── 流块（JPEG 帧）
 *   input.mouse   ───────────────►  SendInput
 *   input.key     ───────────────►  SendInput
 * ```
 *
 * 安全约束（PRD FR-6）：
 * - 只有**已配对**的设备才能发起会话；
 * - 远程控制默认需要人工确认（`autoAccept` 默认 false）；
 * - 被控端可随时 `screen.stop` 或直接断开。
 */

import { EventEmitter } from 'node:events';

import {
  DeviceInfo,
  ErrorCode,
  Identity,
  MsgType,
  PROTOCOL_VERSION,
  RemoteRequestBody,
  ScreenStartBody,
  SecureChannel,
  capabilityDefaults,
  decodeEnvelope,
  encodeEnvelope,
  expectBody,
  message,
  registerPayload,
  ResponderHandshake,
  type Capabilities,
} from '@sglink/protocol';
import { Session } from '@sglink/session';
import { PathManager, Transport, WebSocketTransport } from '@sglink/transport';

import { ScreenCapture } from './capture.js';
import { InputInjector } from './input.js';
import { FileReceiver } from './files.js';
import { ClipboardBridge, type ClipboardAdapter } from './clipboard.js';

/** 已配对设备。 */
export interface PairedDevice {
  id: string;
  publicKey: Uint8Array;
  name: string;
  /** 是否允许该设备发起远程控制（PRD FR-6.6）。 */
  allowRemote: boolean;
  /** 是否允许该设备看屏但不可控。 */
  allowViewOnly: boolean;
}

/** Agent 配置。 */
export interface AgentOptions {
  identity: Identity;
  /** 显示名。 */
  name: string;
  /** 信令服务器地址，例如 `ws://127.0.0.1:8443`。 */
  signalUrl: string;
  /** 已配对设备表。 */
  paired: PairedDevice[];
  /** 能力集。 */
  capabilities?: Capabilities;
  /** 是否自动接受远程请求（默认 false，需人工确认）。 */
  autoAccept?: boolean;
  /** 下载目录。 */
  downloadDir: string;
  /** 剪贴板适配器；不提供则不同步剪贴板。 */
  clipboard?: ClipboardAdapter;
  /** 日志。 */
  log?: (message: string) => void;
}

export interface AgentEvents {
  /** 收到远程控制请求，需要上层确认。 */
  request: [request: RemoteRequestInfo];
  /** 会话已建立。 */
  connected: [peerName: string];
  /** 会话已结束。 */
  disconnected: [reason: string];
  /** 有帧发出（用于统计）。 */
  frame: [bytes: number];
  /** 错误。 */
  error: [error: Error];
  /** 状态变化（给 UI）。 */
  status: [status: AgentStatus];
}

/** 远程请求信息（给 UI 显示）。 */
export interface RemoteRequestInfo {
  peerId: string;
  peerName: string;
  control: boolean;
  audio: boolean;
  purpose: string;
  /** 调用以接受或拒绝。 */
  respond: (accept: boolean, reason?: string) => void;
}

/** Agent 状态。 */
export interface AgentStatus {
  state: 'idle' | 'connecting' | 'online' | 'in-session';
  path: string;
  peer: string;
  fps: number;
  bytesOut: number;
  error: string;
}

/**
 * 被控端 Agent。
 */
export class Agent extends EventEmitter<AgentEvents> {
  private readonly options: AgentOptions;
  private readonly injector: InputInjector;
  private readonly fileReceiver: FileReceiver;
  private readonly clipboard: ClipboardBridge | null;

  private session: Session | null = null;
  private capture: ScreenCapture | null = null;
  private remoteId: string | null = null;
  private frameTimer: NodeJS.Timeout | null = null;
  private frameCount = 0;
  private bytesOut = 0;
  private lastFpsAt = Date.now();
  private _status: AgentStatus = {
    state: 'idle',
    path: '-',
    peer: '',
    fps: 0,
    bytesOut: 0,
    error: '',
  };

  constructor(options: AgentOptions) {
    super();
    this.options = options;
    this.injector = new InputInjector({ log: options.log });
    this.fileReceiver = new FileReceiver({ downloadDir: options.downloadDir });
    this.clipboard =
      options.clipboard === undefined
        ? null
        : new ClipboardBridge(options.clipboard, { localId: hex(options.identity.id) });
  }

  /** 本机设备信息。 */
  get deviceInfo(): DeviceInfo {
    return {
      id: this.options.identity.id,
      publicKey: this.options.identity.publicKey,
      name: this.options.name,
      kind: 'pc',
      capabilities: this.options.capabilities ?? capabilityDefaults('pc'),
      protocol: PROTOCOL_VERSION,
    };
  }

  /** 当前状态。 */
  get status(): AgentStatus {
    return this._status;
  }

  /** 启动：注册到信令服务器、启动输入助手、等待会话。 */
  async start(): Promise<void> {
    this.setStatus({ state: 'connecting' });
    try {
      const size = await this.injector.start();
      this.options.log?.(`输入注入就绪，屏幕 ${size.width}x${size.height}`);
    } catch (e) {
      // 输入注入失败不应阻止"只看"能力，降级并提示
      this.options.log?.(`输入注入不可用：${(e as Error).message}`);
      this.emit('error', new Error(`输入注入不可用，将只能查看不能操作：${(e as Error).message}`));
    }
    this.clipboard?.start();
    await this.registerAndWait();
  }

  /** 停止。 */
  async stop(): Promise<void> {
    this.stopCapture();
    this.session?.close('agent stopping');
    this.session = null;
    this.injector.dispose();
    this.clipboard?.stop();
    await this.fileReceiver.dispose();
    if (this.frameTimer !== null) clearInterval(this.frameTimer);
    this.frameTimer = null;
    this.setStatus({ state: 'idle' });
  }

  /**
   * 接受一个远程请求。
   *
   * 由上层在 `request` 事件里调用；`autoAccept` 模式下会自动调用。
   */
  private acceptRequest(info: RemoteRequestInfo): void {
    info.respond(true);
  }

  /** 注册到信令服务器。 */
  private async registerAndWait(): Promise<void> {
    // 简化实现：通过信令服务器申请中继房间，等待主控端连入。
    // 完整实现（M1 后续）还会尝试局域网直连与 UDP 打洞。
    const signal = WebSocketTransport.connect({
      url: `${this.options.signalUrl}/signal`,
      path: 'relay',
      peer: 'signal',
    });
    await signal.waitOpen();

    const device = this.deviceInfo;
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const payload = registerPayload(device.id, device.publicKey, ts, nonce);

    signal.send(
      encodeEnvelope({
        t: 'signal.register',
        id: 1,
        b: {
          id: device.id,
          publicKey: device.publicKey,
          name: device.name,
          kind: device.kind,
          protocol: device.protocol,
          ts,
          nonce,
          sig: this.options.identity.sign(payload),
        },
      }),
    );

    const registered = await new Promise<boolean>((resolve) => {
      const timer = setTimeout(() => resolve(false), 8_000);
      signal.on('data', (frame) => {
        try {
          const env = decodeEnvelope(frame);
          if (env.t === 'signal.register.ok' || env.t === 'error') {
            clearTimeout(timer);
            resolve(env.t === 'signal.register.ok');
          }
        } catch {
          // 忽略非信封帧
        }
      });
    });

    if (!registered) {
      this.setStatus({ state: 'idle', error: '信令服务器注册失败' });
      throw new Error('无法注册到信令服务器');
    }

    this.options.log?.('已注册到信令服务器，等待主控端连接');
    this.setStatus({ state: 'online' });
  }

  /**
   * 接管一条已建立的中继连接，完成握手并进入会话。
   *
   * 由上层在收到中继连接（或局域网直连）后调用。
   */
  async attachTransport(transport: Transport, peer: PairedDevice): Promise<void> {
    // 被控端是握手响应方
    const handshakePromise = new Promise<SecureChannel>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('握手超时')), 15_000);
      transport.on('data', (frame) => {
        let env;
        try {
          env = decodeEnvelope(frame);
        } catch {
          return;
        }
        if (env.t !== MsgType.Hello) return;
        clearTimeout(timer);
        try {
          const body = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
            env,
            MsgType.Hello,
          );
          const responder = ResponderHandshake.accept(
            this.options.identity,
            { eph: body.eph, identity: body.identity, sig: body.sig },
            peer.publicKey,
          );
          transport.send(
            encodeEnvelope(
              message(MsgType.HelloOk, {
                eph: responder.reply.eph,
                identity: responder.reply.identity,
                sig: responder.reply.sig,
              }),
            ),
          );
          resolve(new SecureChannel(responder.sessionKeys(), 'responder'));
        } catch (e) {
          reject(e as Error);
        }
      });
    });

    const channel = await handshakePromise;
    this.session = new Session({
      transport,
      localId: hex(this.options.identity.id),
      peerId: peer.id,
      seal: (p) => channel.send(p),
      open: (s) => channel.receive(s),
    });
    this.remoteId = peer.id;

    this.session.on('message', (env) => void this.onMessage(env, peer));
    this.session.on('stream', (id, payload) => void this.onStream(id, payload));
    this.session.on('close', (reason) => {
      this.stopCapture();
      this.setStatus({ state: 'online', peer: '' });
      this.emit('disconnected', reason);
    });
    this.session.on('quality', (q) => {
      this.setStatus({ path: q.path, bytesOut: q.bytesOut });
    });

    this.setStatus({ state: 'in-session', peer: peer.name });
    this.emit('connected', peer.name);
  }

  /** 处理会话消息。 */
  private async onMessage(
    env: { t: string; id?: number; b?: unknown },
    peer: PairedDevice,
  ): Promise<void> {
    const session = this.session;
    if (session === null) return;

    switch (env.t) {
      case MsgType.RemoteRequest: {
        const body = env.b as RemoteRequestBody;
        const info: RemoteRequestInfo = {
          peerId: peer.id,
          peerName: peer.name,
          control: body.control,
          audio: body.audio,
          purpose: body.purpose ?? '',
          respond: (accept, reason) => {
            if (!accept) {
              session.respond(env.id ?? 0, MsgType.RemoteReject, { reason: reason ?? '用户拒绝' });
              return;
            }
            // 权限裁决（PRD FR-6.6）
            const allowedControl = body.control && peer.allowRemote;
            const allowedView = peer.allowRemote || peer.allowViewOnly;
            if (!allowedView) {
              session.respond(env.id ?? 0, MsgType.RemoteReject, { reason: '该设备未被允许查看' });
              return;
            }
            session.respond(env.id ?? 0, MsgType.RemoteAccept, {
              ticket: '',
              display: 0,
              control: allowedControl,
              audio: false,
            });
          },
        };
        if (this.options.autoAccept === true && peer.allowRemote) {
          this.acceptRequest(info);
        } else {
          this.emit('request', info);
        }
        return;
      }

      case MsgType.ScreenStart: {
        const body = env.b as ScreenStartBody;
        this.startCapture(body);
        return;
      }

      case MsgType.ScreenStop:
        this.stopCapture();
        return;

      case MsgType.InputMouse: {
        const body = env.b as {
          type: 'move' | 'down' | 'up' | 'wheel';
          x: number;
          y: number;
          button?: number;
          delta?: number;
        };
        try {
          if (body.type === 'move') await this.injector.moveMouse(body.x, body.y);
          else if (body.type === 'down') await this.injector.mouseDown(body.button ?? 1, body.x, body.y);
          else if (body.type === 'up') await this.injector.mouseUp(body.button ?? 1, body.x, body.y);
          else if (body.type === 'wheel') await this.injector.scroll(body.delta ?? 0);
        } catch (e) {
          this.emit('error', e as Error);
        }
        return;
      }

      case MsgType.InputKey: {
        const body = env.b as { type: 'down' | 'up'; code: string };
        try {
          await this.injector.key(body.code, body.type === 'down');
        } catch (e) {
          this.emit('error', e as Error);
        }
        return;
      }

      case MsgType.InputText: {
        const body = env.b as { text: string };
        try {
          await this.injector.text(body.text);
        } catch (e) {
          this.emit('error', e as Error);
        }
        return;
      }

      default:
        // 未知消息忽略（向前兼容）
        return;
    }
  }

  /** 处理流块（文件传输）。 */
  private async onStream(streamId: number, payload: Uint8Array): Promise<void> {
    // 流 1 = 文件数据；其余保留给媒体/未来能力
    if (streamId === 1) {
      const transfer = this.currentTransfer;
      if (transfer !== null) {
        await this.fileReceiver.chunk(transfer, this.nextChunkIndex, payload);
        this.nextChunkIndex += 1;
      }
    }
  }

  private currentTransfer: string | null = null;
  private nextChunkIndex = 0;

  /** 启动屏幕采集并推流。 */
  private startCapture(body: ScreenStartBody): void {
    this.stopCapture();
    const capture = new ScreenCapture({
      display: body.display,
      width: body.width,
      height: body.height,
      fps: body.fps,
      quality: 5,
    });
    this.capture = capture;
    this.frameCount = 0;
    this.lastFpsAt = Date.now();

    capture.on('frame', (jpeg) => {
      const session = this.session;
      if (session === null) return;
      const ok = session.sendStream(1, jpeg, 0);
      if (ok) {
        this.frameCount += 1;
        this.bytesOut += jpeg.length;
        this.emit('frame', jpeg.length);
      }
    });

    capture.on('error', (error) => {
      this.emit('error', error);
      this.session?.send(MsgType.Error, { code: ErrorCode.Internal, msg: error.message });
    });

    capture.start();

    // 每秒计算一次实际帧率
    this.frameTimer = setInterval(() => {
      const now = Date.now();
      const elapsed = (now - this.lastFpsAt) / 1000;
      const fps = elapsed > 0 ? Math.round(this.frameCount / elapsed) : 0;
      this.frameCount = 0;
      this.lastFpsAt = now;
      this.setStatus({ fps, bytesOut: this.bytesOut });
    }, 1000);
    this.frameTimer.unref?.();
  }

  private stopCapture(): void {
    if (this.capture !== null) {
      this.capture.stop();
      this.capture.removeAllListeners();
      this.capture = null;
    }
    if (this.frameTimer !== null) clearInterval(this.frameTimer);
    this.frameTimer = null;
    this.setStatus({ fps: 0 });
  }

  private setStatus(patch: Partial<AgentStatus>): void {
    this._status = { ...this._status, ...patch };
    this.emit('status', this._status);
  }
}

/** 设备 id 转十六进制。 */
function hex(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString('hex');
}
