/**
 * 会话加密（协议 §7，安全模型见 docs/SECURITY.md）。
 *
 * 目标：**中继与服务器零知识**。所有业务数据在两端之间端到端加密，
 * 中继只转发密文块。
 *
 * 握手（X25519 + 长期身份签名）：
 *
 * ```
 * 发起方 I                                     响应方 R
 *   ephI = X25519 临时密钥对
 *   hello = { ephPubI, idPubI, sigI }
 *   sigI = Sign_I("sglink-hs-v0" || ephPubI || idPubI)
 *                        ──────── hello ────────►
 *                                              验签 sigI
 *                                              ephR = X25519 临时密钥对
 *                                              验签通过后计算 transcript
 *                                              sigR = Sign_R("sglink-hs-v0" || ephPubR || idPubR || H(hello))
 *                        ◄─────── reply ───────
 *   验签 sigR
 *   Z  = X25519(ephPrivI, ephPubR) = X25519(ephPrivR, ephPubI)
 *   K  = HKDF-SHA256(Z, salt = H(ephPubI || ephPubR), info = "sglink-session-v0")
 *   keyI2R = K[0..32]   keyR2I = K[32..64]
 * ```
 *
 * 由于临时密钥每会话重新生成，**具备前向保密**；长期密钥只用于签名，
 * 泄露长期私钥不能解密历史会话。
 *
 * 每帧格式：`counter(8, BE) || XChaCha20-Poly1305(key, nonce, plaintext)`。
 * nonce 由 counter 构造（key 每会话每方向唯一，因此不会重用）。
 * 接收侧维护 64 位滑动窗口，拒绝重放与过期包（为将来 UDP 传输预留）。
 */

import { xchacha20poly1305 } from '@noble/ciphers/chacha';
import { x25519 } from '@noble/curves/ed25519';
import { hkdf } from '@noble/hashes/hkdf';
import { sha256 } from '@noble/hashes/sha256';

import { ProtocolError } from './errors.js';
import { toHex } from './encoding.js';
import { Identity, verifySignature } from './identity.js';

const HS_LABEL = new TextEncoder().encode('sglink-hs-v0');
const SESSION_INFO = new TextEncoder().encode('sglink-session-v0');

/** 握手签名载荷长度上限，防止对端发超大字段。 */
const EPH_KEY_LEN = 32;
const ID_KEY_LEN = 32;
const SIG_LEN = 64;

/** 认证标签长度（XChaCha20-Poly1305）。 */
const TAG_LEN = 16;
/** 计数器前缀长度。 */
const COUNTER_LEN = 8;

/** 接收窗口大小（位）。 */
const REPLAY_WINDOW = 64;

/** 握手消息（发起方 → 响应方）。 */
export interface HandshakeHello {
  /** 发起方临时 X25519 公钥。 */
  eph: Uint8Array;
  /** 发起方长期 Ed25519 公钥。 */
  identity: Uint8Array;
  /** 对 `eph || identity` 的签名。 */
  sig: Uint8Array;
}

/** 握手应答（响应方 → 发起方）。 */
export interface HandshakeReply {
  /** 响应方临时 X25519 公钥。 */
  eph: Uint8Array;
  /** 响应方长期 Ed25519 公钥。 */
  identity: Uint8Array;
  /** 对 `eph || identity || H(hello)` 的签名。 */
  sig: Uint8Array;
}

/** 会话密钥（每方向一把）。 */
export interface SessionKeys {
  /** 发起方 → 响应方。 */
  initiatorToResponder: Uint8Array;
  /** 响应方 → 发起方。 */
  responderToInitiator: Uint8Array;
  /** 会话标识（双方一致，用于日志与审计关联）。 */
  sessionId: string;
}

function concat(...parts: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const p of parts) total += p.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.length;
  }
  return out;
}

/** 发起方签名载荷。 */
function initiatorPayload(eph: Uint8Array, identity: Uint8Array): Uint8Array {
  return concat(HS_LABEL, eph, identity);
}

/** 响应方签名载荷：额外绑定对 hello 的哈希，防止握手被截断/替换。 */
function responderPayload(
  eph: Uint8Array,
  identity: Uint8Array,
  helloHash: Uint8Array,
): Uint8Array {
  return concat(HS_LABEL, eph, identity, helloHash);
}

/** 握手进行中的发起方状态。 */
export class InitiatorHandshake {
  private readonly ephemeralPrivate: Uint8Array;
  private readonly helloBytes: Uint8Array;
  readonly hello: HandshakeHello;

  constructor(private readonly identity: Identity) {
    this.ephemeralPrivate = x25519.utils.randomSecretKey();
    const ephPub = x25519.getPublicKey(this.ephemeralPrivate);
    this.hello = {
      eph: ephPub,
      identity: new Uint8Array(identity.publicKey),
      sig: identity.sign(initiatorPayload(ephPub, identity.publicKey)),
    };
    this.helloBytes = concat(this.hello.eph, this.hello.identity);
  }

  /**
   * 处理响应方应答，得到会话密钥。
   *
   * @param reply        响应方应答
   * @param peerIdentity 期望的对端长期公钥（来自配对记录，**必须**提供）
   */
  complete(reply: HandshakeReply, peerIdentity: Uint8Array): SessionKeys {
    if (reply.eph.length !== EPH_KEY_LEN || reply.identity.length !== ID_KEY_LEN) {
      throw new ProtocolError('malformed handshake reply', 'bad-message');
    }
    // 对端长期身份必须与配对时记录的一致，否则视为中间人。
    if (!constantTimeEqual(reply.identity, peerIdentity)) {
      throw new ProtocolError(
        'responder identity does not match the paired device',
        'version',
      );
    }
    const helloHash = sha256(this.helloBytes);
    const ok = verifySignature(
      reply.identity,
      responderPayload(reply.eph, reply.identity, helloHash),
      reply.sig,
    );
    if (!ok) {
      throw new ProtocolError('responder handshake signature is invalid', 'version');
    }
    const shared = x25519.getSharedSecret(this.ephemeralPrivate, reply.eph);
    return deriveSessionKeys(shared, this.hello.eph, reply.eph);
  }
}

/**
 * 握手进行中的响应方状态。
 *
 * 由 {@link acceptHello} 构造：它验完发起方签名后才生成临时密钥，
 * 避免向未认证的对端暴露本端临时公钥。
 */
export class ResponderHandshake {
  private constructor(
    readonly reply: HandshakeReply,
    private readonly keys: SessionKeys,
  ) {}

  /** 本次握手的会话密钥。 */
  sessionKeys(): SessionKeys {
    return this.keys;
  }

  /**
   * 处理发起方 hello，生成应答。
   *
   * @param identity     本端长期身份
   * @param hello        发起方 hello
   * @param peerIdentity 期望的对端长期公钥（来自配对记录，**必须**提供）
   */
  static accept(
    identity: Identity,
    hello: HandshakeHello,
    peerIdentity: Uint8Array,
  ): ResponderHandshake {
    if (hello.eph.length !== EPH_KEY_LEN || hello.identity.length !== ID_KEY_LEN) {
      throw new ProtocolError('malformed handshake hello', 'bad-message');
    }
    // 身份绑定：hello 声称的身份必须就是配对记录里的那一台。
    if (!constantTimeEqual(hello.identity, peerIdentity)) {
      throw new ProtocolError(
        'initiator identity does not match the paired device',
        'version',
      );
    }
    // 证明持有该身份私钥。
    const ok = verifySignature(
      hello.identity,
      initiatorPayload(hello.eph, hello.identity),
      hello.sig,
    );
    if (!ok) {
      throw new ProtocolError('initiator handshake signature is invalid', 'version');
    }

    const ephemeralPrivate = x25519.utils.randomSecretKey();
    const ephPub = x25519.getPublicKey(ephemeralPrivate);
    const helloHash = sha256(concat(hello.eph, hello.identity));
    const reply: HandshakeReply = {
      eph: ephPub,
      identity: new Uint8Array(identity.publicKey),
      sig: identity.sign(responderPayload(ephPub, identity.publicKey, helloHash)),
    };

    const shared = x25519.getSharedSecret(ephemeralPrivate, hello.eph);
    const keys = deriveSessionKeys(shared, hello.eph, ephPub);
    return new ResponderHandshake(reply, keys);
  }
}

/**
 * 从共享秘密派生双向密钥。
 *
 * salt 绑定双方临时公钥，info 绑定协议版本，两个方向用不同 key，
 * 避免同一密钥同时用于收发导致 nonce 空间重叠。
 */
function deriveSessionKeys(
  shared: Uint8Array,
  initiatorEph: Uint8Array,
  responderEph: Uint8Array,
): SessionKeys {
  const salt = sha256(concat(initiatorEph, responderEph));
  const okm = hkdf(sha256, shared, salt, SESSION_INFO, 64);
  return {
    initiatorToResponder: okm.subarray(0, 32),
    responderToInitiator: okm.subarray(32, 64),
    sessionId: toHex(sha256(concat(salt, shared)).subarray(0, 8)),
  };
}

/**
 * 一个方向的加密器：负责发送，维护发送计数器。
 */
export class DirectionalCipher {
  private counter = 0;
  private readonly key: Uint8Array;

  constructor(key: Uint8Array) {
    if (key.length !== 32) throw new Error('session key must be 32 bytes');
    this.key = new Uint8Array(key);
  }

  /** 已发送帧数。 */
  get sent(): number {
    return this.counter;
  }

  /** 加密一帧，返回 `counter || ciphertext`。 */
  seal(plaintext: Uint8Array): Uint8Array {
    const nonce = nonceFor(this.counter);
    const ct = xchacha20poly1305(this.key, nonce).encrypt(plaintext);
    const out = new Uint8Array(COUNTER_LEN + ct.length);
    writeCounter(out, this.counter);
    out.set(ct, COUNTER_LEN);
    this.counter += 1;
    return out;
  }
}

/**
 * 一个方向的解密器：维护重放窗口。
 *
 * 窗口算法与 DTLS 一致：`highest` 记录已见最大序号，位图记录其前 64 个
 * 序号是否已收。序号超出窗口下界的包直接丢弃。
 */
export class DirectionalDecipher {
  private readonly key: Uint8Array;
  private highest = -1;
  private bitmap = 0n;

  constructor(key: Uint8Array) {
    if (key.length !== 32) throw new Error('session key must be 32 bytes');
    this.key = new Uint8Array(key);
  }

  /**
   * 解密一帧。
   *
   * @throws ProtocolError 当帧过短、序号重放/过期、或认证失败
   */
  open(sealed: Uint8Array): Uint8Array {
    if (sealed.length < COUNTER_LEN + TAG_LEN) {
      throw new ProtocolError('encrypted frame is too short', 'bad-message');
    }
    const counter = readCounter(sealed);
    if (!this.accept(counter)) {
      throw new ProtocolError(`replayed or stale frame ${counter}`, 'bad-message');
    }
    const nonce = nonceFor(counter);
    try {
      return xchacha20poly1305(this.key, nonce).decrypt(sealed.subarray(COUNTER_LEN));
    } catch {
      throw new ProtocolError('frame authentication failed', 'bad-message');
    }
  }

  /** 判定并记录序号；重放返回 false。 */
  private accept(counter: number): boolean {
    if (this.highest < 0) {
      // 第一帧：位图 bit0 表示"highest 本身已收"，否则最高序号会被当成重放。
      this.highest = counter;
      this.bitmap = 1n;
      return true;
    }
    if (counter > this.highest) {
      const shift = counter - this.highest;
      this.bitmap = shift >= REPLAY_WINDOW ? 0n : (this.bitmap << BigInt(shift)) & MASK;
      // 把"刚收到的上一个最高序号"记入位图，再标记新的最高序号。
      this.bitmap |= 1n;
      this.highest = counter;
      return true;
    }
    const delta = this.highest - counter;
    if (delta >= REPLAY_WINDOW) return false;
    const bit = 1n << BigInt(delta);
    if ((this.bitmap & bit) !== 0n) return false;
    this.bitmap |= bit;
    return true;
  }
}

const MASK = (1n << BigInt(REPLAY_WINDOW)) - 1n;

function nonceFor(counter: number): Uint8Array {
  // 24 字节 nonce：前 16 字节为 0（key 每会话每方向唯一），后 8 字节为大端计数器。
  const nonce = new Uint8Array(24);
  writeCounter(nonce.subarray(16), counter);
  return nonce;
}

function writeCounter(out: Uint8Array, counter: number): void {
  let value = counter;
  for (let i = COUNTER_LEN - 1; i >= 0; i--) {
    out[i] = value & 0xff;
    value = Math.floor(value / 256);
  }
}

function readCounter(buf: Uint8Array): number {
  let value = 0;
  for (let i = 0; i < COUNTER_LEN; i++) {
    value = value * 256 + buf[i]!;
  }
  return value;
}

function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

/**
 * 一条已建立的加密会话：封装两个方向的加解密。
 *
 * `send()` 用本端→对端 key 加密，`receive()` 用对端→本端 key 解密。
 * 角色决定方向：发起方发送用 `initiatorToResponder`。
 */
export class SecureChannel {
  private readonly out: DirectionalCipher;
  private readonly inc: DirectionalDecipher;

  constructor(
    keys: SessionKeys,
    readonly role: 'initiator' | 'responder',
  ) {
    this.out = new DirectionalCipher(
      role === 'initiator' ? keys.initiatorToResponder : keys.responderToInitiator,
    );
    this.inc = new DirectionalDecipher(
      role === 'initiator' ? keys.responderToInitiator : keys.initiatorToResponder,
    );
    this.sessionId = keys.sessionId;
  }

  readonly sessionId: string;

  /** 加密。 */
  send(plaintext: Uint8Array): Uint8Array {
    return this.out.seal(plaintext);
  }

  /** 解密。 */
  receive(sealed: Uint8Array): Uint8Array {
    return this.inc.open(sealed);
  }

  /** 已发送帧数（用于质量统计）。 */
  get sentFrames(): number {
    return this.out.sent;
  }
}
