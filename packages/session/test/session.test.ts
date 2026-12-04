import { describe, expect, it } from 'vitest';

import { ErrorCode, MsgType, ProtocolError, RemoteError } from '@sglink/protocol';
import { MemoryTransport } from '@sglink/transport';

import { Session } from '../src/session.js';
import { StreamFlags, WireKind, decodeWire, encodeEnvelopeWire, encodeStreamWire } from '../src/wire.js';

describe('会话线格式', () => {
  it('信封帧往返', () => {
    const bytes = new Uint8Array([1, 2, 3]);
    const wire = decodeWire(encodeEnvelopeWire(bytes));
    expect(wire.kind).toBe(WireKind.Envelope);
    if (wire.kind === WireKind.Envelope) {
      expect(Array.from(wire.bytes)).toEqual([1, 2, 3]);
    }
  });

  it('流块帧往返', () => {
    const payload = new Uint8Array([9, 8, 7]);
    const wire = decodeWire(encodeStreamWire(42, StreamFlags.Key, payload));
    expect(wire.kind).toBe(WireKind.Stream);
    if (wire.kind === WireKind.Stream) {
      expect(wire.streamId).toBe(42);
      expect(wire.flags).toBe(StreamFlags.Key);
      expect(Array.from(wire.payload)).toEqual([9, 8, 7]);
    }
  });

  it('流块支持 32 位 id 边界', () => {
    for (const id of [0, 1, 255, 65535, 0xffffffff]) {
      const wire = decodeWire(encodeStreamWire(id, 0, new Uint8Array(0)));
      if (wire.kind === WireKind.Stream) expect(wire.streamId).toBe(id);
    }
  });

  it('拒绝非法流 id', () => {
    expect(() => encodeStreamWire(-1, 0, new Uint8Array(0))).toThrow();
    expect(() => encodeStreamWire(0x1_0000_0000, 0, new Uint8Array(0))).toThrow();
    expect(() => encodeStreamWire(1.5, 0, new Uint8Array(0))).toThrow();
  });

  it('拒绝未知帧类型', () => {
    expect(() => decodeWire(new Uint8Array([0x42]))).toThrow();
  });

  it('拒绝空帧与截断的流帧', () => {
    expect(() => decodeWire(new Uint8Array(0))).toThrow();
    expect(() => decodeWire(new Uint8Array([WireKind.Stream, 0, 0]))).toThrow();
  });
});

/** 建立一对明文会话（测试用，不加密）。 */
function pairSessions(options: { requestTimeoutMs?: number; heartbeatMs?: number } = {}): {
  a: Session;
  b: Session;
} {
  const [ta, tb] = MemoryTransport.pair('lan', 'b', 'a');
  const a = new Session({
    transport: ta,
    localId: 'a',
    peerId: 'b',
    seal: (p) => p,
    open: (s) => s,
    heartbeatMs: options.heartbeatMs ?? 60_000,
    requestTimeoutMs: options.requestTimeoutMs ?? 5_000,
    qualityIntervalMs: 60_000,
  });
  const b = new Session({
    transport: tb,
    localId: 'b',
    peerId: 'a',
    seal: (p) => p,
    open: (s) => s,
    heartbeatMs: options.heartbeatMs ?? 60_000,
    requestTimeoutMs: options.requestTimeoutMs ?? 5_000,
    qualityIntervalMs: 60_000,
  });
  return { a, b };
}

async function tick(ms = 10): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

describe('会话基本收发', () => {
  it('发送事件消息并收到', async () => {
    const { a, b } = pairSessions();
    await tick();
    const received = new Promise<unknown>((resolve) => {
      b.once('message', (env) => resolve(env.b));
    });
    a.send('test.event', { value: 42 });
    expect(await received).toEqual({ value: 42 });
    a.close();
    b.close();
  });

  it('请求/响应配对', async () => {
    const { a, b } = pairSessions();
    await tick();
    b.on('message', (env) => {
      if (env.t === 'test.echo' && env.id !== undefined) {
        b.respond(env.id, 'test.echo.ok', { echoed: (env.b as { v: number }).v });
      }
    });
    const result = await a.request<{ echoed: number }>('test.echo', { v: 7 });
    expect(result.echoed).toBe(7);
    a.close();
    b.close();
  });

  it('并发请求各自匹配', async () => {
    const { a, b } = pairSessions();
    await tick();
    b.on('message', (env) => {
      if (env.t === 'test.echo' && env.id !== undefined) {
        // 故意乱序应答：偶数请求延迟更久
        const v = (env.b as { v: number }).v;
        setTimeout(() => b.respond(env.id!, 'test.echo.ok', { v }), v % 2 === 0 ? 30 : 1);
      }
    });
    const results = await Promise.all(
      [1, 2, 3, 4, 5].map((v) => a.request<{ v: number }>('test.echo', { v })),
    );
    expect(results.map((r) => r.v)).toEqual([1, 2, 3, 4, 5]);
    a.close();
    b.close();
  });

  it('对端错误转成 RemoteError', async () => {
    const { a, b } = pairSessions();
    await tick();
    b.on('message', (env) => {
      if (env.t === 'test.fail' && env.id !== undefined) {
        b.respondError(env.id, ErrorCode.Denied, '不允许');
      }
    });
    await expect(a.request('test.fail')).rejects.toThrow(RemoteError);
    a.close();
    b.close();
  });

  it('请求超时抛 ProtocolError', async () => {
    const { a } = pairSessions({ requestTimeoutMs: 100 });
    await tick();
    await expect(a.request('no.responder')).rejects.toThrow(ProtocolError);
    a.close();
  });

  it('关闭后的会话拒绝发送与请求', async () => {
    const { a } = pairSessions();
    await tick();
    a.close();
    expect(a.send('x')).toBe(false);
    await expect(a.request('y')).rejects.toThrow(ProtocolError);
  });
});

describe('流多路复用', () => {
  it('流块按 streamId 送达', async () => {
    const { a, b } = pairSessions();
    await tick();
    const chunks: Array<[number, string]> = [];
    b.on('stream', (id, payload) => {
      chunks.push([id, new TextDecoder().decode(payload)]);
    });
    a.sendStream(1, new TextEncoder().encode('one'));
    a.sendStream(2, new TextEncoder().encode('two'));
    a.sendStream(1, new TextEncoder().encode('three'));
    await tick();
    expect(chunks).toEqual([
      [1, 'one'],
      [2, 'two'],
      [1, 'three'],
    ]);
    a.close();
    b.close();
  });

  it('传递流标志位', async () => {
    const { a, b } = pairSessions();
    await tick();
    const flags: number[] = [];
    b.on('stream', (_id, _payload, f) => flags.push(f));
    a.sendStream(5, new Uint8Array([1]), StreamFlags.Key | StreamFlags.End);
    await tick();
    expect(flags[0]).toBe(StreamFlags.Key | StreamFlags.End);
    a.close();
    b.close();
  });

  it('大块数据（512 KiB）', async () => {
    const { a, b } = pairSessions();
    await tick();
    const big = new Uint8Array(512 * 1024);
    for (let i = 0; i < big.length; i++) big[i] = i & 0xff;
    const received = new Promise<Uint8Array>((resolve) => {
      b.once('stream', (_id, payload) => resolve(payload));
    });
    a.sendStream(1, big);
    const got = await received;
    expect(got.length).toBe(big.length);
    expect(got[1000]).toBe(big[1000]);
    a.close();
    b.close();
  });
});

describe('会话生命周期', () => {
  it('一端关闭时对端收到 close 事件', async () => {
    const { a, b } = pairSessions();
    await tick();
    const closed = new Promise<string>((resolve) => b.once('close', resolve));
    a.close('done');
    const reason = await closed;
    expect(reason).toContain('peer closed');
  });

  it('关闭会拒绝所有未完成请求', async () => {
    const { a } = pairSessions();
    await tick();
    const pending = a.request('never');
    a.close();
    await expect(pending).rejects.toThrow(ProtocolError);
  });

  it('重复关闭是幂等的', async () => {
    const { a } = pairSessions();
    await tick();
    a.close();
    expect(() => a.close()).not.toThrow();
  });
});

describe('心跳与质量', () => {
  it('心跳得到应答并更新 RTT', async () => {
    const { a, b } = pairSessions({ heartbeatMs: 50 });
    await tick(200);
    expect(a.quality.rtt).toBeGreaterThanOrEqual(0);
    a.close();
    b.close();
  });

  it('质量快照包含路径与统计', async () => {
    const { a, b } = pairSessions();
    await tick();
    a.send('x', {});
    await tick();
    const q = a.quality;
    expect(q.path).toBe('lan');
    expect(q.framesOut).toBeGreaterThan(0);
    expect(q.bytesOut).toBeGreaterThan(0);
    a.close();
    b.close();
  });
});

describe('路径切换', () => {
  it('切换底层通道后会话继续可用', async () => {
    const { a, b } = pairSessions();
    await tick();

    // 为 a 建一条新通道，模拟"从局域网切到中继"
    const [newA, newB] = MemoryTransport.pair('relay', 'b', 'a');
    // b 也要切到新通道的另一端
    const bSession = new Session({
      transport: newB,
      localId: 'b',
      peerId: 'a',
      seal: (p) => p,
      open: (s) => s,
      heartbeatMs: 60_000,
      qualityIntervalMs: 60_000,
    });

    a.switchTransport(newA);
    b.close(); // 关掉旧的 b
    await tick();

    expect(a.path).toBe('relay');
    const received = new Promise<unknown>((resolve) => {
      bSession.once('message', (env) => resolve(env.b));
    });
    a.send('after.switch', { ok: true });
    expect(await received).toEqual({ ok: true });
    a.close();
    bSession.close();
  });

  it('切换后发出 path 事件', async () => {
    const { a } = pairSessions();
    await tick();
    const [newA] = MemoryTransport.pair('relay', 'b', 'a');
    const paths: string[] = [];
    a.on('path', (kind) => paths.push(kind));
    a.switchTransport(newA);
    await tick();
    expect(paths).toContain('relay');
    a.close();
  });
});
