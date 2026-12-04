/**
 * SgLink 服务端（协议 §10）。
 *
 * 一个进程同时提供三件事：
 * 1. `GET /health`  —— 健康检查（部署与负载均衡用）；
 * 2. `GET /signal`  —— 信令 WebSocket（注册、查询、房间申请）；
 * 3. `GET /relay`   —— 中继 WebSocket（零知识字节转发）。
 *
 * 设计取舍：
 * - 用同一个 HTTP 端口承载两类 WebSocket，靠 path 区分。部署时只需暴露一个端口，
 *   对"企业网只放行 443"的场景最友好（PRD §7）。
 * - 信令与中继在**同一进程**但**不同连接**：这样中继连接是纯粹的哑管道，
 *   代码上无法访问信令里的身份信息，从结构上保证零知识。
 * - 不使用任何外部数据库：设备表与房间表都在内存里。这是有意的——
 *   服务端重启后设备重连即可，不留下任何用户数据（符合 PRD 的"无云存储"）。
 */

import { createServer, type IncomingMessage, type Server } from 'node:http';
import { randomBytes } from 'node:crypto';
import type { AddressInfo } from 'node:net';

import { WebSocketServer, type WebSocket } from 'ws';

import { decodeEnvelope, encodeEnvelope, errorReply, message, type Envelope } from '@sglink/protocol';

import { DeviceRegistry } from './registry.js';
import { RelayHub } from './relay.js';
import {
  LookupBody,
  RegisterBody,
  RelayRequestBody,
  SignalType,
  type LookupResultBody,
  type RegisterOkBody,
  type RelayGrantBody,
} from './protocol.js';

/** 服务端配置。 */
export interface ServerOptions {
  /** 监听端口，0 表示随机（测试用）。 */
  port?: number;
  /** 监听地址。 */
  host?: string;
  /** 房间有效期（毫秒）。 */
  roomTtlMs?: number;
  /** 日志函数，默认不输出。 */
  log?: (message: string) => void;
}

/** 一条已连接的信令会话。 */
interface SignalSession {
  socket: WebSocket;
  deviceIdHex: string | null;
  /** 客户端自报的局域网地址。 */
  lanAddrs: string[];
  /** 服务端观察到的公网地址。 */
  observedAddr: string | null;
}

/**
 * SgLink 服务端。
 */
export class SgLinkServer {
  readonly registry: DeviceRegistry;
  readonly relayHub: RelayHub;

  private readonly http: Server;
  private readonly signalWss: WebSocketServer;
  private readonly relayWss: WebSocketServer;
  private readonly sessions = new Map<string, SignalSession>();
  /** roomId → 已加入的中继连接（最多 2 个）。 */
  private readonly relayMembers = new Map<string, Map<string, WebSocket>>();
  private readonly log: (message: string) => void;
  private readonly options: ServerOptions;
  private sweepTimer: NodeJS.Timeout | null = null;
  private started = false;

  constructor(options: ServerOptions = {}) {
    this.options = options;
    this.log = options.log ?? (() => {});
    this.registry = new DeviceRegistry();
    this.relayHub = new RelayHub({
      roomTtlMs: options.roomTtlMs ?? 10 * 60 * 1000,
    });

    this.http = createServer((req, res) => this.handleHttp(req, res));
    this.signalWss = new WebSocketServer({ noServer: true });
    this.relayWss = new WebSocketServer({ noServer: true });

    this.http.on('upgrade', (req, socket, head) => {
      const url = new URL(req.url ?? '/', 'http://localhost');
      if (url.pathname === '/signal') {
        this.signalWss.handleUpgrade(req, socket, head, (ws) => this.onSignal(ws, req));
      } else if (url.pathname === '/relay') {
        this.relayWss.handleUpgrade(req, socket, head, (ws) => this.onRelay(ws, req));
      } else {
        socket.destroy();
      }
    });
  }

  /** 启动并返回实际监听地址。 */
  async start(): Promise<{ port: number; host: string }> {
    if (this.started) throw new Error('server already started');
    this.started = true;
    await new Promise<void>((resolve, reject) => {
      this.http.once('error', reject);
      this.http.listen(this.options.port ?? 0, this.options.host ?? '0.0.0.0', () => {
        this.http.off('error', reject);
        resolve();
      });
    });
    const address = this.http.address() as AddressInfo;
    // 定期清理离线设备与过期房间
    this.sweepTimer = setInterval(() => {
      const removed = this.registry.sweep();
      for (const id of removed) this.broadcastOffline(id);
      this.relayHub.sweep();
    }, 10_000);
    this.sweepTimer.unref?.();
    this.log(`sglink-server listening on ${address.address}:${address.port}`);
    return { port: address.port, host: address.address };
  }

  /** 关闭服务端。 */
  async stop(): Promise<void> {
    if (this.sweepTimer !== null) clearInterval(this.sweepTimer);
    this.sweepTimer = null;
    for (const session of this.sessions.values()) session.socket.close(1001, 'shutting down');
    this.sessions.clear();
    this.relayMembers.clear();
    this.relayHub.dispose();
    this.signalWss.close();
    this.relayWss.close();
    await new Promise<void>((resolve) => this.http.close(() => resolve()));
    this.started = false;
  }

  /** 服务端 HTTP 端口（启动后有效）。 */
  get port(): number {
    const address = this.http.address() as AddressInfo | null;
    return address?.port ?? 0;
  }

  // -------------------------------------------------------------------------
  // HTTP
  // -------------------------------------------------------------------------

  private handleHttp(req: IncomingMessage, res: import('node:http').ServerResponse): void {
    const url = new URL(req.url ?? '/', 'http://localhost');
    if (url.pathname === '/health') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          ok: true,
          devices: this.registry.size,
          rooms: this.relayHub.size,
          uptime: process.uptime(),
        }),
      );
      return;
    }
    if (url.pathname === '/') {
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('SgLink server\n\n/health  /signal (ws)  /relay (ws)\n');
      return;
    }
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('not found');
  }

  // -------------------------------------------------------------------------
  // 信令
  // -------------------------------------------------------------------------

  private onSignal(socket: WebSocket, req: IncomingMessage): void {
    const session: SignalSession = {
      socket,
      deviceIdHex: null,
      lanAddrs: [],
      observedAddr: observeAddress(req),
    };

    socket.on('message', (data, isBinary) => {
      if (!isBinary) return;
      let env: Envelope;
      try {
        env = decodeEnvelope(new Uint8Array(data as Buffer));
      } catch (e) {
        this.sendError(socket, undefined, 1, `malformed message: ${(e as Error).message}`);
        return;
      }
      try {
        this.onSignalMessage(session, env);
      } catch (e) {
        this.sendError(socket, env.id, 7, (e as Error).message);
      }
    });

    socket.on('close', () => {
      if (session.deviceIdHex !== null) {
        this.sessions.delete(session.deviceIdHex);
        this.broadcastOffline(session.deviceIdHex);
      }
    });
    socket.on('error', () => {
      // close 会跟上
    });
  }

  private onSignalMessage(session: SignalSession, env: Envelope): void {
    switch (env.t) {
      case SignalType.Register: {
        const body = env.b as RegisterBody;
        const result = this.registry.register(body, session.observedAddr, session.lanAddrs);
        if (!result.ok) {
          this.sendError(session.socket, env.id, 2, result.reason ?? 'registration failed');
          return;
        }
        session.deviceIdHex = Buffer.from(body.id).toString('hex');
        this.sessions.set(session.deviceIdHex, session);
        const okBody: RegisterOkBody = { ts: Date.now(), heartbeatMs: 15_000 };
        this.sendReply(session.socket, env.id, SignalType.RegisterOk, okBody);
        return;
      }

      case SignalType.Lookup: {
        const body = env.b as LookupBody;
        const targetHex = Buffer.from(body.id).toString('hex');
        const record = this.registry.get(targetHex);
        const online = this.registry.isOnline(targetHex);
        const result: LookupResultBody = { online };
        if (record !== undefined) {
          result.publicKey = record.publicKey;
          result.name = record.name;
          const addrs: string[] = [];
          if (record.observedAddr !== null) addrs.push(record.observedAddr);
          addrs.push(...record.lanAddrs);
          result.addrs = addrs;
          result.relay = true;
        }
        this.sendReply(session.socket, env.id, SignalType.LookupResult, result);
        return;
      }

      case SignalType.RelayRequest: {
        const body = env.b as RelayRequestBody;
        const self = session.deviceIdHex;
        if (self === null) {
          this.sendError(session.socket, env.id, 2, 'register before requesting a relay');
          return;
        }
        const peerHex = Buffer.from(body.peer).toString('hex');
        if (!this.registry.isOnline(peerHex)) {
          this.sendError(session.socket, env.id, 4, 'peer is offline');
          return;
        }
        const room = this.relayHub.createPair(self, peerHex);
        const grant: RelayGrantBody = {
          room: room.id,
          url: '/relay',
          expiresAt: room.expiresAt,
        };
        this.sendReply(session.socket, env.id, SignalType.RelayGrant, grant);

        // 通知对端：有人要中继连你，房间已备好
        const peerSession = this.sessions.get(peerHex);
        if (peerSession !== undefined) {
          this.send(peerSession.socket, message(SignalType.RelayGrant, grant));
        }
        return;
      }

      case SignalType.Ping: {
        this.send(session.socket, { ...message(SignalType.Pong), re: env.id });
        if (session.deviceIdHex !== null) this.registry.touch(session.deviceIdHex);
        return;
      }

      default:
        this.sendError(session.socket, env.id, 1, `unknown signal type ${env.t}`);
    }
  }

  // -------------------------------------------------------------------------
  // 中继
  // -------------------------------------------------------------------------

  /**
   * 中继连接。
   *
   * 握手：客户端连 `wss://host/relay?room=<id>&member=<deviceIdHex>`。
   * 服务端校验成员确实被分配在该房间后，把两端配对并**原样转发**后续所有字节。
   * 从这一刻起，服务端不再解析任何内容。
   */
  private onRelay(socket: WebSocket, req: IncomingMessage): void {
    const url = new URL(req.url ?? '/', 'http://localhost');
    const roomId = url.searchParams.get('room');
    const member = url.searchParams.get('member');
    if (roomId === null || member === null) {
      socket.close(1008, 'missing room or member');
      return;
    }
    if (!this.relayHub.canJoin(roomId, member)) {
      socket.close(1008, 'not authorized for this room');
      return;
    }

    let members = this.relayMembers.get(roomId);
    if (members === undefined) {
      members = new Map();
      this.relayMembers.set(roomId, members);
    }
    if (members.size >= 2) {
      socket.close(1008, 'room is full');
      return;
    }
    members.set(member, socket);
    this.log(`relay room ${roomId}: ${member.slice(0, 8)} joined (${members.size}/2)`);

    socket.on('message', (data, isBinary) => {
      if (!isBinary) return;
      // 纯转发：找到同房间的另一个成员，原样发过去。
      for (const [otherMember, otherSocket] of members!) {
        if (otherMember === member) continue;
        if (otherSocket.readyState === otherSocket.OPEN) {
          otherSocket.send(data as Buffer, { binary: true });
        }
      }
    });

    socket.on('close', () => {
      members!.delete(member);
      this.relayHub.leave(roomId, member);
      // 通知对端"房间空了"，让它走降级/重连
      for (const [, otherSocket] of members!) {
        if (otherSocket.readyState === otherSocket.OPEN) {
          otherSocket.close(1001, 'peer left');
        }
      }
      if (members!.size === 0) this.relayMembers.delete(roomId);
    });
    socket.on('error', () => {
      // close 会跟上
    });
  }

  // -------------------------------------------------------------------------
  // 辅助
  // -------------------------------------------------------------------------

  private send(socket: WebSocket, env: Envelope): void {
    if (socket.readyState !== socket.OPEN) return;
    socket.send(encodeEnvelope(env), { binary: true });
  }

  /**
   * 发送应答。
   *
   * 必须用 `re` 指向请求的 `id`，客户端才能按请求号匹配；
   * 用 `id` 会让客户端永远等不到应答（曾经踩过这个坑）。
   */
  private sendReply(
    socket: WebSocket,
    re: number | undefined,
    type: string,
    body: unknown,
  ): void {
    const env: Envelope = { t: type, b: body };
    if (re !== undefined) env.re = re;
    this.send(socket, env);
  }

  private sendError(
    socket: WebSocket,
    re: number | undefined,
    code: number,
    msg: string,
  ): void {
    this.send(socket, errorReply(re, code, msg));
  }

  private broadcastOffline(deviceIdHex: string): void {
    const body = { id: Buffer.from(deviceIdHex, 'hex') };
    for (const [id, session] of this.sessions) {
      if (id === deviceIdHex) continue;
      this.send(session.socket, message(SignalType.PeerOffline, body));
    }
  }
}

/** 从 HTTP 请求推导对端公网地址。 */
function observeAddress(req: IncomingMessage): string | null {
  // 反向代理场景优先信任 X-Forwarded-For 的第一项
  const forwarded = req.headers['x-forwarded-for'];
  const forwardedHost = req.headers['x-forwarded-host'];
  const raw =
    typeof forwarded === 'string'
      ? forwarded.split(',')[0]!.trim()
      : req.socket.remoteAddress ?? null;
  if (raw === null) return null;
  const port = req.socket.remotePort;
  if (port === undefined) return raw;
  // 注意：这是 TCP 源端口，不是客户端的 UDP 端口；真正的打洞端口由客户端自报。
  return `${normalizeIp(raw)}:${port}`;
}

function normalizeIp(ip: string): string {
  // IPv4-mapped IPv6 转成 IPv4，便于客户端解析
  if (ip.startsWith('::ffff:')) return ip.slice(7);
  return ip;
}
