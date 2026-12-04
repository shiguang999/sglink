/**
 * 零知识中继（协议 §10.3，PRD FR-2.5）。
 *
 * 中继的职责只有一件：把 A 发来的字节原样转给同一房间的 B，反之亦然。
 * 它**不解析**、**不缓存**、**不持有任何密钥**。
 *
 * 房间模型：
 *
 * ```
 *   A ──┐                    ┌── B
 *       ├── room "abc123" ───┤
 *   C ──┘                    └── D
 * ```
 *
 * - 一个房间最多 2 个成员（一对一转发），符合本产品"点对点会话"的语义；
 * - 房间由服务端签发、有有效期，客户端不能用任意 room 名连进来；
 * - 成员进出以 `join`/`leave` 事件通知，上层据此判断"对端已断"。
 *
 * 为什么不用 TURN：TURN 是 UDP 转发，对浏览器的 WebRTC 友好，但它会
 * 解析 STUN 头且依赖 coturn 这类外部进程。本产品的中继只需转发已加密的
 * 应用层帧，自己实现反而更简单、更可控，且能保证"零知识"这一产品承诺
 * 在代码层面可见可审计。
 */

import { EventEmitter } from 'node:events';

import { randomBytes } from 'node:crypto';

/** 中继房间。 */
export interface RelayRoom {
  /** 房间标识（URL 安全）。 */
  id: string;
  /** 成员标识（设备 id 十六进制）。 */
  members: string[];
  /** 创建时间。 */
  createdAt: number;
  /** 过期时间。 */
  expiresAt: number;
}

export interface RelayEvents {
  /** 成员加入。 */
  join: [room: string, member: string];
  /** 成员离开。 */
  leave: [room: string, member: string];
  /** 房间过期销毁。 */
  expired: [room: string];
}

export interface RelayOptions {
  /** 房间有效期（毫秒），默认 10 分钟。 */
  roomTtlMs?: number;
  /** 单房间最大成员数，默认 2。 */
  maxMembers?: number;
  /** 清理间隔（毫秒），默认 30 秒。 */
  sweepIntervalMs?: number;
  /** 时钟注入（测试用）。 */
  now?: () => number;
}

/** 中继房间管理。 */
export class RelayHub extends EventEmitter<RelayEvents> {
  private readonly rooms = new Map<string, RelayRoom>();
  /** member → room 反查，保证一个成员只在一个房间。 */
  private readonly memberRoom = new Map<string, string>();
  private readonly roomTtlMs: number;
  private readonly maxMembers: number;
  private readonly now: () => number;
  private sweepTimer: NodeJS.Timeout | null = null;

  constructor(options: RelayOptions = {}) {
    super();
    this.roomTtlMs = options.roomTtlMs ?? 10 * 60 * 1000;
    this.maxMembers = options.maxMembers ?? 2;
    this.now = options.now ?? Date.now;
    const interval = options.sweepIntervalMs ?? 30_000;
    if (interval > 0) {
      this.sweepTimer = setInterval(() => this.sweep(), interval);
      this.sweepTimer.unref?.();
    }
  }

  /**
   * 签发一个新房间。
   *
   * @param members 预分配的成员（通常两端同时被授予同一 room）
   */
  create(members: string[]): RelayRoom {
    const id = randomBytes(16).toString('base64url');
    const room: RelayRoom = {
      id,
      members: [...members],
      createdAt: this.now(),
      expiresAt: this.now() + this.roomTtlMs,
    };
    this.rooms.set(id, room);
    for (const member of members) this.memberRoom.set(member, id);
    return room;
  }

  /**
   * 签发一对一的房间，两端共用。
   *
   * 这是中继的主要用法：A 想连 B，服务端给一个 room，两端各自连上后
   * 中继就把它们的字节互转。
   */
  createPair(memberA: string, memberB: string): RelayRoom {
    return this.create([memberA, memberB]);
  }

  /** 取房间；不存在或已过期返回 undefined。 */
  get(roomId: string): RelayRoom | undefined {
    const room = this.rooms.get(roomId);
    if (room === undefined) return undefined;
    if (this.now() > room.expiresAt) {
      this.destroy(roomId);
      return undefined;
    }
    return room;
  }

  /**
   * 校验某成员是否可以进入房间。
   *
   * 只有被服务端预分配的成员才能进，防止猜到 room id 的第三方窃听。
   */
  canJoin(roomId: string, member: string): boolean {
    const room = this.get(roomId);
    if (room === undefined) return false;
    return room.members.includes(member);
  }

  /** 查找某成员所在的房间。 */
  roomOf(member: string): RelayRoom | undefined {
    const roomId = this.memberRoom.get(member);
    return roomId === undefined ? undefined : this.get(roomId);
  }

  /**
   * 成员加入。
   *
   * 返回该成员应该转发到的对端标识；没有对端在线时返回 null
   * （先到的成员等待，后到的触发通知）。
   */
  join(roomId: string, member: string): { peer: string | null; ok: boolean } {
    if (!this.canJoin(roomId, member)) return { peer: null, ok: false };
    const room = this.get(roomId)!;
    const others = room.members.filter((m) => m !== member);
    this.emit('join', roomId, member);
    // 找到已在线的对端（由上层维护在线集合，这里只报告房间内的其它成员）
    const peer = others.length === 1 ? others[0]! : null;
    return { peer, ok: true };
  }

  /** 成员离开。 */
  leave(roomId: string, member: string): void {
    const room = this.rooms.get(roomId);
    if (room === undefined) return;
    room.members = room.members.filter((m) => m !== member);
    if (this.memberRoom.get(member) === roomId) this.memberRoom.delete(member);
    this.emit('leave', roomId, member);
  }

  /** 销毁房间。 */
  destroy(roomId: string): void {
    const room = this.rooms.get(roomId);
    if (room === undefined) return;
    this.rooms.delete(roomId);
    for (const member of room.members) {
      if (this.memberRoom.get(member) === roomId) this.memberRoom.delete(member);
    }
    this.emit('expired', roomId);
  }

  /** 清理过期房间。 */
  sweep(): number {
    let removed = 0;
    const now = this.now();
    for (const [id, room] of this.rooms) {
      if (now > room.expiresAt) {
        this.destroy(id);
        removed += 1;
      }
    }
    return removed;
  }

  /** 当前房间数。 */
  get size(): number {
    return this.rooms.size;
  }

  /** 停止后台清理。 */
  dispose(): void {
    if (this.sweepTimer !== null) clearInterval(this.sweepTimer);
    this.sweepTimer = null;
    this.rooms.clear();
    this.memberRoom.clear();
  }
}
