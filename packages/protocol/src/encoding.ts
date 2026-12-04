/**
 * 跨平台编解码工具（协议 §0）。
 *
 * 协议层必须同时跑在 Node、Electron 主进程、Electron 渲染进程与浏览器里。
 * `Buffer` 在浏览器不存在，因此这里用纯 JS 实现 hex / base64url / UTF-8，
 * 不依赖任何平台 API。
 */

const HEX_ALPHABET = '0123456789abcdef';
const BASE64URL_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';

/** 字节数组转十六进制字符串（小写）。 */
export function toHex(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i++) {
    const byte = bytes[i]!;
    out += HEX_ALPHABET[byte >>> 4]! + HEX_ALPHABET[byte & 0x0f]!;
  }
  return out;
}

/** 十六进制字符串转字节数组；非法输入抛错。 */
export function fromHex(text: string): Uint8Array {
  if (text.length % 2 !== 0) throw new Error('hex string must have an even length');
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i++) {
    const high = hexDigit(text.charCodeAt(i * 2));
    const low = hexDigit(text.charCodeAt(i * 2 + 1));
    if (high < 0 || low < 0) throw new Error(`invalid hex character in "${text}"`);
    out[i] = (high << 4) | low;
  }
  return out;
}

function hexDigit(code: number): number {
  if (code >= 48 && code <= 57) return code - 48; // 0-9
  if (code >= 97 && code <= 102) return code - 87; // a-f
  if (code >= 65 && code <= 70) return code - 55; // A-F
  return -1;
}

/** 字节数组转 base64url（无填充）。 */
export function toBase64Url(bytes: Uint8Array): string {
  let out = '';
  let i = 0;
  for (; i + 2 < bytes.length; i += 3) {
    const chunk = (bytes[i]! << 16) | (bytes[i + 1]! << 8) | bytes[i + 2]!;
    out += BASE64URL_ALPHABET[(chunk >>> 18) & 63]!;
    out += BASE64URL_ALPHABET[(chunk >>> 12) & 63]!;
    out += BASE64URL_ALPHABET[(chunk >>> 6) & 63]!;
    out += BASE64URL_ALPHABET[chunk & 63]!;
  }
  const remaining = bytes.length - i;
  if (remaining === 1) {
    const chunk = bytes[i]! << 16;
    out += BASE64URL_ALPHABET[(chunk >>> 18) & 63]!;
    out += BASE64URL_ALPHABET[(chunk >>> 12) & 63]!;
  } else if (remaining === 2) {
    const chunk = (bytes[i]! << 16) | (bytes[i + 1]! << 8);
    out += BASE64URL_ALPHABET[(chunk >>> 18) & 63]!;
    out += BASE64URL_ALPHABET[(chunk >>> 12) & 63]!;
    out += BASE64URL_ALPHABET[(chunk >>> 6) & 63]!;
  }
  return out;
}

/** base64url（无填充）转字节数组；非法输入抛错。 */
export function fromBase64Url(text: string): Uint8Array {
  const clean = text.replace(/=+$/, '');
  const out: number[] = [];
  let bits = 0;
  let value = 0;
  for (let i = 0; i < clean.length; i++) {
    const digit = BASE64URL_ALPHABET.indexOf(clean[i]!);
    if (digit < 0) throw new Error(`invalid base64url character "${clean[i]}"`);
    value = (value << 6) | digit;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push((value >>> bits) & 0xff);
    }
  }
  return new Uint8Array(out);
}

/** UTF-8 编码。 */
export function utf8Encode(text: string): Uint8Array {
  return new TextEncoder().encode(text);
}

/** UTF-8 解码。 */
export function utf8Decode(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes);
}

/** 常量时间比较（长度不同直接失败）。 */
export function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

/** 拼接多个字节数组。 */
export function concatBytes(...parts: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const part of parts) total += part.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

/** 生成密码学安全的随机字节。 */
export function randomBytes(length: number): Uint8Array {
  const out = new Uint8Array(length);
  globalThis.crypto.getRandomValues(out);
  return out;
}
