/**
 * 端到端演示脚本（M1 验收）。
 *
 * 一条命令验证完整链路：
 *
 * ```
 *   1. 起一个信令/中继服务器
 *   2. 两个设备身份互相配对
 *   3. 主控端申请中继房间
 *   4. 两端连中继、完成端到端握手
 *   5. 建立会话，主控端请求远程控制
 *   6. 被控端推一帧"画面"（真实 JPEG 或合成数据）
 *   7. 主控端收到并校验
 *   8. 主控端发鼠标/键盘事件，被控端收到
 *   9. 打印质量统计
 * ```
 *
 * 这个脚本**不依赖真实屏幕**，因此可以在任何环境跑；它验证的是
 * 协议、加密、中继、会话层这条主干。真实采集与注入由
 * `packages/agent/test/hardware.test.ts` 覆盖。
 *
 * 运行：
 *   node --experimental-strip-types scripts/e2e-demo.ts
 */

import { SgLinkServer } from '../packages/server/src/server.js';
import { SignalType, registerPayload } from '../packages/server/src/protocol.js';
import {
  Identity,
  InitiatorHandshake,
  MsgType,
  ResponderHandshake,
  SecureChannel,
  decodeEnvelope,
  deviceIdToBase32,
  encodeEnvelope,
  expectBody,
  message,
  request,
  type Envelope,
} from '../packages/protocol/src/index.js';
import { Session } from '../packages/session/src/index.js';
import { WebSocketTransport } from '../packages/transport/src/index.js';
import { WebSocket } from 'ws';

const log = (message: string): void => console.log(message);

/** 信令客户端。 */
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

  static async connect(base: string): Promise<SignalPeer> {
    const socket = new WebSocket(`${base}/signal`);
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

/** 在中继上完成握手。 */
async function handshake(
  a: WebSocketTransport,
  b: WebSocketTransport,
  idA: Identity,
  idB: Identity,
): Promise<{ channelA: SecureChannel; channelB: SecureChannel }> {
  const hs = new InitiatorHandshake(idA);
  const helloReceived = new Promise<Envelope>((resolve) => {
    b.once('data', (frame) => resolve(decodeEnvelope(frame)));
  });
  a.send(
    encodeEnvelope(
      message(MsgType.Hello, {
        eph: hs.hello.eph,
        identity: hs.hello.identity,
        sig: hs.hello.sig,
      }),
    ),
  );

  const hello = await helloReceived;
  const helloBody = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
    hello,
    MsgType.Hello,
  );
  const responder = ResponderHandshake.accept(
    idB,
    { eph: helloBody.eph, identity: helloBody.identity, sig: helloBody.sig },
    idA.publicKey,
  );

  const replyReceived = new Promise<Envelope>((resolve) => {
    a.once('data', (frame) => resolve(decodeEnvelope(frame)));
  });
  b.send(
    encodeEnvelope(
      message(MsgType.HelloOk, {
        eph: responder.reply.eph,
        identity: responder.reply.identity,
        sig: responder.reply.sig,
      }),
    ),
  );

  const reply = await replyReceived;
  const replyBody = expectBody<{ eph: Uint8Array; identity: Uint8Array; sig: Uint8Array }>(
    reply,
    MsgType.HelloOk,
  );
  const keys = hs.complete(
    { eph: replyBody.eph, identity: replyBody.identity, sig: replyBody.sig },
    idB.publicKey,
  );
  return {
    channelA: new SecureChannel(keys, 'initiator'),
    channelB: new SecureChannel(responder.sessionKeys(), 'responder'),
  };
}

async function main(): Promise<void> {
  log('=== SgLink 端到端演示 ===\n');

  // 1. 起服务器
  const server = new SgLinkServer({ port: 0, host: '127.0.0.1' });
  const { port } = await server.start();
  const base = `ws://127.0.0.1:${port}`;
  log(`✓ 服务器已启动 ws://127.0.0.1:${port}`);

  try {
    // 2. 两个设备
    const controller = await SignalPeer.connect(base);
    const agent = await SignalPeer.connect(base);
    await controller.register('主控端 PC');
    await agent.register('被控端 PC');
    log(`✓ 两端已注册`);
    log(`  主控端 id: ${deviceIdToBase32(controller.identity.id)}`);
    log(`  被控端 id: ${deviceIdToBase32(agent.identity.id)}`);

    // 3. 申请中继
    const grantReply = await controller.call(SignalType.RelayRequest, {
      peer: agent.identity.id,
      session: 'demo',
    });
    if (grantReply.t === 'error') throw new Error('中继申请失败');
    const room = (grantReply.b as { room: string }).room;
    log(`✓ 已分配中继房间 ${room.slice(0, 12)}…`);

    // 4. 连中继
    const cId = Buffer.from(controller.identity.id).toString('hex');
    const aId = Buffer.from(agent.identity.id).toString('hex');
    const transportC = WebSocketTransport.connect({
      url: `${base}/relay?room=${room}&member=${cId}`,
      path: 'relay',
      peer: aId,
    });
    const transportA = WebSocketTransport.connect({
      url: `${base}/relay?room=${room}&member=${aId}`,
      path: 'relay',
      peer: cId,
    });
    await Promise.all([transportC.waitOpen(), transportA.waitOpen()]);
    log('✓ 两端已接入中继');

    // 5. 握手
    const { channelA, channelB } = await handshake(
      transportC,
      transportA,
      controller.identity,
      agent.identity,
    );
    if (channelA.sessionId !== channelB.sessionId) throw new Error('会话标识不一致');
    log(`✓ 端到端握手完成，会话 ${channelA.sessionId}（中继不可见密钥）`);

    // 6. 会话层
    const sessionC = new Session({
      transport: transportC,
      localId: cId,
      peerId: aId,
      seal: (p) => channelA.send(p),
      open: (s) => channelA.receive(s),
      heartbeatMs: 60_000,
      qualityIntervalMs: 60_000,
    });
    const sessionA = new Session({
      transport: transportA,
      localId: aId,
      peerId: cId,
      seal: (p) => channelB.send(p),
      open: (s) => channelB.receive(s),
      heartbeatMs: 60_000,
      qualityIntervalMs: 60_000,
    });
    log('✓ 会话层就绪');

    // 7. 被控端：处理远程请求 + 推一帧
    const receivedInputs: string[] = [];
    sessionA.on('message', (env) => {
      if (env.t === MsgType.RemoteRequest && env.id !== undefined) {
        sessionA.respond(env.id, MsgType.RemoteAccept, {
          ticket: '',
          display: 0,
          control: true,
          audio: false,
        });
        return;
      }
      if (env.t === MsgType.InputMouse) {
        const body = env.b as { type: string; x: number; y: number };
        receivedInputs.push(`mouse:${body.type}@${body.x.toFixed(2)},${body.y.toFixed(2)}`);
        return;
      }
      if (env.t === MsgType.InputKey) {
        const body = env.b as { type: string; code: string };
        receivedInputs.push(`key:${body.type}:${body.code}`);
      }
    });

    // 8. 主控端请求远程控制
    const accept = await sessionC.request<{ control: boolean; display: number }>(
      MsgType.RemoteRequest,
      { display: 0, control: true, audio: false, quality: 'balanced' },
    );
    log(`✓ 远程控制已授权（control=${accept.control}, display=${accept.display}）`);

    // 9. 模拟一帧画面：真实 JPEG 的 SOI/EOI 结构
    const fakeJpeg = new Uint8Array(32 * 1024);
    fakeJpeg[0] = 0xff;
    fakeJpeg[1] = 0xd8;
    for (let i = 2; i < fakeJpeg.length - 2; i++) fakeJpeg[i] = i & 0xff;
    fakeJpeg[fakeJpeg.length - 2] = 0xff;
    fakeJpeg[fakeJpeg.length - 1] = 0xd9;

    const framePromise = new Promise<Uint8Array>((resolve) => {
      sessionC.once('stream', (_id, payload) => resolve(payload));
    });
    sessionA.sendStream(1, fakeJpeg);
    const frame = await framePromise;
    if (frame.length !== fakeJpeg.length) throw new Error('帧长度不符');
    if (frame[0] !== 0xff || frame[1] !== 0xd8) throw new Error('帧不是 JPEG');
    log(`✓ 收到画面帧 ${frame.length} 字节（加密传输后完整还原）`);

    // 10. 输入回传
    sessionC.send(MsgType.InputMouse, { type: 'move', x: 0.5, y: 0.25 });
    sessionC.send(MsgType.InputMouse, { type: 'down', x: 0.5, y: 0.25, button: 1 });
    sessionC.send(MsgType.InputKey, { type: 'down', code: 'KeyA' });
    await new Promise((r) => setTimeout(r, 150));

    if (receivedInputs.length !== 3) {
      throw new Error(`输入事件数量不符：期望 3，实际 ${receivedInputs.length}`);
    }
    log(`✓ 输入事件已送达：${receivedInputs.join(', ')}`);

    // 11. 质量统计
    const quality = sessionC.quality;
    log(`✓ 质量统计：路径=${quality.path} 帧数=${quality.framesIn} 字节=${quality.bytesIn}`);

    sessionC.close();
    sessionA.close();
    controller.close();
    agent.close();

    log('\n=== 全部通过 ===');
    log('链路：信令 → 中继 → 端到端握手 → 加密会话 → 画面/输入 双向');
  } finally {
    await server.stop();
  }
}

main().then(
  () => process.exit(0),
  (error: Error) => {
    console.error('\n失败：', error.message);
    console.error(error.stack);
    process.exit(1);
  },
);
