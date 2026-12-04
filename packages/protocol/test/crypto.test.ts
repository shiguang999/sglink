import { describe, expect, it } from 'vitest';

import {
  DirectionalCipher,
  DirectionalDecipher,
  Identity,
  InitiatorHandshake,
  ProtocolError,
  ResponderHandshake,
  SecureChannel,
  type HandshakeHello,
  type HandshakeReply,
} from '../src/index.js';

/** 建立一对已配对的设备，返回双方身份。 */
function pairedDevices(): { a: Identity; b: Identity } {
  return { a: Identity.generate(), b: Identity.generate() };
}

/** 跑完一次完整握手，返回两端通道。 */
function completeHandshake(a: Identity, b: Identity): {
  initiator: SecureChannel;
  responder: SecureChannel;
} {
  const hs = new InitiatorHandshake(a);
  const responderHs = ResponderHandshake.accept(b, hs.hello, a.publicKey);
  const keys = hs.complete(responderHs.reply, b.publicKey);
  return {
    initiator: new SecureChannel(keys, 'initiator'),
    responder: new SecureChannel(responderHs.sessionKeys(), 'responder'),
  };
}

describe('握手', () => {
  it('双方派生出相同的会话密钥', () => {
    const { a, b } = pairedDevices();
    const hs = new InitiatorHandshake(a);
    const responderHs = ResponderHandshake.accept(b, hs.hello, a.publicKey);
    const initiatorKeys = hs.complete(responderHs.reply, b.publicKey);
    const responderKeys = responderHs.sessionKeys();

    expect(Buffer.from(initiatorKeys.initiatorToResponder).toString('hex')).toBe(
      Buffer.from(responderKeys.initiatorToResponder).toString('hex'),
    );
    expect(Buffer.from(initiatorKeys.responderToInitiator).toString('hex')).toBe(
      Buffer.from(responderKeys.responderToInitiator).toString('hex'),
    );
    expect(initiatorKeys.sessionId).toBe(responderKeys.sessionId);
  });

  it('两个方向的密钥不同（防止 nonce 空间重叠）', () => {
    const { a, b } = pairedDevices();
    const hs = new InitiatorHandshake(a);
    const responderHs = ResponderHandshake.accept(b, hs.hello, a.publicKey);
    const keys = hs.complete(responderHs.reply, b.publicKey);
    expect(Buffer.from(keys.initiatorToResponder).toString('hex')).not.toBe(
      Buffer.from(keys.responderToInitiator).toString('hex'),
    );
  });

  it('每次握手的会话密钥都不同（前向保密）', () => {
    const { a, b } = pairedDevices();
    const first = completeHandshake(a, b);
    const second = completeHandshake(a, b);
    expect(first.initiator.sessionId).not.toBe(second.initiator.sessionId);
  });

  it('拒绝非配对设备的 hello（身份不匹配）', () => {
    const { a, b } = pairedDevices();
    const stranger = Identity.generate();
    const hs = new InitiatorHandshake(stranger);
    expect(() => ResponderHandshake.accept(b, hs.hello, a.publicKey)).toThrow(
      ProtocolError,
    );
  });

  it('拒绝伪造的 hello 签名', () => {
    const { a, b } = pairedDevices();
    const hs = new InitiatorHandshake(a);
    const forged: HandshakeHello = {
      ...hs.hello,
      sig: new Uint8Array(64).fill(9),
    };
    expect(() => ResponderHandshake.accept(b, forged, a.publicKey)).toThrow(
      ProtocolError,
    );
  });

  it('拒绝格式错误的 hello', () => {
    const { a, b } = pairedDevices();
    const hs = new InitiatorHandshake(a);
    const bad: HandshakeHello = { ...hs.hello, eph: new Uint8Array(31) };
    expect(() => ResponderHandshake.accept(b, bad, a.publicKey)).toThrow(ProtocolError);
  });

  it('拒绝被篡改的应答（中间人替换临时公钥）', () => {
    const { a, b } = pairedDevices();
    const hs = new InitiatorHandshake(a);
    const responderHs = ResponderHandshake.accept(b, hs.hello, a.publicKey);
    const mitm = Identity.generate();
    const tampered: HandshakeReply = {
      ...responderHs.reply,
      eph: new Uint8Array(32).fill(1), // 换成攻击者的临时公钥
      identity: mitm.publicKey,
      sig: mitm.sign(new Uint8Array(32)),
    };
    expect(() => hs.complete(tampered, b.publicKey)).toThrow(ProtocolError);
  });

  it('拒绝身份不匹配的应答', () => {
    const { a, b } = pairedDevices();
    const stranger = Identity.generate();
    const hs = new InitiatorHandshake(a);
    const responderHs = ResponderHandshake.accept(stranger, hs.hello, a.publicKey);
    expect(() => hs.complete(responderHs.reply, b.publicKey)).toThrow(ProtocolError);
  });
});

describe('SecureChannel 加密往返', () => {
  it('发起方→响应方', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const plaintext = new TextEncoder().encode('你好，世界');
    const sealed = initiator.send(plaintext);
    expect(new TextDecoder().decode(responder.receive(sealed))).toBe('你好，世界');
  });

  it('响应方→发起方', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const sealed = responder.send(new TextEncoder().encode('pong'));
    expect(new TextDecoder().decode(initiator.receive(sealed))).toBe('pong');
  });

  it('双向交错多帧', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    for (let i = 0; i < 100; i++) {
      const up = initiator.send(new TextEncoder().encode(`up-${i}`));
      expect(new TextDecoder().decode(responder.receive(up))).toBe(`up-${i}`);
      const down = responder.send(new TextEncoder().encode(`down-${i}`));
      expect(new TextDecoder().decode(initiator.receive(down))).toBe(`down-${i}`);
    }
  });

  it('密文与明文不同', () => {
    const { a, b } = pairedDevices();
    const { initiator } = completeHandshake(a, b);
    const plaintext = new TextEncoder().encode('secret');
    const sealed = initiator.send(plaintext);
    expect(Buffer.from(sealed).toString('hex')).not.toContain(
      Buffer.from(plaintext).toString('hex'),
    );
    expect(sealed.length).toBeGreaterThan(plaintext.length);
  });

  it('空消息也能加解密', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const sealed = initiator.send(new Uint8Array(0));
    expect(responder.receive(sealed).length).toBe(0);
  });

  it('大消息（1 MiB）', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const big = new Uint8Array(1024 * 1024);
    globalThis.crypto.getRandomValues(big.subarray(0, 65536));
    for (let i = 65536; i < big.length; i++) big[i] = big[i % 65536]!;
    const sealed = initiator.send(big);
    const opened = responder.receive(sealed);
    expect(opened.length).toBe(big.length);
    expect(Buffer.from(opened).equals(Buffer.from(big))).toBe(true);
  });
});

describe('安全性质', () => {
  it('错误密钥无法解密', () => {
    const { a, b } = pairedDevices();
    const { initiator } = completeHandshake(a, b);
    const other = completeHandshake(Identity.generate(), Identity.generate());
    const sealed = initiator.send(new TextEncoder().encode('x'));
    expect(() => other.responder.receive(sealed)).toThrow(ProtocolError);
  });

  it('重放同一帧被拒绝', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const sealed = initiator.send(new TextEncoder().encode('once'));
    expect(new TextDecoder().decode(responder.receive(sealed))).toBe('once');
    expect(() => responder.receive(sealed)).toThrow(ProtocolError);
  });

  it('篡改密文被拒绝', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    const sealed = initiator.send(new TextEncoder().encode('tamper me'));
    const tampered = new Uint8Array(sealed);
    tampered[tampered.length - 1] ^= 0x01;
    expect(() => responder.receive(tampered)).toThrow(ProtocolError);
  });

  it('篡改计数器被拒绝（认证覆盖计数器）', () => {
    const { a, b } = pairedDevices();
    const { initiator, responder } = completeHandshake(a, b);
    initiator.send(new TextEncoder().encode('first'));
    const sealed = initiator.send(new TextEncoder().encode('second'));
    const tampered = new Uint8Array(sealed);
    tampered[7] ^= 0x01; // 改计数器
    expect(() => responder.receive(tampered)).toThrow(ProtocolError);
  });

  it('拒绝过短的密文帧', () => {
    const key = new Uint8Array(32);
    const decipher = new DirectionalDecipher(key);
    expect(() => decipher.open(new Uint8Array(5))).toThrow(ProtocolError);
  });

  it('拒绝非 32 字节密钥', () => {
    expect(() => new DirectionalCipher(new Uint8Array(16))).toThrow();
    expect(() => new DirectionalDecipher(new Uint8Array(16))).toThrow();
  });
});

describe('重放窗口', () => {
  it('允许乱序但在窗口内', () => {
    const key = new Uint8Array(32).fill(1);
    const cipher = new DirectionalCipher(key);
    const decipher = new DirectionalDecipher(key);
    const frames = Array.from({ length: 10 }, (_, i) =>
      cipher.seal(new TextEncoder().encode(`m${i}`)),
    );
    // 先收 0，再跳到 5，再补 1..4
    expect(new TextDecoder().decode(decipher.open(frames[0]!))).toBe('m0');
    expect(new TextDecoder().decode(decipher.open(frames[5]!))).toBe('m5');
    for (let i = 1; i <= 4; i++) {
      expect(new TextDecoder().decode(decipher.open(frames[i]!))).toBe(`m${i}`);
    }
  });

  it('窗口外的旧帧被丢弃', () => {
    const key = new Uint8Array(32).fill(2);
    const cipher = new DirectionalCipher(key);
    const decipher = new DirectionalDecipher(key);
    const frames = Array.from({ length: 200 }, (_, i) =>
      cipher.seal(new TextEncoder().encode(`m${i}`)),
    );
    // 收第 199 帧后，第 0 帧已在窗口外
    decipher.open(frames[199]!);
    expect(() => decipher.open(frames[0]!)).toThrow(ProtocolError);
  });

  it('大跳跃后旧帧全部失效', () => {
    const key = new Uint8Array(32).fill(3);
    const cipher = new DirectionalCipher(key);
    const decipher = new DirectionalDecipher(key);
    const early = cipher.seal(new TextEncoder().encode('early'));
    for (let i = 0; i < 100; i++) cipher.seal(new TextEncoder().encode(`pad${i}`));
    const late = cipher.seal(new TextEncoder().encode('late'));
    expect(new TextDecoder().decode(decipher.open(late))).toBe('late');
    expect(() => decipher.open(early)).toThrow(ProtocolError);
  });
});
