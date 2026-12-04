import { describe, expect, it } from 'vitest';

import {
  Identity,
  PAIR_SECRET_LEN,
  PairingUriError,
  commitment,
  constantTimeEqual,
  formatPairingUri,
  parsePairingUri,
  pairProof,
  randomNonce,
  randomPairSecret,
  sasCode,
  verifyCommitment,
  verifyPairProof,
} from '../src/index.js';

describe('配对 URI', () => {
  it('往返带地址的 URI', () => {
    const uri = {
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: "Bee's Desktop",
      addrs: ['192.168.1.20:41641', '[fe80::1]:41641'],
    };
    const text = formatPairingUri(uri);
    expect(text.startsWith('sglink://pair?v=0&')).toBe(true);
    const parsed = parsePairingUri(text);
    expect(Array.from(parsed.id)).toEqual(Array.from(uri.id));
    expect(Array.from(parsed.secret)).toEqual(Array.from(uri.secret));
    expect(parsed.name).toBe(uri.name);
    expect(parsed.addrs).toEqual(uri.addrs);
  });

  it('往返无地址的 URI', () => {
    const uri = { id: Identity.generate().id, secret: randomPairSecret(), name: '', addrs: [] };
    const parsed = parsePairingUri(formatPairingUri(uri));
    expect(parsed.addrs).toEqual([]);
    expect(parsed.name).toBe('');
  });

  it('名称含特殊字符时正确转义', () => {
    const uri = {
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: '张三 & 李四 = 电脑',
      addrs: [],
    };
    expect(parsePairingUri(formatPairingUri(uri)).name).toBe(uri.name);
  });

  it('拒绝非配对链接', () => {
    expect(() => parsePairingUri('https://example.com')).toThrow(PairingUriError);
    expect(() => parsePairingUri('not a url at all')).toThrow(PairingUriError);
    expect(() => parsePairingUri('sglink://other?v=0')).toThrow(PairingUriError);
  });

  it('拒绝不支持的版本', () => {
    const text = formatPairingUri({
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: 'x',
      addrs: [],
    });
    try {
      parsePairingUri(text.replace('v=0', 'v=9'));
      expect.unreachable();
    } catch (e) {
      expect((e as PairingUriError).kind).toBe('unsupported-version');
    }
  });

  it('拒绝缺少字段', () => {
    const text = formatPairingUri({
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: 'x',
      addrs: [],
    });
    const url = new URL(text);
    url.searchParams.delete('id');
    expect(() => parsePairingUri(url.toString())).toThrow(PairingUriError);
    const url2 = new URL(text);
    url2.searchParams.delete('s');
    expect(() => parsePairingUri(url2.toString())).toThrow(PairingUriError);
  });

  it('拒绝错误长度的密钥', () => {
    const text = formatPairingUri({
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: 'x',
      addrs: [],
    });
    const url = new URL(text);
    url.searchParams.set('s', 'AAAA'); // 3 字节
    expect(() => parsePairingUri(url.toString())).toThrow(PairingUriError);
  });

  it('拒绝错误长度的设备标识', () => {
    const text = formatPairingUri({
      id: Identity.generate().id,
      secret: randomPairSecret(),
      name: 'x',
      addrs: [],
    });
    const url = new URL(text);
    url.searchParams.set('id', 'AAAA');
    expect(() => parsePairingUri(url.toString())).toThrow(PairingUriError);
  });
});

describe('配对证明', () => {
  const secret = randomPairSecret();
  const joining = Identity.generate().id;
  const host = Identity.generate().id;

  it('正确密钥与身份通过验证', () => {
    const proof = pairProof(secret, joining, host);
    expect(proof.length).toBe(32);
    expect(verifyPairProof(secret, joining, host, proof)).toBe(true);
  });

  it('错误密钥失败', () => {
    const proof = pairProof(secret, joining, host);
    expect(verifyPairProof(randomPairSecret(), joining, host, proof)).toBe(false);
  });

  it('身份绑定：任一侧身份变化都失败', () => {
    const proof = pairProof(secret, joining, host);
    expect(verifyPairProof(secret, Identity.generate().id, host, proof)).toBe(false);
    expect(verifyPairProof(secret, joining, Identity.generate().id, proof)).toBe(false);
  });

  it('方向敏感：交换 joining/host 不等价', () => {
    expect(pairProof(secret, joining, host)).not.toEqual(pairProof(secret, host, joining));
  });

  it('截断的证明被拒绝', () => {
    const proof = pairProof(secret, joining, host);
    expect(verifyPairProof(secret, joining, host, proof.subarray(0, 31))).toBe(false);
  });

  it('拒绝错误长度的密钥', () => {
    expect(() => pairProof(new Uint8Array(8), joining, host)).toThrow();
    expect(verifyPairProof(new Uint8Array(8), joining, host, new Uint8Array(32))).toBe(false);
  });
});

describe('承诺-公开流程（数字码配对）', () => {
  it('承诺可验证', () => {
    const nonce = randomNonce();
    const c = commitment(nonce);
    expect(c.length).toBe(32);
    expect(verifyCommitment(c, nonce)).toBe(true);
  });

  it('错误 nonce 无法通过承诺', () => {
    const nonce = randomNonce();
    expect(verifyCommitment(commitment(nonce), randomNonce())).toBe(false);
  });

  it('截断承诺被拒绝', () => {
    const nonce = randomNonce();
    expect(verifyCommitment(commitment(nonce).subarray(0, 16), nonce)).toBe(false);
  });
});

describe('6 位短认证串（SAS）', () => {
  const nA = randomNonce();
  const nB = randomNonce();
  const idA = Identity.generate().id;
  const idB = Identity.generate().id;

  it('为 6 位数字且确定', () => {
    const code = sasCode(nA, nB, idA, idB);
    expect(code).toMatch(/^\d{6}$/);
    expect(sasCode(nA, nB, idA, idB)).toBe(code);
  });

  it('两端算出同一个值', () => {
    // 双方都用 (发起方 nonce, 响应方 nonce, 发起方 id, 响应方 id) 的同一顺序
    expect(sasCode(nA, nB, idA, idB)).toBe(sasCode(nA, nB, idA, idB));
  });

  it('中间人场景：身份不同则码不同', () => {
    const mitmId = Identity.generate().id;
    expect(sasCode(nA, nB, idA, idB)).not.toBe(sasCode(nA, nB, idA, mitmId));
    expect(sasCode(nA, nB, idA, idB)).not.toBe(sasCode(nA, nB, mitmId, idB));
  });

  it('nonce 顺序敏感', () => {
    expect(sasCode(nA, nB, idA, idB)).not.toBe(sasCode(nB, nA, idA, idB));
  });

  it('nonce 变化则码变化', () => {
    expect(sasCode(nA, nB, idA, idB)).not.toBe(sasCode(randomNonce(), nB, idA, idB));
  });
});

describe('常量时间比较', () => {
  it('相等返回 true', () => {
    expect(constantTimeEqual(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 3]))).toBe(true);
  });

  it('不同长度或内容返回 false', () => {
    expect(constantTimeEqual(new Uint8Array([1, 2]), new Uint8Array([1, 2, 3]))).toBe(false);
    expect(constantTimeEqual(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 4]))).toBe(false);
  });
});

describe('随机数生成', () => {
  it('配对密钥长度正确且不重复', () => {
    const a = randomPairSecret();
    const b = randomPairSecret();
    expect(a.length).toBe(PAIR_SECRET_LEN);
    expect(Array.from(a)).not.toEqual(Array.from(b));
  });

  it('nonce 长度正确且不重复', () => {
    expect(randomNonce().length).toBe(16);
    expect(Array.from(randomNonce())).not.toEqual(Array.from(randomNonce()));
  });
});
