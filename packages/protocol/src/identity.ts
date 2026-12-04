/**
 * 设备身份（协议 §5）。
 *
 * 每台设备持有一对长期 Ed25519 密钥：
 * - 私钥永不出设备，存于系统安全存储（Windows DPAPI / 浏览器 IndexedDB + 口令派生）；
 * - `deviceId = BLAKE3(pubkey)[0..16]`，人类可读形式为 26 字符 base32。
 *
 * 设备身份是整套信任模型的根：配对建立的是"两个 deviceId 互相信任"，
 * 之后所有会话都由这两个长期密钥派生/签名。
 */

import { ed25519 } from '@noble/curves/ed25519';
import { blake3 } from '@noble/hashes/blake3.js';

import { fromHex, toHex } from './encoding.js';

/** 设备标识：16 字节，由公钥哈希得到。 */
export type DeviceId = Uint8Array;

export const DEVICE_ID_LEN = 16;

/** 计算设备标识。 */
export function deviceIdFromPublicKey(publicKey: Uint8Array): DeviceId {
  return blake3(publicKey).subarray(0, DEVICE_ID_LEN);
}

/** 设备标识的十六进制形式（日志与存储用）。 */
export function deviceIdToHex(id: DeviceId): string {
  return toHex(id);
}

/** 从十六进制解析设备标识。 */
export function deviceIdFromHex(hex: string): DeviceId {
  if (hex.length !== DEVICE_ID_LEN * 2) {
    throw new Error(`device id must be ${DEVICE_ID_LEN * 2} hex chars`);
  }
  const bytes = fromHex(hex);
  if (bytes.length !== DEVICE_ID_LEN) throw new Error('invalid device id hex');
  return bytes;
}

const BASE32_ALPHABET = 'abcdefghijklmnopqrstuvwxyz234567';

/** 设备标识的 base32 形式（用户可见、可手抄）。 */
export function deviceIdToBase32(id: DeviceId): string {
  let bits = 0;
  let value = 0;
  let out = '';
  for (const byte of id) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      out += BASE32_ALPHABET[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
  }
  if (bits > 0) {
    out += BASE32_ALPHABET[(value << (5 - bits)) & 31];
  }
  return out;
}

/** 解析 base32 设备标识；长度或字符不合法返回 null。 */
export function deviceIdFromBase32(text: string): DeviceId | null {
  const clean = text.trim().toLowerCase();
  const expected = Math.ceil((DEVICE_ID_LEN * 8) / 5);
  if (clean.length !== expected) return null;
  const out = new Uint8Array(DEVICE_ID_LEN);
  let bits = 0;
  let value = 0;
  let index = 0;
  for (const ch of clean) {
    const digit = BASE32_ALPHABET.indexOf(ch);
    if (digit < 0) return null;
    value = (value << 5) | digit;
    bits += 5;
    if (bits >= 8) {
      if (index >= DEVICE_ID_LEN) return null;
      out[index++] = (value >>> (bits - 8)) & 0xff;
      bits -= 8;
    }
  }
  return index === DEVICE_ID_LEN ? out : null;
}

/** 设备类型（PRD §4.1）。 */
export type DeviceKind = 'pc' | 'phone' | 'tablet' | 'browser';

/** 设备能力集（PRD §4.1）：决定能承担哪个方向的什么角色。 */
export interface Capabilities {
  /** 能否作为被控端被看屏。 */
  capture: boolean;
  /** 能否注入键鼠。 */
  injectInput: boolean;
  /** 能否接收文件。 */
  receiveFiles: boolean;
  /** 能否发送文件。 */
  sendFiles: boolean;
  /** 能否同步剪贴板。 */
  clipboard: boolean;
  /** 能否转发通知。 */
  notifications: boolean;
  /** 能否共享/接收音频。 */
  audio: boolean;
  /** 可捕获的显示器数量。 */
  displays: number;
}

/** 全部关闭的保守能力集（默认值，符合 PRD FR-5.7"默认保守"）。 */
export function noCapabilities(): Capabilities {
  return {
    capture: false,
    injectInput: false,
    receiveFiles: false,
    sendFiles: false,
    clipboard: false,
    notifications: false,
    audio: false,
    displays: 0,
  };
}

/**
 * 某类设备的典型能力集。
 *
 * 注意这只是"能做什么"的技术声明，不代表"已允许做什么"——授权是
 * 另一层（配对记录里的 `allowRemote` 等，见 PRD FR-6.6）。
 */
export function capabilityDefaults(kind: DeviceKind): Capabilities {
  switch (kind) {
    case 'pc':
      return {
        capture: true,
        injectInput: true,
        receiveFiles: true,
        sendFiles: true,
        clipboard: true,
        notifications: true,
        audio: true,
        displays: 1,
      };
    case 'phone':
    case 'tablet':
      return {
        capture: true,
        injectInput: false,
        receiveFiles: true,
        sendFiles: true,
        clipboard: true,
        notifications: true,
        audio: true,
        displays: 1,
      };
    case 'browser':
      // 浏览器只能当主控端：不能抓系统屏、不能注入系统输入
      return {
        capture: false,
        injectInput: false,
        receiveFiles: true,
        sendFiles: true,
        clipboard: false,
        notifications: false,
        audio: true,
        displays: 0,
      };
  }
}

/** 一台设备的公开信息（可安全交换给对端）。 */
export interface DeviceInfo {
  id: DeviceId;
  /** Ed25519 公钥（32 字节）。 */
  publicKey: Uint8Array;
  /** 用户设置的显示名。 */
  name: string;
  kind: DeviceKind;
  capabilities: Capabilities;
  /** 协议版本，用于兼容性判断。 */
  protocol: number;
}

/** 当前协议版本。 */
export const PROTOCOL_VERSION = 1;

/** 一台设备的长期身份（含私钥，绝不外发）。 */
export class Identity {
  private constructor(
    readonly privateKey: Uint8Array,
    readonly publicKey: Uint8Array,
    readonly id: DeviceId,
  ) {}

  /** 生成新身份。 */
  static generate(): Identity {
    const privateKey = ed25519.utils.randomSecretKey();
    return Identity.fromPrivateKey(privateKey);
  }

  /** 从 32 字节私钥恢复身份。 */
  static fromPrivateKey(privateKey: Uint8Array): Identity {
    if (privateKey.length !== 32) {
      throw new Error(`ed25519 private key must be 32 bytes, got ${privateKey.length}`);
    }
    const publicKey = ed25519.getPublicKey(privateKey);
    return new Identity(
      new Uint8Array(privateKey),
      new Uint8Array(publicKey),
      deviceIdFromPublicKey(publicKey),
    );
  }

  /** 用长期密钥签名。 */
  sign(message: Uint8Array): Uint8Array {
    return ed25519.sign(message, this.privateKey);
  }

  /** 设备标识的 base32 形式。 */
  get shortId(): string {
    return deviceIdToBase32(this.id);
  }
}

/** 用公钥验签。任何异常都视为验签失败。 */
export function verifySignature(
  publicKey: Uint8Array,
  message: Uint8Array,
  signature: Uint8Array,
): boolean {
  try {
    return ed25519.verify(signature, message, publicKey, { zip215: false });
  } catch {
    return false;
  }
}

/** 校验公钥长度。 */
export function isValidPublicKey(publicKey: Uint8Array): boolean {
  if (publicKey.length !== 32) return false;
  try {
    ed25519.utils.getExtendedPublicKey(publicKey);
    return true;
  } catch {
    return false;
  }
}

/**
 * 校验设备信息自洽：`id` 必须确实由 `publicKey` 推导。
 *
 * 这是防身份伪造的第一道闸：对端发来的 DeviceInfo 若 id 与公钥不匹配，
 * 直接拒绝，否则攻击者可声称任意 id。
 */
export function isConsistentDeviceInfo(info: DeviceInfo): boolean {
  if (!isValidPublicKey(info.publicKey)) return false;
  const derived = deviceIdFromPublicKey(info.publicKey);
  if (derived.length !== info.id.length) return false;
  let diff = 0;
  for (let i = 0; i < derived.length; i++) diff |= derived[i]! ^ info.id[i]!;
  return diff === 0;
}
