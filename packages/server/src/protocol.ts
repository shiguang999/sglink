/**
 * 服务端协议（协议 §10）。
 *
 * 服务端有两类职责，它们的信任级别完全不同：
 *
 * | 职责 | 能看到什么 | 信任要求 |
 * |---|---|---|
 * | **信令**（设备注册、地址撮合、票据） | 设备 id、公钥、IP、在线状态 | 不可信：即使被攻破也不能解密业务数据 |
 * | **中继**（转发加密帧） | 密文与流量大小 | 零知识：只按 room 转发字节 |
 *
 * 因此服务端**从不持有会话密钥**，也**不参与会话握手**——握手是端到端的。
 * 服务端只做三件事：
 * 1. 告诉 A："B 的这些地址可以试试"；
 * 2. 给 A 和 B 分配同一个 room，让它们经中继互相转发；
 * 3. 校验设备公钥的签名，防止冒充（但不替代端到端身份校验）。
 */

/** 信令消息类型。 */
export const SignalType = {
  /** 客户端 → 服务端：注册在线（携带设备信息与签名）。 */
  Register: 'signal.register',
  RegisterOk: 'signal.register.ok',
  /** 客户端 → 服务端：查询对端在线状态与候选地址。 */
  Lookup: 'signal.lookup',
  LookupResult: 'signal.lookup.result',
  /** 客户端 → 服务端：申请中继房间。 */
  RelayRequest: 'signal.relay.request',
  RelayGrant: 'signal.relay.grant',
  /** 服务端 → 客户端：对端上线/下线通知。 */
  PeerOnline: 'signal.peer.online',
  PeerOffline: 'signal.peer.offline',
  /** 心跳。 */
  Ping: 'signal.ping',
  Pong: 'signal.pong',
  Error: 'signal.error',
} as const;

export type SignalTypeValue = (typeof SignalType)[keyof typeof SignalType];

/** 注册请求体。 */
export interface RegisterBody {
  /** 设备标识（16 字节）。 */
  id: Uint8Array;
  /** Ed25519 公钥。 */
  publicKey: Uint8Array;
  /** 设备显示名。 */
  name: string;
  /** 设备类型。 */
  kind: string;
  /** 协议版本。 */
  protocol: number;
  /** 本次注册的时间戳（Unix 毫秒），用于防重放。 */
  ts: number;
  /** nonce（16 字节），一次性。 */
  nonce: Uint8Array;
  /** 对 `"sglink-register-v0" || id || publicKey || ts || nonce` 的签名。 */
  sig: Uint8Array;
}

/** 注册应答。 */
export interface RegisterOkBody {
  /** 服务端时间（用于校正本地时钟）。 */
  ts: number;
  /** 心跳间隔建议（毫秒）。 */
  heartbeatMs: number;
}

/** 查询请求体。 */
export interface LookupBody {
  /** 目标设备标识。 */
  id: Uint8Array;
}

/** 查询结果。 */
export interface LookupResultBody {
  /** 是否在线。 */
  online: boolean;
  /** 对端公钥（服务端代为转发，**调用方必须自行校验 id 与公钥一致**）。 */
  publicKey?: Uint8Array;
  /** 对端名称。 */
  name?: string;
  /** 候选地址列表（`ip:port`），含公网映射与局域网地址。 */
  addrs?: string[];
  /** 是否允许中继。 */
  relay?: boolean;
}

/** 中继申请。 */
export interface RelayRequestBody {
  /** 希望与哪个设备建立中继。 */
  peer: Uint8Array;
  /** 期望的会话标识（由发起方生成，双方需一致）。 */
  session: string;
}

/** 中继授权。 */
export interface RelayGrantBody {
  /** 中继房间标识。 */
  room: string;
  /** 中继服务器地址（`wss://.../relay`）。 */
  url: string;
  /** 房间有效期（Unix 毫秒）。 */
  expiresAt: number;
}

/** 对端在线通知。 */
export interface PeerOnlineBody {
  id: Uint8Array;
  name: string;
  addrs: string[];
}

/** 服务端错误。 */
export interface SignalErrorBody {
  code: number;
  msg: string;
}

/** 注册签名载荷：`"sglink-register-v0" || id || publicKey || ts(u64BE) || nonce`。 */
export function registerPayload(
  id: Uint8Array,
  publicKey: Uint8Array,
  ts: number,
  nonce: Uint8Array,
): Uint8Array {
  const label = new TextEncoder().encode('sglink-register-v0');
  const out = new Uint8Array(label.length + id.length + publicKey.length + 8 + nonce.length);
  let offset = 0;
  out.set(label, offset);
  offset += label.length;
  out.set(id, offset);
  offset += id.length;
  out.set(publicKey, offset);
  offset += publicKey.length;
  // 时间戳用 8 字节大端，避免不同实现的大小端歧义。
  let remaining = BigInt(ts);
  for (let i = 7; i >= 0; i--) {
    out[offset + i] = Number(remaining & 0xffn);
    remaining >>= 8n;
  }
  offset += 8;
  out.set(nonce, offset);
  return out;
}
