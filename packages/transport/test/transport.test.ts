import { describe, expect, it } from 'vitest';

import {
  MemoryTransport,
  PATH_PRIORITY,
  PathManager,
  TransportError,
  describePath,
  type PathCandidate,
  type Transport,
} from '../src/index.js';

describe('路径优先级', () => {
  it('局域网 > 直连 > 中继', () => {
    expect(PATH_PRIORITY.lan).toBeLessThan(PATH_PRIORITY.direct);
    expect(PATH_PRIORITY.direct).toBeLessThan(PATH_PRIORITY.relay);
  });

  it('每条路径都有中文说明（PRD FR-2.6）', () => {
    for (const kind of ['lan', 'direct', 'relay'] as const) {
      expect(describePath(kind).length).toBeGreaterThan(0);
    }
  });
});

describe('MemoryTransport', () => {
  it('一对通道双向互通', async () => {
    const [a, b] = MemoryTransport.pair();
    await tick();
    const received: Uint8Array[] = [];
    b.on('data', (frame) => received.push(frame));
    expect(a.send(new Uint8Array([1, 2, 3]))).toBe(true);
    await tick();
    expect(received.length).toBe(1);
    expect(Array.from(received[0]!)).toEqual([1, 2, 3]);
  });

  it('统计收发字节', async () => {
    const [a, b] = MemoryTransport.pair();
    await tick();
    b.on('data', () => {});
    a.send(new Uint8Array(100));
    await tick();
    expect(a.bytesOut).toBe(100);
    expect(b.bytesIn).toBe(100);
  });

  it('一端关闭时对端收到 close', async () => {
    const [a, b] = MemoryTransport.pair();
    await tick();
    let reason = '';
    b.on('close', (r) => {
      reason = r;
    });
    a.close('bye');
    await tick();
    expect(reason).toBe('peer closed');
  });

  it('关闭后发送返回 false', async () => {
    const [a] = MemoryTransport.pair();
    await tick();
    a.close();
    expect(a.send(new Uint8Array([1]))).toBe(false);
  });

  it('open 前发送的帧会排队并在就绪后送达', async () => {
    // pair 内部用 microtask 打开；这里在打开前立刻发送
    const [a, b] = MemoryTransport.pair();
    const received: Uint8Array[] = [];
    b.on('data', (f) => received.push(f));
    a.send(new Uint8Array([9]));
    await tick();
    expect(received.length).toBe(1);
  });

  it('broken 状态下发送失败', async () => {
    const [a] = MemoryTransport.pair();
    await tick();
    a.broken = true;
    expect(a.send(new Uint8Array([1]))).toBe(false);
  });
});

describe('PathManager 路径选择', () => {
  it('优先选择局域网', async () => {
    const pm = new PathManager({
      candidates: [
        relayCandidate(async () => {
          const [t] = MemoryTransport.pair('relay');
          return t;
        }),
        lanCandidate(async () => {
          const [t] = MemoryTransport.pair('lan');
          return t;
        }),
      ],
    });
    const transport = await pm.connect();
    // 两个都很快，但最终 adopted 的应是 lan（优先级更高）
    await tick();
    expect(transport.path).toBe('lan');
    pm.dispose();
  });

  it('局域网失败时回退到中继', async () => {
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          throw new TransportError('no lan', 'connect-failed');
        }),
        relayCandidate(async () => {
          const [t] = MemoryTransport.pair('relay');
          return t;
        }),
      ],
    });
    const transport = await pm.connect();
    expect(transport.path).toBe('relay');
    pm.dispose();
  });

  it('全部失败时抛出聚合错误', async () => {
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          throw new TransportError('no lan', 'connect-failed');
        }),
        relayCandidate(async () => {
          throw new TransportError('no relay', 'connect-failed');
        }),
      ],
    });
    await expect(pm.connect()).rejects.toThrow(TransportError);
  });

  it('当前路径断开后自动降级', async () => {
    let lanTransport: Transport | null = null;
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          const [t] = MemoryTransport.pair('lan');
          lanTransport = t;
          return t;
        }),
        relayCandidate(async () => {
          const [t] = MemoryTransport.pair('relay');
          return t;
        }),
      ],
      allowUpgrade: false,
    });
    await pm.connect();
    expect(pm.kind).toBe('lan');

    const lost: string[] = [];
    pm.on('lost', (kind) => lost.push(kind));
    const pathChanges: string[] = [];
    pm.on('path', (kind) => pathChanges.push(kind));

    lanTransport!.close('network switched');
    await tick();
    await tick();
    expect(lost).toContain('lan');
    expect(pm.kind).toBe('relay');
    pm.dispose();
  });

  it('数据经当前路径上送', async () => {
    let partner: Transport | null = null;
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          const [a, b] = MemoryTransport.pair('lan');
          partner = b;
          return a;
        }),
      ],
      allowUpgrade: false,
    });
    await pm.connect();
    const got: Uint8Array[] = [];
    pm.on('data', (f) => got.push(f));
    partner!.send(new Uint8Array([42]));
    await tick();
    expect(got.length).toBe(1);
    expect(got[0]![0]).toBe(42);
    pm.dispose();
  });

  it('所有路径都断后发出 exhausted', async () => {
    let lanTransport: Transport | null = null;
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          const [t] = MemoryTransport.pair('lan');
          lanTransport = t;
          return t;
        }),
        relayCandidate(async () => {
          throw new TransportError('relay down', 'connect-failed');
        }),
      ],
      allowUpgrade: false,
    });
    await pm.connect();
    const exhausted = new Promise<Error[]>((resolve) => pm.once('exhausted', resolve));
    lanTransport!.close('gone');
    const errors = await exhausted;
    expect(errors.length).toBeGreaterThan(0);
    pm.dispose();
  });

  it('dispose 后不再切换', async () => {
    let lanTransport: Transport | null = null;
    const pm = new PathManager({
      candidates: [
        lanCandidate(async () => {
          const [t] = MemoryTransport.pair('lan');
          lanTransport = t;
          return t;
        }),
      ],
      allowUpgrade: false,
    });
    await pm.connect();
    pm.dispose();
    expect(pm.kind).toBeNull();
    lanTransport!.close('x');
    await tick();
    expect(pm.kind).toBeNull();
  });
});

function lanCandidate(connect: () => Promise<Transport>): PathCandidate {
  return { kind: 'lan', label: 'lan', connect };
}

function relayCandidate(connect: () => Promise<Transport>): PathCandidate {
  return { kind: 'relay', label: 'relay', connect };
}

/** 让出若干个微任务/宏任务周期。 */
function tick(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 5));
}
