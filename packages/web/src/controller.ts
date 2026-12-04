/**
 * 浏览器控制端（PRD FR-4、FR-8）。
 *
 * 免安装：打开网页即用。整个控制端是纯前端代码，直接连信令服务器与中继。
 *
 * 数据流：
 *
 * ```
 *   信令 WS ──► 申请中继房间
 *   中继 WS ──► 端到端握手 ──► 加密会话
 *   ◄── 流块（JPEG 帧）── 解码到 canvas
 *   ──► input.mouse / input.key ── 注入到被控端
 * ```
 *
 * 加密与协议完全复用 `@sglink/protocol`（零平台耦合），因此浏览器与
 * Node 端跑的是同一份代码，不存在"两套实现漂移"的问题。
 */

import {
  Identity,
  InitiatorHandshake,
  MsgType,
  PROTOCOL_VERSION,
  SecureChannel,
  capabilityDefaults,
  decodeEnvelope,
  deviceIdToHex,
  encodeEnvelope,
  expectBody,
  message,
  request,
  type Envelope,
} from '@sglink/protocol';
import { Session } from '@sglink/session';

/** 控制端配置。 */
export interface ControllerOptions {
  /** 信令服务器地址（ws:// 或 wss://）。 */
  signalUrl: string;
  /** 本机身份（浏览器可临时生成，或从 IndexedDB 读取）。 */
  identity: Identity;
  /** 本机显示名。 */
  name: string;
  /** 日志。 */
  log?: (message: string) => void;
}

/** 已配对设备（浏览器侧记录）。 */
export interface KnownDevice {
  idHex: string;
  publicKey: Uint8Array;
  name: string;
}

/** 远程画面尺寸。 */
export interface FrameSize {
  width: number;
  height: number;
}

export interface ControllerEvents {
  status: [status: ControllerStatus];
  /** 解码后的画面（ImageBitmap，调用方负责 close()）。 */
  frame: [bitmap: ImageBitmap, seq: number];
  error: [error: Error];
  /** 会话结束。 */
  closed: [reason: string];
}

export interface ControllerStatus {
  state: 'idle' | 'connecting' | 'connected' | 'streaming';
  path: string;
  rtt: number;
  fps: number;
  bytesIn: number;
  peer: string;
  message: string;
}

/**
 * 浏览器控制端。
 */
export class RemoteController {
  private readonly options: ControllerOptions;
  private session: Session | null = null;
  private channel: SecureChannel | null = null;
  private signal: WebSocket | null = null;
  private pendingSignal = new Map<number, (env: Envelope) => void>();
  private nextSignalId = 1;
  private _status: ControllerStatus = {
    state: 'idle',
    path: '-',
    rtt: 0,
    fps: 0,
    bytesIn: 0,
    peer: '',
    message: '',
  };
  private frameCount = 0;
  private lastFpsAt = Date.now();
  private fpsTimer: ReturnType<typeof setInterval> | null = null;
  /** 事件监听表。用 unknown[] 存储以避免泛型在运行时的擦除问题。 */
  private listeners = new Map<string, Set<(...args: unknown[]) => void>>();

  constructor(options: ControllerOptions) {
    this.options = options;
  }

  get status(): ControllerStatus {
    return this._status;
  }

  /** 注册事件监听；返回取消函数。 */
  on<K extends keyof ControllerEvents>(
    event: K,
    listener: (...args: ControllerEvents[K]) => void,
  ): () => void {
    let set = this.listeners.get(event);
    if (set === undefined) {
      set = new Set();
      this.listeners.set(event, set);
    }
    const wrapped = listener as unknown as (...args: unknown[]) => void;
    set.add(wrapped);
    return () => set!.delete(wrapped);
  }

  /** 连接信令服务器。 */
  async connectSignal(): Promise<void> {
    this.setStatus({ state: 'connecting', message: '正在连接信令服务器…' });
    const socket = new WebSocket(`${this.options.signalUrl}/signal`);
    this.signal = socket;

    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('连接信令服务器超时')), 10_000);
      socket.onopen = () => {
        clearTimeout(timer);
        resolve();
      };
      socket.onerror = () => {
        clearTimeout(timer);
        reject(new Error('无法连接信令服务器'));
      };
    });

    socket.onmessage = (event) => {
      if (!(event.data instanceof ArrayBuffer)) return;
      try {
        const env = decodeEnvelope(new Uint8Array(event.data));
        if (env.re !== undefined) {
          const resolver = this.pendingSignal.get(env.re);
          if (resolver !== undefined) {
            this.pendingSignal.delete(env.re);
            resolver(env);
            return;
          }
        }
        this.onSignalEvent(env);
      } catch {
        // 忽略无法解析的帧
      }
    };
    socket.binaryType = 'arraybuffer';

    // 注册本机身份
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const { registerPayload } = await import('@sglink/protocol');
    const payload = registerPayload(
      this.options.identity.id,
      this.options.identity.publicKey,
      ts,
      nonce,
    );
    const reply = await this.signalRequest('signal.register', {
      id: this.options.identity.id,
      publicKey: this.options.identity.publicKey,
      name: this.options.name,
      kind: 'browser',
      protocol: PROTOCOL_VERSION,
      ts,
      nonce,
      sig: this.options.identity.sign(payload),
    });
    if (reply.t === 'error') throw new Error('注册失败');

    this.setStatus({ state: 'idle', message: '已连接信令服务器' });
  }

  /**
   * 连接到一台已配对设备。
   *
   * @param device 已配对设备
   * @param options 会话参数
   */
  async connect(
    device: KnownDevice,
    options: { control: boolean; quality: 'smooth' | 'balanced' | 'sharp' },
  ): Promise<void> {
    this.setStatus({ state: 'connecting', message: `正在连接 ${device.name}…`, peer: device.name });

    // 1. 申请中继房间
    const grant = await this.signalRequest('signal.relay.request', {
      peer: fromHex(device.idHex),
      session: `web-${Date.now()}`,
    });
    if (grant.t === 'error') {
      const body = grant.b as { msg?: string };
      throw new Error(body.msg ?? '无法申请中继房间');
    }
    const grantBody = grant.b as { room: string };

    // 2. 连中继
    const room = grantBody.room;
    const memberHex = deviceIdToHex(this.options.identity.id);
    const relayUrl = `${this.options.signalUrl}/relay?room=${room}&member=${memberHex}`;
    const relay = new WebSocket(relayUrl);
    relay.binaryType = 'arraybuffer';
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('连接中继超时')), 10_000);
      relay.onopen = () => {
        clearTimeout(timer);
        resolve();
      };
      relay.onerror = () => {
        clearTimeout(timer);
        reject(new Error('无法连接中继'));
      };
    });

    // 3. 端到端握手（中继看不到密钥）
    const channel = await this.handshakeOver(relay, device.publicKey);
    this.channel = channel;

    // 4. 建立会话层：把 WebSocket 包装成最小 Transport
    const transport = websocketTransport(relay, 'relay', device.name);
    this.session = new Session({
      transport,
      localId: memberHex,
      peerId: device.idHex,
      seal: (p) => channel.send(p),
      open: (s) => channel.receive(s),
    });

    this.session.on('stream', (_id, payload, flags) => void this.onFrame(payload, flags));
    this.session.on('message', (env) => this.onSessionMessage(env));
    this.session.on('close', (reason) => {
      this.stopFps();
      this.setStatus({ state: 'idle', message: `会话结束：${reason}` });
      this.emit('closed', reason);
    });
    this.session.on('quality', (q) => {
      this.setStatus({ path: q.path, rtt: q.rtt, bytesIn: q.bytesIn });
    });

    // 5. 请求远程控制
    const accept = await this.session.request<{ control: boolean; display: number }>(
      MsgType.RemoteRequest,
      {
        display: 0,
        control: options.control,
        audio: false,
        quality: options.quality,
        purpose: '浏览器远程控制',
      },
    );

    this.setStatus({ state: 'connected', message: '已连接，等待画面…' });
    this.startFps();

    // 6. 请求开始推流
    this.session.send(MsgType.ScreenStart, {
      display: accept.display ?? 0,
      codec: 'mjpeg',
      width: 1280,
      height: 720,
      fps: 15,
      bitrate: 8_000_000,
    });
  }

  /** 发送鼠标事件。坐标为归一化 [0,1]。 */
  sendMouse(event: {
    type: 'move' | 'down' | 'up' | 'wheel';
    x: number;
    y: number;
    button?: number;
    delta?: number;
  }): void {
    this.session?.send(MsgType.InputMouse, event);
  }

  /** 发送按键。 */
  sendKey(event: { type: 'down' | 'up'; code: string }): void {
    this.session?.send(MsgType.InputKey, event);
  }

  /** 发送文本。 */
  sendText(text: string): void {
    this.session?.send(MsgType.InputText, { text });
  }

  /** 断开。 */
  disconnect(): void {
    this.stopFps();
    this.session?.close('user disconnected');
    this.session = null;
    this.signal?.close();
    this.signal = null;
    this.setStatus({ state: 'idle', message: '已断开' });
  }

  // -------------------------------------------------------------------------
  // 内部
  // -------------------------------------------------------------------------

  /** 在一条 WebSocket 上完成握手。 */
  private async handshakeOver(socket: WebSocket, peerPublicKey: Uint8Array): Promise<SecureChannel> {
    const hs = new InitiatorHandshake(this.options.identity);
    const replyPromise = new Promise<Envelope>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('握手超时')), 15_000);
      socket.onmessage = (event) => {
        if (!(event.data instanceof ArrayBuffer)) return;
        try {
          const env = decodeEnvelope(new Uint8Array(event.data));
          if (env.t === MsgType.HelloOk) {
            clearTimeout(timer);
            resolve(env);
          }
        } catch {
          // 忽略
        }
      };
    });

    socket.send(
      encodeEnvelope(
        message(MsgType.Hello, {
          eph: hs.hello.eph,
          identity: hs.hello.identity,
          sig: hs.hello.sig,
        }),
      ),
    );

    const reply = await replyPromise;
    const body = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
      reply,
      MsgType.HelloOk,
    );
    const keys = hs.complete(
      { eph: body.eph, identity: body.identity, sig: body.sig },
      peerPublicKey,
    );
    return new SecureChannel(keys, 'initiator');
  }

  /** 解码一帧 JPEG 到 ImageBitmap。 */
  private async onFrame(jpeg: Uint8Array, _flags: number): Promise<void> {
    try {
      const blob = new Blob([jpeg as BlobPart], { type: 'image/jpeg' });
      const bitmap = await createImageBitmap(blob);
      this.frameCount += 1;
      if (this._status.state !== 'streaming') {
        this.setStatus({ state: 'streaming', message: '画面传输中' });
      }
      this.emit('frame', bitmap, this.frameCount);
    } catch (e) {
      this.emit('error', new Error(`帧解码失败：${(e as Error).message}`));
    }
  }

  /** 处理会话消息。 */
  private onSessionMessage(env: Envelope): void {
    if (env.t === MsgType.Error) {
      const body = env.b as { code: number; msg?: string };
      this.emit('error', new Error(body.msg ?? '对端错误'));
    }
  }

  /** 处理信令事件。 */
  private onSignalEvent(env: Envelope): void {
    if (env.t === 'signal.relay.grant') {
      this.options.log?.(`收到中继授权：${JSON.stringify(env.b)}`);
    }
  }

  /** 发一条信令请求。 */
  private signalRequest(type: string, body: unknown): Promise<Envelope> {
    const socket = this.signal;
    if (socket === null || socket.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error('信令连接未就绪'));
    }
    const id = this.nextSignalId++;
    const promise = new Promise<Envelope>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingSignal.delete(id);
        reject(new Error(`信令请求超时：${type}`));
      }, 10_000);
      this.pendingSignal.set(id, (env) => {
        clearTimeout(timer);
        resolve(env);
      });
    });
    socket.send(encodeEnvelope(request(type, id, body)));
    return promise;
  }

  private startFps(): void {
    this.lastFpsAt = Date.now();
    this.frameCount = 0;
    this.fpsTimer = setInterval(() => {
      const now = Date.now();
      const elapsed = (now - this.lastFpsAt) / 1000;
      this.setStatus({ fps: elapsed > 0 ? Math.round(this.frameCount / elapsed) : 0 });
      this.frameCount = 0;
      this.lastFpsAt = now;
    }, 1000);
  }

  private stopFps(): void {
    if (this.fpsTimer !== null) clearInterval(this.fpsTimer);
    this.fpsTimer = null;
  }

  private setStatus(patch: Partial<ControllerStatus>): void {
    this._status = { ...this._status, ...patch };
    this.emit('status', this._status);
  }

  private emit<K extends keyof ControllerEvents>(
    event: K,
    ...args: ControllerEvents[K]
  ): void {
    const set = this.listeners.get(event);
    if (set === undefined) return;
    for (const listener of set) {
      (listener as unknown as (...a: ControllerEvents[K]) => void)(...args);
    }
  }
}

/** 把 WebSocket 包装成最小 Transport（只实现 Session 需要的部分）。 */
function websocketTransport(
  socket: WebSocket,
  path: 'lan' | 'direct' | 'relay',
  peer: string,
): import('@sglink/transport').Transport {
  const emitter = new (class extends EventTarget {})();
  const listeners = new Map<string, Set<(...args: unknown[]) => void>>();
  const emit = (event: string, ...args: unknown[]): void => {
    const set = listeners.get(event);
    if (set === undefined) return;
    for (const listener of set) listener(...args);
  };

  socket.onmessage = (event) => {
    if (event.data instanceof ArrayBuffer) emit('data', new Uint8Array(event.data));
  };
  socket.onclose = () => emit('close', 'websocket closed');
  socket.onerror = () => emit('error', new Error('websocket error'));

  const transport = {
    path,
    peer,
    state: 'open' as const,
    bytesOut: 0,
    bytesIn: 0,
    send(frame: Uint8Array): boolean {
      if (socket.readyState !== WebSocket.OPEN) return false;
      socket.send(frame);
      transport.bytesOut += frame.length;
      return true;
    },
    close(reason = 'closed'): void {
      socket.close();
      emit('close', reason);
    },
    on(event: string, listener: (...args: unknown[]) => void): () => void {
      let set = listeners.get(event);
      if (set === undefined) {
        set = new Set();
        listeners.set(event, set);
      }
      set.add(listener);
      return () => set!.delete(listener);
    },
    once(event: string, listener: (...args: unknown[]) => void): () => void {
      const wrapped = (...args: unknown[]): void => {
        transport.off(event, wrapped);
        listener(...args);
      };
      return transport.on(event, wrapped);
    },
    off(event: string, listener: (...args: unknown[]) => void): void {
      listeners.get(event)?.delete(listener);
    },
    removeAllListeners(): void {
      listeners.clear();
    },
    emit,
  };
  return transport as unknown as import('@sglink/transport').Transport;
}

/** 十六进制转字节。 */
function fromHex(text: string): Uint8Array {
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(text.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}
