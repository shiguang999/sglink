/**
 * 端到端集成测试（M1 验收的核心）。
 *
 * 验证的是 PRD 里最硬的那条链路：
 *
 * ```
 * 配对 → 经服务端信令拿中继房间 → 两端连中继 → 端到端握手 → 加密传输
 * ```
 *
 * 与单元测试的区别：这里全部用**真实组件**——真 WebSocket、真中继、
 * 真 X25519 握手、真 XChaCha20-Poly1305。唯一被替换的是"屏幕采集"，
 * 用内存里生成的字节代替视频帧。
 */

import { afterEach, describe, expect, it } from 'vitest';
import { WebSocket } from 'ws';

import {
  Identity,
  InitiatorHandshake,
  ResponderHandshake,
  SecureChannel,
  decodeEnvelope,
  encodeEnvelope,
  expectBody,
  message,
  request,
  type Envelope,
} from '@sglink/protocol';
import { Session } from '@sglink/session';
import { WebSocketTransport } from '@sglink/transport';

import { SgLinkServer } from '../src/server.js';
import { SignalType, registerPayload } from '../src/protocol.js';

let server: SgLinkServer | null = null;

afterEach(async () => {
  if (server !== null) {
    await server.stop();
    server = null;
  }
});

async function startServer(): Promise<{ port: number; wsBase: string }> {
  const s = new SgLinkServer({ port: 0, host: '127.0.0.1' });
  const { port } = await s.start();
  server = s;
  return { port, wsBase: `ws://127.0.0.1:${port}` };
}

/** 信令客户端（测试辅助）。 */
class SignalPeer {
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

  static async connect(wsBase: string): Promise<SignalPeer> {
    const socket = new WebSocket(`${wsBase}/signal`);
    await new Promise<void>((resolve, reject) => {
      socket.once('open', () => resolve());
      socket.once('error', reject);
    });
    return new SignalPeer(socket);
  }

  async call(type: string, body: unknown): Promise<Envelope> {
    const id = this.nextId++;
    const promise = new Promise<Envelope>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`timeout: ${type}`)), 8000);
      this.pending.set(id, (reply) => {
        clearTimeout(timer);
        resolve(reply);
      });
    });
    this.socket.send(encodeEnvelope(request(type, id, body)), { binary: true });
    return promise;
  }

  async waitEvent(type: string, timeoutMs = 5000): Promise<Envelope> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const index = this.events.findIndex((e) => e.t === type);
      if (index >= 0) return this.events.splice(index, 1)[0]!;
      if (Date.now() > deadline) throw new Error(`no ${type} event`);
      await new Promise((r) => setTimeout(r, 10));
    }
  }

  async register(name: string): Promise<void> {
    const ts = Date.now();
    const nonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(nonce);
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
    if (reply.t === 'error') throw new Error(`register failed: ${JSON.stringify(reply.b)}`);
  }

  close(): void {
    this.socket.close();
  }
}

/**
 * 在一条中继连接上完成端到端握手，返回双方的 SecureChannel。
 *
 * 注意：握手消息走的是"原始加密前"的帧，所以这里先建立握手，
 * 之后所有业务数据都用 SecureChannel 包。
 */
async function handshakeOverRelay(
  transportA: WebSocketTransport,
  transportB: WebSocketTransport,
  a: Identity,
  b: Identity,
): Promise<{ channelA: SecureChannel; channelB: SecureChannel }> {
  // A 发起
  const hs = new InitiatorHandshake(a);
  const helloEnv = message('hello', {
    eph: hs.hello.eph,
    identity: hs.hello.identity,
    sig: hs.hello.sig,
  });

  const helloReceived = new Promise<Envelope>((resolve) => {
    transportB.once('data', (frame) => {
      // 握手期不加密，帧就是 CBOR 信封
      resolve(decodeEnvelope(frame));
    });
  });
  transportA.send(encodeEnvelope(helloEnv));

  const hello = await helloReceived;
  const helloBody = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
    hello,
    'hello',
  );

  const responderHs = ResponderHandshake.accept(
    b,
    { eph: helloBody.eph, identity: helloBody.identity, sig: helloBody.sig },
    a.publicKey,
  );

  const replyEnv = message('hello.ok', {
    eph: responderHs.reply.eph,
    identity: responderHs.reply.identity,
    sig: responderHs.reply.sig,
  });

  const replyReceived = new Promise<Envelope>((resolve) => {
    transportA.once('data', (frame) => resolve(decodeEnvelope(frame)));
  });
  transportB.send(encodeEnvelope(replyEnv));

  const reply = await replyReceived;
  const replyBody = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
    reply,
    'hello.ok',
  );

  const keys = hs.complete(
    { eph: replyBody.eph, identity: replyBody.identity, sig: replyBody.sig },
    b.publicKey,
  );

  return {
    channelA: new SecureChannel(keys, 'initiator'),
    channelB: new SecureChannel(responderHs.sessionKeys(), 'responder'),
  };
}

describe('端到端：配对 → 中继 → 加密会话', () => {
  it('两设备经自建中继完成加密握手与双向通信', async () => {
    const { wsBase } = await startServer();

    // 1. 两端注册到信令服务器
    const a = await SignalPeer.connect(wsBase);
    const b = await SignalPeer.connect(wsBase);
    await a.register('主控端 PC');
    await b.register('被控端 PC');

    // 2. 主控端申请中继房间
    const grantReply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 'e2e-session',
    });
    expect(grantReply.t).toBe(SignalType.RelayGrant);
    const room = (grantReply.b as { room: string }).room;

    // 3. 两端各自连中继
    const aId = Buffer.from(a.identity.id).toString('hex');
    const bId = Buffer.from(b.identity.id).toString('hex');
    const transportA = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${aId}`,
      path: 'relay',
      peer: bId,
    });
    const transportB = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${bId}`,
      path: 'relay',
      peer: aId,
    });
    await Promise.all([transportA.waitOpen(), transportB.waitOpen()]);

    // 4. 端到端握手（服务端看不到密钥）
    const { channelA, channelB } = await handshakeOverRelay(
      transportA,
      transportB,
      a.identity,
      b.identity,
    );
    expect(channelA.sessionId).toBe(channelB.sessionId);

    // 5. 建立会话层
    const sessionA = new Session({
      transport: transportA,
      localId: aId,
      peerId: bId,
      seal: (p) => channelA.send(p),
      open: (s) => channelA.receive(s),
      heartbeatMs: 60_000,
      qualityIntervalMs: 60_000,
    });
    const sessionB = new Session({
      transport: transportB,
      localId: bId,
      peerId: aId,
      seal: (p) => channelB.send(p),
      open: (s) => channelB.receive(s),
      heartbeatMs: 60_000,
      qualityIntervalMs: 60_000,
    });

    // 6. 业务：被控端回显
    sessionB.on('message', (env) => {
      if (env.t === 'screen.request' && env.id !== undefined) {
        sessionB.respond(env.id, 'screen.request.ok', {
          display: 0,
          width: 1920,
          height: 1080,
        });
      }
    });

    const info = await sessionA.request<{ display: number; width: number; height: number }>(
      'screen.request',
      { control: true },
    );
    expect(info.width).toBe(1920);

    // 7. 媒体流：模拟一帧"屏幕数据"
    const frameReceived = new Promise<Uint8Array>((resolve) => {
      sessionB.once('stream', (_id, payload) => resolve(payload));
    });
    const fakeFrame = new Uint8Array(64 * 1024);
    for (let i = 0; i < fakeFrame.length; i++) fakeFrame[i] = i & 0xff;
    sessionA.sendStream(1, fakeFrame);
    const received = await frameReceived;
    expect(received.length).toBe(fakeFrame.length);
    expect(received[1234]).toBe(fakeFrame[1234]);

    sessionA.close();
    sessionB.close();
    a.close();
    b.close();
  });

  it('中继只转发密文，服务端无法解密业务内容', async () => {
    const { wsBase } = await startServer();
    const a = await SignalPeer.connect(wsBase);
    const b = await SignalPeer.connect(wsBase);
    await a.register('A');
    await b.register('B');

    const grantReply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 'privacy',
    });
    const room = (grantReply.b as { room: string }).room;

    const aId = Buffer.from(a.identity.id).toString('hex');
    const bId = Buffer.from(b.identity.id).toString('hex');
    const transportA = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${aId}`,
      path: 'relay',
      peer: bId,
    });
    const transportB = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${bId}`,
      path: 'relay',
      peer: aId,
    });
    await Promise.all([transportA.waitOpen(), transportB.waitOpen()]);
    const { channelA, channelB } = await handshakeOverRelay(
      transportA,
      transportB,
      a.identity,
      b.identity,
    );

    // 抓取中继上流动的字节
    const wireBytes: Uint8Array[] = [];
    transportB.on('data', (frame) => wireBytes.push(frame));

    const plaintext = new TextEncoder().encode('机密文件内容：银行卡号 6222 0000 0000 0000');
    const sealed = channelA.send(plaintext);
    transportA.send(sealed);
    await new Promise((r) => setTimeout(r, 100));

    expect(wireBytes.length).toBe(1);
    const wire = wireBytes[0]!;
    // 中继看到的字节里不应包含明文子串
    const wireText = Buffer.from(wire).toString('latin1');
    const plainText = Buffer.from(plaintext).toString('latin1');
    expect(wireText.includes(plainText)).toBe(false);
    expect(wireText.includes('6222')).toBe(false);
    expect(wireText.includes('机密')).toBe(false);

    // 但接收方能正确解出
    expect(new TextDecoder().decode(channelB.receive(wire))).toBe(
      '机密文件内容：银行卡号 6222 0000 0000 0000',
    );

    transportA.close();
    transportB.close();
    a.close();
    b.close();
  });

  it('未配对设备无法冒充身份完成握手', async () => {
    const { wsBase } = await startServer();
    const a = await SignalPeer.connect(wsBase);
    const b = await SignalPeer.connect(wsBase);
    await a.register('A');
    await b.register('B');

    const grantReply = await a.call(SignalType.RelayRequest, {
      peer: b.identity.id,
      session: 'mitm',
    });
    const room = (grantReply.b as { room: string }).room;

    const aId = Buffer.from(a.identity.id).toString('hex');
    const bId = Buffer.from(b.identity.id).toString('hex');
    const transportA = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${aId}`,
      path: 'relay',
      peer: bId,
    });
    const transportB = WebSocketTransport.connect({
      url: `${wsBase}/relay?room=${room}&member=${bId}`,
      path: 'relay',
      peer: aId,
    });
    await Promise.all([transportA.waitOpen(), transportB.waitOpen()]);

    // 攻击者冒充 A 发起握手，但用自己生成的密钥
    const attacker = Identity.generate();
    const hs = new InitiatorHandshake(attacker);
    const helloEnv = message('hello', {
      eph: hs.hello.eph,
      identity: hs.hello.identity,
      sig: hs.hello.sig,
    });

    const helloReceived = new Promise<Envelope>((resolve) => {
      transportB.once('data', (frame) => resolve(decodeEnvelope(frame)));
    });
    transportA.send(encodeEnvelope(helloEnv));
    const hello = await helloReceived;
    const helloBody = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
      hello,
      'hello',
    );

    // B 用"配对记录里的 A 公钥"校验，必须失败
    expect(() =>
      ResponderHandshake.accept(
        b.identity,
        { eph: helloBody.eph, identity: helloBody.identity, sig: helloBody.sig },
        a.identity.publicKey,
      ),
    ).toThrow();

    transportA.close();
    transportB.close();
    a.close();
    b.close();
  });
});
