import { describe, expect, it } from 'vitest';

import {
  DEVICE_ID_LEN,
  Identity,
  deviceIdFromBase32,
  deviceIdFromHex,
  deviceIdFromPublicKey,
  deviceIdToBase32,
  deviceIdToHex,
  isConsistentDeviceInfo,
  isValidPublicKey,
  noCapabilities,
  verifySignature,
} from '../src/index.js';

describe('身份生成', () => {
  it('生成稳定的身份与自洽的设备标识', () => {
    const id = Identity.generate();
    expect(id.privateKey.length).toBe(32);
    expect(id.publicKey.length).toBe(32);
    expect(id.id.length).toBe(DEVICE_ID_LEN);
    // 设备标识必须由公钥推导
    expect(Array.from(id.id)).toEqual(Array.from(deviceIdFromPublicKey(id.publicKey)));
  });

  it('同一私钥恢复出同一身份', () => {
    const original = Identity.generate();
    const restored = Identity.fromPrivateKey(original.privateKey);
    expect(restored.shortId).toBe(original.shortId);
    expect(Array.from(restored.publicKey)).toEqual(Array.from(original.publicKey));
  });

  it('不同身份不碰撞', () => {
    const ids = new Set<string>();
    for (let i = 0; i < 200; i++) ids.add(Identity.generate().shortId);
    expect(ids.size).toBe(200);
  });

  it('拒绝长度错误的私钥', () => {
    expect(() => Identity.fromPrivateKey(new Uint8Array(31))).toThrow();
    expect(() => Identity.fromPrivateKey(new Uint8Array(33))).toThrow();
  });
});

describe('签名与验签', () => {
  it('正确签名可验证', () => {
    const id = Identity.generate();
    const msg = new TextEncoder().encode('hello world');
    const sig = id.sign(msg);
    expect(sig.length).toBe(64);
    expect(verifySignature(id.publicKey, msg, sig)).toBe(true);
  });

  it('篡改消息后验签失败', () => {
    const id = Identity.generate();
    const msg = new TextEncoder().encode('hello world');
    const sig = id.sign(msg);
    const tampered = new TextEncoder().encode('hello worlD');
    expect(verifySignature(id.publicKey, tampered, sig)).toBe(false);
  });

  it('他人公钥验签失败', () => {
    const signer = Identity.generate();
    const other = Identity.generate();
    const msg = new TextEncoder().encode('x');
    expect(verifySignature(other.publicKey, msg, signer.sign(msg))).toBe(false);
  });

  it('垃圾签名不抛异常，返回 false', () => {
    const id = Identity.generate();
    const msg = new TextEncoder().encode('x');
    expect(verifySignature(id.publicKey, msg, new Uint8Array(64))).toBe(false);
    expect(verifySignature(id.publicKey, msg, new Uint8Array(10))).toBe(false);
    expect(verifySignature(new Uint8Array(31), msg, new Uint8Array(64))).toBe(false);
  });
});

describe('设备标识编解码', () => {
  it('hex 往返', () => {
    const id = Identity.generate().id;
    expect(Array.from(deviceIdFromHex(deviceIdToHex(id)))).toEqual(Array.from(id));
  });

  it('base32 往返且为 26 字符小写', () => {
    const id = Identity.generate().id;
    const text = deviceIdToBase32(id);
    expect(text.length).toBe(26);
    expect(text).toMatch(/^[a-z2-7]+$/);
    expect(Array.from(deviceIdFromBase32(text)!)).toEqual(Array.from(id));
  });

  it('base32 容忍大小写与空白', () => {
    const id = Identity.generate().id;
    const text = deviceIdToBase32(id);
    expect(Array.from(deviceIdFromBase32(` ${text.toUpperCase()} `)!)).toEqual(
      Array.from(id),
    );
  });

  it('base32 拒绝非法输入', () => {
    expect(deviceIdFromBase32('')).toBeNull();
    expect(deviceIdFromBase32('too-short')).toBeNull();
    expect(deviceIdFromBase32('a'.repeat(26))).not.toBeNull();
    // '1' 不在 alphabet 里
    expect(deviceIdFromBase32('1'.repeat(26))).toBeNull();
  });

  it('hex 拒绝错误长度', () => {
    expect(() => deviceIdFromHex('abcd')).toThrow();
  });
});

describe('公钥与设备信息校验', () => {
  it('接受自洽的设备信息', () => {
    const id = Identity.generate();
    expect(
      isConsistentDeviceInfo({
        id: id.id,
        publicKey: id.publicKey,
        name: 'PC',
        kind: 'pc',
        capabilities: noCapabilities(),
        protocol: 1,
      }),
    ).toBe(true);
  });

  it('拒绝 id 与公钥不匹配（伪造身份）', () => {
    const a = Identity.generate();
    const b = Identity.generate();
    expect(
      isConsistentDeviceInfo({
        id: b.id, // 声称是 b
        publicKey: a.publicKey, // 实际是 a 的公钥
        name: 'fake',
        kind: 'pc',
        capabilities: noCapabilities(),
        protocol: 1,
      }),
    ).toBe(false);
  });

  it('拒绝非法公钥', () => {
    expect(isValidPublicKey(new Uint8Array(31))).toBe(false);
    expect(isValidPublicKey(new Uint8Array(33))).toBe(false);
  });
});
