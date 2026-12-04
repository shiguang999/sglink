/**
 * 基于 WebSocket 的传输（协议 §2.2）。
 *
 * 选择 WebSocket 而非裸 TCP 的原因：
 * - 浏览器控制端只有 WebSocket 可用，Node 端用同一协议才能与浏览器互通；
 * - 能穿过只放行 HTTPS/443 的企业网络（PRD §7「仅有 HTTPS 出口」）；
 * - 天然带帧边界，不需要自己处理粘包（分帧仍在应用层做，因为要统一
 *   Node 的 `ws` 与浏览器的原生 WebSocket 行为）。
 *
 * 局域网直连与中继走的是同一实现，区别只在 URL：
 * - 局域网：`ws://192.168.1.20:47654/session`
 * - 中继：`wss://relay.example.com/relay/<roomId>`
 */

import { WebSocket } from 'ws';

import { FrameDecoder, FrameError, MAX_FRAME_LEN, encodeFrame } from '@sglink/protocol';

import {
  BaseTransport,
  CONNECT_TIMEOUT_MS,
  PathKind,
  TransportError,
} from './transport.js';

/** WebSocket 子协议名，用于握手时识别 SgLink 流量。 */
export const WS_SUBPROTOCOL = 'sglink.v0';

export interface WebSocketTransportOptions {
  /** 完整 URL。 */
  url: string;
  /** 路径类型（由调用方按 URL 语义决定）。 */
  path: PathKind;
  /** 对端标识，仅用于日志与统计。 */
  peer: string;
  /** 连接超时，默认 8 秒。 */
  timeoutMs?: number;
  /** 额外请求头（Node 端有效，用于携带令牌）。 */
  headers?: Record<string, string>;
  /** 单帧上限，媒体通道可放宽。 */
  maxFrameLen?: number;
}

/**
 * WebSocket 传输。
 *
 * 二进制消息即一帧加密负载；文本消息不用于业务（保留给协议外的心跳/调试）。
 */
export class WebSocketTransport extends BaseTransport {
  readonly path: PathKind;
  readonly peer: string;

  private readonly socket: WebSocket;
  private readonly decoder: FrameDecoder;
  private readonly timeout: NodeJS.Timeout;

  private constructor(options: WebSocketTransportOptions) {
    super();
    this.path = options.path;
    this.peer = options.peer;
    this.decoder = new FrameDecoder(options.maxFrameLen ?? MAX_FRAME_LEN);

    this.socket = new WebSocket(options.url, WS_SUBPROTOCOL, {
      headers: options.headers,
      handshakeTimeout: options.timeoutMs ?? CONNECT_TIMEOUT_MS,
      // 会话层自己做心跳，底层不再额外 ping，避免重复与误判。
      perMessageDeflate: false,
      maxPayload: (options.maxFrameLen ?? MAX_FRAME_LEN) + 16,
    });

    this.timeout = setTimeout(() => {
      this.fail(new TransportError(`connect to ${options.url} timed out`, 'timeout'));
    }, options.timeoutMs ?? CONNECT_TIMEOUT_MS);
    this.timeout.unref?.();

    this.socket.on('open', () => {
      clearTimeout(this.timeout);
      this.markOpen();
    });
    this.socket.on('message', (data, isBinary) => {
      if (!isBinary) return; // 文本消息忽略
      const chunk = toBytes(data);
      try {
        for (const frame of this.decoder.push(chunk)) this.deliver(frame);
      } catch (e) {
        this.fail(
          e instanceof FrameError
            ? new TransportError(`bad frame from ${options.url}: ${e.message}`, 'closed', false)
            : (e as Error),
        );
      }
    });
    this.socket.on('close', (code, reason) => {
      clearTimeout(this.timeout);
      if (this.state === 'open') this.close(`peer closed (${code} ${reason.toString()})`);
      else if (this.state === 'connecting') {
        this.fail(new TransportError(`connect closed (${code})`, 'connect-failed'));
      }
    });
    this.socket.on('error', (error) => {
      clearTimeout(this.timeout);
      if (this.state === 'connecting') {
        this.fail(new TransportError(`connect failed: ${error.message}`, 'connect-failed'));
      } else {
        this.emit('error', error);
      }
    });
  }

  /** 连接到一个地址。 */
  static connect(options: WebSocketTransportOptions): WebSocketTransport {
    return new WebSocketTransport(options);
  }

  /** 等待进入 open 或失败。 */
  waitOpen(): Promise<void> {
    if (this.state === 'open') return Promise.resolve();
    return new Promise((resolve, reject) => {
      const onOpen = (): void => {
        cleanup();
        resolve();
      };
      const onError = (error: Error): void => {
        cleanup();
        reject(error);
      };
      const onClose = (reason: string): void => {
        cleanup();
        reject(new TransportError(`closed before open: ${reason}`, 'connect-failed'));
      };
      const cleanup = (): void => {
        this.off('open', onOpen);
        this.off('error', onError);
        this.off('close', onClose);
      };
      this.once('open', onOpen);
      this.once('error', onError);
      this.once('close', onClose);
    });
  }

  protected writeNow(frame: Uint8Array): boolean {
    if (this.socket.readyState !== WebSocket.OPEN) return false;
    // 背压：缓冲超过 4 MiB 时拒绝，让上层降码率（PRD FR-4.3）。
    if (this.socket.bufferedAmount > 4 * 1024 * 1024) return false;
    this.socket.send(encodeFrame(frame), { binary: true }, (error) => {
      if (error) this.fail(error);
    });
    this.accountOut(frame.length);
    return true;
  }

  protected shutdown(): void {
    clearTimeout(this.timeout);
    this.decoder.reset();
    try {
      this.socket.close(1000, 'normal');
    } catch {
      this.socket.terminate();
    }
  }
}

function toBytes(data: unknown): Uint8Array {
  if (data instanceof Uint8Array) return data;
  if (Buffer.isBuffer(data)) return new Uint8Array(data);
  if (Array.isArray(data)) return new Uint8Array(Buffer.concat(data as Buffer[]));
  if (typeof data === 'string') return new TextEncoder().encode(data);
  return new Uint8Array(0);
}
