/**
 * 设备注册表（协议 §10.2）。
 *
 * 只保存**公开**信息：设备 id、公钥、显示名、最近地址、在线状态。
 * 不保存任何密钥材料、不保存会话内容。
 *
 * 安全要点：
 * - 注册必须携带设备私钥签名，服务端验签后才记录；
 * - 时间戳与 nonce 用于防重放（同一 nonce 只能注册一次）；
 * - 公钥一旦登记，后续注册必须用同一公钥，否则拒绝（防设备 id 被抢注/替换）。
 *   设备换机必须显式注销旧记录。
 */

import { verifySignature } from '@sglink/protocol';

import { RegisterBody, registerPayload } from './protocol.js';

/** 注册记录。 */
export interface DeviceRecord {
  idHex: string;
  publicKey: Uint8Array;
  name: string;
  kind: string;
  protocol: number;
  /** 观察到的公网地址（`ip:port`），由服务端从连接推导。 */
  observedAddr: string | null;
  /** 客户端自报的局域网地址。 */
  lanAddrs: string[];
  /** 最近一次心跳时间。 */
  lastSeen: number;
}

export interface RegisterResult {
  ok: boolean;
  reason?: string;
}

/** 注册时间戳允许的时钟偏差（毫秒）。 */
const MAX_CLOCK_SKEW_MS = 5 * 60 * 1000;

/** 设备多久没心跳算离线。 */
export const DEVICE_TIMEOUT_MS = 45_000;

/**
 * 设备注册表。
 */
export class DeviceRegistry {
  private readonly devices = new Map<string, DeviceRecord>();
  /** 已用过的 nonce，防注册重放。 */
  private readonly seenNonces = new Map<string, number>();
  private readonly now: () => number;

  constructor(now: () => number = Date.now) {
    this.now = now;
  }

  /**
   * 注册或更新一台设备。
   *
   * @param body        注册请求体
   * @param observedAddr 服务端观察到的对端地址
   * @param lanAddrs    客户端自报的局域网地址
   */
  register(
    body: RegisterBody,
    observedAddr: string | null,
    lanAddrs: string[] = [],
  ): RegisterResult {
    if (body.id.length !== 16) return { ok: false, reason: 'invalid device id length' };
    if (body.publicKey.length !== 32) return { ok: false, reason: 'invalid public key' };
    if (body.nonce.length !== 16) return { ok: false, reason: 'invalid nonce' };
    if (body.sig.length !== 64) return { ok: false, reason: 'invalid signature' };

    // 时间戳防重放（太旧或太新都拒绝）
    const skew = Math.abs(this.now() - body.ts);
    if (skew > MAX_CLOCK_SKEW_MS) {
      return { ok: false, reason: 'clock skew too large' };
    }

    const idHex = Buffer.from(body.id).toString('hex');
    const nonceHex = Buffer.from(body.nonce).toString('hex');
    if (this.seenNonces.has(nonceHex)) {
      return { ok: false, reason: 'nonce already used' };
    }

    // 验签：证明持有该 id 对应的私钥
    const payload = registerPayload(body.id, body.publicKey, body.ts, body.nonce);
    if (!verifySignature(body.publicKey, payload, body.sig)) {
      return { ok: false, reason: 'signature verification failed' };
    }

    // 公钥 pinning：已有记录时公钥必须一致
    const existing = this.devices.get(idHex);
    if (existing !== undefined) {
      if (!bytesEqual(existing.publicKey, body.publicKey)) {
        return {
          ok: false,
          reason: 'device id already registered with a different public key',
        };
      }
    }

    this.seenNonces.set(nonceHex, this.now());
    this.pruneNonces();

    this.devices.set(idHex, {
      idHex,
      publicKey: new Uint8Array(body.publicKey),
      name: body.name,
      kind: body.kind,
      protocol: body.protocol,
      observedAddr,
      lanAddrs: [...lanAddrs],
      lastSeen: this.now(),
    });
    return { ok: true };
  }

  /** 心跳：更新 lastSeen。返回该设备是否存在。 */
  touch(idHex: string): boolean {
    const record = this.devices.get(idHex);
    if (record === undefined) return false;
    record.lastSeen = this.now();
    return true;
  }

  /** 查询设备。 */
  get(idHex: string): DeviceRecord | undefined {
    return this.devices.get(idHex);
  }

  /** 是否在线。 */
  isOnline(idHex: string): boolean {
    const record = this.devices.get(idHex);
    if (record === undefined) return false;
    return this.now() - record.lastSeen < DEVICE_TIMEOUT_MS;
  }

  /** 注销设备。 */
  remove(idHex: string): boolean {
    return this.devices.delete(idHex);
  }

  /** 列出所有在线设备（不含公钥以外的敏感信息）。 */
  onlineDevices(): DeviceRecord[] {
    const out: DeviceRecord[] = [];
    for (const record of this.devices.values()) {
      if (this.now() - record.lastSeen < DEVICE_TIMEOUT_MS) out.push(record);
    }
    return out;
  }

  /** 清理超时设备与过期 nonce。 */
  sweep(): string[] {
    const removed: string[] = [];
    for (const [idHex, record] of this.devices) {
      if (this.now() - record.lastSeen >= DEVICE_TIMEOUT_MS) {
        this.devices.delete(idHex);
        removed.push(idHex);
      }
    }
    this.pruneNonces();
    return removed;
  }

  /** 当前设备数（含离线）。 */
  get size(): number {
    return this.devices.size;
  }

  private pruneNonces(): void {
    // nonce 只需记住比时钟偏差更长的时间
    const cutoff = this.now() - MAX_CLOCK_SKEW_MS * 2;
    for (const [nonce, ts] of this.seenNonces) {
      if (ts < cutoff) this.seenNonces.delete(nonce);
    }
  }
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}
