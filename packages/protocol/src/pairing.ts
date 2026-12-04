/**
 * 配对原语（协议 §6）。
 *
 * 两条配对路径共用同一套密码学结果，只是"共享秘密如何安全地到达两端"不同：
 *
 * 1. **扫码（QR）**：被控端生成 128 位一次性密钥 `s` 放进二维码，主控端扫到
 *    即拥有 `s`。适合面对面。
 * 2. **数字码（SAS）**：两端各自生成 128 位 nonce，先交换承诺再公开，
 *    然后两端分别算出 6 位短认证串，由人眼核对。适合同网段自动发现。
 *
 * 两者最终都得到同一个 `pairProof`，并各自记录对方公钥完成配对。
 */

import { hmac } from '@noble/hashes/hmac';
import { sha256 } from '@noble/hashes/sha256';

import { fromBase64Url, toBase64Url } from './encoding.js';
import { DeviceId } from './identity.js';

/** 一次性配对密钥长度（128 位）。 */
export const PAIR_SECRET_LEN = 16;

/** nonce 长度（128 位）。 */
export const PAIR_NONCE_LEN = 16;

const PROOF_LABEL = new TextEncoder().encode('sglink-pair-v0');
const SAS_LABEL = new TextEncoder().encode('sglink-sas-v0');

/** 配对 URI 的 scheme 与 host。 */
const PAIR_SCHEME = 'sglink';
const PAIR_HOST = 'pair';

/** 二维码内容。 */
export interface PairingUri {
  /** 被控端（展示二维码的一方）设备标识。 */
  id: DeviceId;
  /** 一次性密钥。 */
  secret: Uint8Array;
  /** 被控端显示名。 */
  name: string;
  /** 可直连的候选地址（`ip:port`），可为空。 */
  addrs: string[];
}

export class PairingUriError extends Error {
  constructor(
    message: string,
    readonly kind:
      | 'not-pairing'
      | 'unsupported-version'
      | 'missing'
      | 'invalid',
  ) {
    super(message);
    this.name = 'PairingUriError';
  }
}

function base64urlEncode(bytes: Uint8Array): string {
  return toBase64Url(bytes);
}

function base64urlDecode(text: string): Uint8Array {
  return fromBase64Url(text);
}

/**
 * 生成配对 URI：`sglink://pair?v=0&id=…&s=…&n=…[&a=ip:port,…]`
 *
 * 名称做 URL 编码，地址用逗号分隔（IPv6 地址内部有冒号但无逗号，安全）。
 */
export function formatPairingUri(uri: PairingUri): string {
  const params = new URLSearchParams();
  params.set('v', '0');
  params.set('id', base64urlEncode(uri.id));
  params.set('s', base64urlEncode(uri.secret));
  params.set('n', uri.name);
  if (uri.addrs.length > 0) params.set('a', uri.addrs.join(','));
  return `${PAIR_SCHEME}://${PAIR_HOST}?${params.toString()}`;
}

/** 解析配对 URI。任何不合法输入抛 {@link PairingUriError}。 */
export function parsePairingUri(text: string): PairingUri {
  let url: URL;
  try {
    url = new URL(text.trim());
  } catch {
    throw new PairingUriError('not a pairing link', 'not-pairing');
  }
  if (url.protocol !== `${PAIR_SCHEME}:` || url.host !== PAIR_HOST) {
    throw new PairingUriError('not a SgLink pairing link', 'not-pairing');
  }
  const get = (key: string): string | null => url.searchParams.get(key);

  const version = get('v');
  if (version === null) throw new PairingUriError('missing version', 'missing');
  if (version !== '0') {
    throw new PairingUriError(
      `pairing link version ${version} is not supported`,
      'unsupported-version',
    );
  }

  const idText = get('id');
  if (idText === null) throw new PairingUriError('missing device id', 'missing');
  let id: Uint8Array;
  try {
    id = base64urlDecode(idText);
  } catch {
    throw new PairingUriError('invalid device id', 'invalid');
  }
  if (id.length !== 16) throw new PairingUriError('invalid device id', 'invalid');

  const secretText = get('s');
  if (secretText === null) throw new PairingUriError('missing secret', 'missing');
  let secret: Uint8Array;
  try {
    secret = base64urlDecode(secretText);
  } catch {
    throw new PairingUriError('invalid secret', 'invalid');
  }
  if (secret.length !== PAIR_SECRET_LEN) {
    throw new PairingUriError('invalid secret', 'invalid');
  }

  const name = get('n') ?? '';
  const addrsText = get('a');
  const addrs =
    addrsText === null || addrsText.length === 0 ? [] : addrsText.split(',').filter(Boolean);

  return { id, secret, name, addrs };
}

function proofMac(
  secret: Uint8Array,
  joining: DeviceId,
  host: DeviceId,
): Uint8Array {
  const data = new Uint8Array(PROOF_LABEL.length + joining.length + host.length);
  data.set(PROOF_LABEL, 0);
  data.set(joining, PROOF_LABEL.length);
  data.set(host, PROOF_LABEL.length + joining.length);
  return hmac(sha256, secret, data);
}

/**
 * 配对证明：`HMAC-SHA256(s, "sglink-pair-v0" || joiningId || hostId)`。
 *
 * 同时绑定密钥与两个身份，任一项不对都应验签失败。
 */
export function pairProof(
  secret: Uint8Array,
  joining: DeviceId,
  host: DeviceId,
): Uint8Array {
  if (secret.length !== PAIR_SECRET_LEN) {
    throw new Error(`pairing secret must be ${PAIR_SECRET_LEN} bytes`);
  }
  return proofMac(secret, joining, host);
}

/** 常量时间校验配对证明。 */
export function verifyPairProof(
  secret: Uint8Array,
  joining: DeviceId,
  host: DeviceId,
  proof: Uint8Array,
): boolean {
  if (secret.length !== PAIR_SECRET_LEN) return false;
  const expected = proofMac(secret, joining, host);
  return constantTimeEqual(expected, proof);
}

/** 对 nonce 的承诺：`SHA-256(nonce)`。 */
export function commitment(nonce: Uint8Array): Uint8Array {
  return sha256(nonce);
}

/** 校验承诺（常量时间）。 */
export function verifyCommitment(commit: Uint8Array, nonce: Uint8Array): boolean {
  return constantTimeEqual(commitment(nonce), commit);
}

/**
 * 6 位短认证串（SAS）：
 * `uint32(HMAC-SHA256(nA || nB, "sglink-sas-v0" || idA || idB)[0..4]) mod 1e6`
 *
 * A 为发起方、B 为响应方，顺序参与运算，因此两端算出同一个值，
 * 而中间人因为看到的 n 不同无法让两侧一致。
 */
export function sasCode(
  nonceA: Uint8Array,
  nonceB: Uint8Array,
  idA: DeviceId,
  idB: DeviceId,
): string {
  const key = new Uint8Array(nonceA.length + nonceB.length);
  key.set(nonceA, 0);
  key.set(nonceB, nonceA.length);
  const data = new Uint8Array(SAS_LABEL.length + idA.length + idB.length);
  data.set(SAS_LABEL, 0);
  data.set(idA, SAS_LABEL.length);
  data.set(idB, SAS_LABEL.length + idA.length);
  const digest = hmac(sha256, key, data);
  const value =
    ((digest[0]! << 24) | (digest[1]! << 16) | (digest[2]! << 8) | digest[3]!) >>> 0;
  return String(value % 1_000_000).padStart(6, '0');
}

/** 生成随机 nonce。 */
export function randomNonce(): Uint8Array {
  const out = new Uint8Array(PAIR_NONCE_LEN);
  globalThis.crypto.getRandomValues(out);
  return out;
}

/** 生成一次性配对密钥。 */
export function randomPairSecret(): Uint8Array {
  const out = new Uint8Array(PAIR_SECRET_LEN);
  globalThis.crypto.getRandomValues(out);
  return out;
}

/** 常量时间比较，长度不同直接失败。 */
export function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

const REGISTER_LABEL = new TextEncoder().encode('sglink-register-v0');

/**
 * 信令注册的签名载荷：
 * `"sglink-register-v0" ‖ id(16) ‖ publicKey(32) ‖ ts(u64BE) ‖ nonce(16)`
 *
 * 时间戳用 8 字节大端，避免不同实现的大小端歧义。服务端用这个载荷
 * 验签，从而确认"声称某设备 id 的一方确实持有对应私钥"。
 */
export function registerPayload(
  id: DeviceId,
  publicKey: Uint8Array,
  ts: number,
  nonce: Uint8Array,
): Uint8Array {
  const out = new Uint8Array(
    REGISTER_LABEL.length + id.length + publicKey.length + 8 + nonce.length,
  );
  let offset = 0;
  out.set(REGISTER_LABEL, offset);
  offset += REGISTER_LABEL.length;
  out.set(id, offset);
  offset += id.length;
  out.set(publicKey, offset);
  offset += publicKey.length;
  let remaining = BigInt(Math.trunc(ts));
  for (let i = 7; i >= 0; i--) {
    out[offset + i] = Number(remaining & 0xffn);
    remaining >>= 8n;
  }
  offset += 8;
  out.set(nonce, offset);
  return out;
}
