import { afterEach, describe, expect, it } from 'vitest';
import { WebSocket } from 'ws';

import {
  decodeEnvelope,
  encodeEnvelope,
  Identity,
  message,
  request,
  type Envelope,
} from '@sglink/protocol';

import { SgLinkServer } from '../src/server.js';
import { SignalType } from '../src/protocol.js';

let server: SgLinkServer | null = null;

afterEach(async () => {
  if (server !== null) {
    await server.stop();
    server = null;
  }
});

async function startServer(): Promise<{ server: SgLinkServer; base: string; wsBase: string }> {
  const s = new SgLinkServer({ port: 0, host: '127.0.0.1' });
  const { port } = await s.start();
  server = s;
  return { server: s, base: `http://127.0.0.1:${port}`, wsBase: `ws://127.0.0.1:${port}` };
}

/** 一个简单的信令客户端，用于测试。 */
class SignalClient {
  private readonly socket: WebSocket;
  private readonly pending = new Map<number, (env: Envelope) => void>();
  private readonly events: Envelope[] = [];
  private nextId = 1;
  readonly identity = Identity.generate();

  private constructor(socket: WebSocket) {
    this.socket = socket;
    socket.on('message', (data, isBinary) => {
      if (!isBinary) return;
      const env = decodeEnvelope(new Uint8Array(data as Buffer));
      if (env.re !== undefined) {
        const resolver = this.pending.get(env.re);
        if (resolver !== undefined) {
          this.pending.delete(env.re);
          resolver(env);
          return;
        }
      }
      this.events.push(env);
    });
  }

  static async connect(wsBase: string): Promise<SignalClient> {
    const socket = new WebSocket(`${wsBase}/signal`);
    await new Promise<void>((resolve, reject) => {
      socket.once('open', () => resolve());
      socket.once('error', reject);
    });
    return new SignalClient(socket);
  }

  async call(type: string, body: unknown): Promise<Envelope> {
    const id = this.nextId++;
    const env = request(type, id, body);
    const promise = new Promise<Envelope>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`timeout waiting for ${type}`)), 5000);
      this.pending.set(id, (reply) => {
        clearTimeout(timer);
        resolve(reply);
      });
    });
    this.socket.send(encodeEnvelope(env), { binary: true });
    return promise;
  }

  /** 取一条已收到的非应答消息。 */
  takeEvent(type: string): Envelope | undefined {
    const index = this.events.findIndex((e) => e.t === type);
    if (index < 0) return undefined;
    return this.events.splice(index, 1)[0];
  }

  async waitEvent(type: string, timeoutMs = 3000): Promise<Envelope> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const event = this.takeEvent(type);
      if (event !== undefined) return event;
      if (Date.now() > deadline) throw new Error(`no ${type} event received`);
      await new Promise((r) => setTimeout(r, 10));
    }
  }

  async register(name: string): Promise<void> {
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const { registerPayload } = await import('../src/protocol.js');
    const payload = registerPayload(this.identity.id, this.identity.publicKey, ts, nonce);
    const reply = await this.call(SignalType.Register, {
      id: this.identity.id,
      publicKey: this.identity.publicKey,
      name,
      kind: 'pc',
      protocol: 1,
      ts,
      nonce,
      sig: this.identity.sign(payload),
    });
    if (reply.t === 'error') {
      throw new Error(`register failed: ${JSON.stringify(reply.b)}`);
    }
  }

  close(): void {
    this.socket.close();
  }
}

describe('HTTP 端点', () => {
  it('/health 返回服务状态', async () => {
    const { base } = await startServer();
    const res = await fetch(`${base}/health`);
    expect(res.status).toBe(200);
    const body = (await res.json()) as { ok: boolean; devices: number };
    expect(body.ok).toBe(true);
    expect(body.devices).toBe(0);
  });

  it('未知路径返回 404', async () => {
    const { base } = await startServer();
    const res = await fetch(`${base}/nope`);
    expect(res.status).toBe(404);
  });
});

describe('设备注册', () => {
  it('合法注册成功', async () => {
    const { wsBase } = await startServer();
    const client = await SignalClient.connect(wsBase);
    await client.register('我的电脑');
    const res = await fetch(`http://127.0.0.1:${server!.port}/health`);
    const body = (await res.json()) as { devices: number };
    expect(body.devices).toBe(1);
    client.close();
  });

  it('拒绝错误签名', async () => {
    const { wsBase } = await startServer();
    const client = await SignalClient.connect(wsBase);
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const reply = await client.call(SignalType.Register, {
      id: client.identity.id,
      publicKey: client.identity.publicKey,
      name: 'fake',
      kind: 'pc',
      protocol: 1,
      ts,
      nonce,
      sig: new Uint8Array(64), // 全零签名
    });
    expect(reply.t).toBe('error');
    client.close();
  });

  it('拒绝过期时间戳', async () => {
    const { wsBase } = await startServer();
    const client = await SignalClient.connect(wsBase);
    const ts = Date.now() - 60 * 60 * 1000; // 一小时前
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const { registerPayload } = await import('../src/protocol.js');
    const payload = registerPayload(client.identity.id, client.identity.publicKey, ts, nonce);
    const reply = await client.call(SignalType.Register, {
      id: client.identity.id,
      publicKey: client.identity.publicKey,
      name: 'old',
      kind: 'pc',
      protocol: 1,
      ts,
      nonce,
      sig: client.identity.sign(payload),
    });
    expect(reply.t).toBe('error');
    client.close();
  });

  it('同一 nonce 不能重放', async () => {
    const { wsBase } = await startServer();
    const client = await SignalClient.connect(wsBase);
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
    const { registerPayload } = await import('../src/protocol.js');
    const payload = registerPayload(client.identity.id, client.identity.publicKey, ts, nonce);
    const body = {
      id: client.identity.id,
      publicKey: client.identity.publicKey,
      name: 'a',
      kind: 'pc',
      protocol: 1,
      ts,
      nonce,
      sig: client.identity.sign(payload),
    };
    const first = await client.call(SignalType.Register, body);
    expect(first.t).not.toBe('error');
    const second = await client.call(SignalType.Register, body);
    expect(second.t).toBe('error');
    client.close();
  });
});

describe('设备查询', () => {
  it('查询在线设备拿到地址', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    const b = await SignalClient.connect(wsBase);
    await a.register('A');
    await b.register('B');

    const reply = await a.call(SignalType.Lookup, { id: b.identity.id });
    expect(reply.t).toBe(SignalType.LookupResult);
    const body = reply.b as { online: boolean; name: string; addrs: string[] };
    expect(body.online).toBe(true);
    expect(body.name).toBe('B');
    expect(body.addrs.length).toBeGreaterThan(0);
    a.close();
    b.close();
  });

  it('查询不存在的设备返回 offline', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    await a.register('A');
    const stranger = Identity.generate();
    const reply = await a.call(SignalType.Lookup, { id: stranger.id });
    expect((reply.b as { online: boolean }).online).toBe(false);
    a.close();
  });
});

describe('中继房间', () => {
  it('为两端签发同一个房间', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    const b = await SignalClient.connect(wsBase);
    await a.register('A');
    await b.register('B');

    const reply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 'test-session',
    });
    expect(reply.t).toBe(SignalType.RelayGrant);
    const grant = reply.b as { room: string; url: string; expiresAt: number };
    expect(grant.room.length).toBeGreaterThan(0);
    expect(grant.expiresAt).toBeGreaterThan(Date.now());

    // 对端也应收到同一房间
    const peerGrant = await b.waitEvent(SignalType.RelayGrant);
    expect((peerGrant.b as { room: string }).room).toBe(grant.room);
    a.close();
    b.close();
  });

  it('对端离线时拒绝中继申请', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    await a.register('A');
    const stranger = Identity.generate();
    const reply = await a.call(SignalType.RelayRequest, {
      peer: stranger.id,
      session: 'x',
    });
    expect(reply.t).toBe('error');
    a.close();
  });
});

describe('中继转发（零知识）', () => {
  it('两端字节原样互通', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    const b = await SignalClient.connect(wsBase);
    await a.register('A');
    await b.register('B');

    const reply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 's1',
    });
    const room = (reply.b as { room: string }).room;
    await b.waitEvent(SignalType.RelayGrant);

    const aId = Buffer.from(a.identity.id).toString('hex');
    const bId = Buffer.from(b.identity.id).toString('hex');

    // 两端连中继
    const relayA = new WebSocket(`${wsBase}/relay?room=${room}&member=${aId}`);
    const relayB = new WebSocket(`${wsBase}/relay?room=${room}&member=${bId}`);
    await Promise.all([waitOpen(relayA), waitOpen(relayB)]);

    const received = new Promise<Buffer>((resolve) => {
      relayB.once('message', (data) => resolve(data as Buffer));
    });
    // 发一段"密文"（中继不应关心内容）
    const payload = Buffer.from('encrypted-bytes-不可解密', 'utf8');
    relayA.send(payload, { binary: true });

    const got = await received;
    expect(got.equals(payload)).toBe(true);

    relayA.close();
    relayB.close();
    a.close();
    b.close();
  });

  it('拒绝未授权成员进入房间', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    const b = await SignalClient.connect(wsBase);
    await a.register('A');
    await b.register('B');
    const reply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 's2',
    });
    const room = (reply.b as { room: string }).room;

    const intruder = Buffer.from(Identity.generate().id).toString('hex');
    const socket = new WebSocket(`${wsBase}/relay?room=${room}&member=${intruder}`);
    const closeCode = await new Promise<number>((resolve) => {
      socket.once('close', (code) => resolve(code));
      socket.once('error', () => resolve(-1));
    });
    expect(closeCode).toBe(1008);
    a.close();
    b.close();
  });

  it('缺少参数时拒绝连接', async () => {
    const { wsBase } = await startServer();
    const socket = new WebSocket(`${wsBase}/relay`);
    const closeCode = await new Promise<number>((resolve) => {
      socket.once('close', (code) => resolve(code));
      socket.once('error', () => resolve(-1));
    });
    expect(closeCode).toBe(1008);
  });

  it('房间满后拒绝第三个成员', async () => {
    const { wsBase } = await startServer();
    const a = await SignalClient.connect(wsBase);
    const b = await SignalClient.connect(wsBase);
    await a.register('A');
    await b.register('B');
    const reply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 's3',
    });
    const room = (reply.b as { room: string }).room;
    await b.waitEvent(SignalType.RelayGrant);

    const aId = Buffer.from(a.identity.id).toString('hex');
    const bId = Buffer.from(b.identity.id).toString('hex');
    const relayA = new WebSocket(`${wsBase}/relay?room=${room}&member=${aId}`);
    await waitOpen(relayA);
    const relayB = new WebSocket(`${wsBase}/relay?room=${room}&member=${bId}`);
    await waitOpen(relayB);

    // 同一成员重复连（第三个连接）
    const third = new WebSocket(`${wsBase}/relay?room=${room}&member=${aId}`);
    const code = await new Promise<number>((resolve) => {
      third.once('close', (c) => resolve(c));
      third.once('error', () => resolve(-1));
    });
    expect(code).toBe(1008);

    relayA.close();
    relayB.close();
    a.close();
    b.close();
  });
});

function waitOpen(socket: WebSocket): Promise<void> {
  if (socket.readyState === WebSocket.OPEN) return Promise.resolve();
  return new Promise((resolve, reject) => {
    socket.once('open', () => resolve());
    socket.once('error', reject);
  });
}
