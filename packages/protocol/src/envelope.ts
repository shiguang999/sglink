/**
 * 消息信封（协议 §3.1）：`{ t: 类型, id?: 请求号, re?: 应答号, b?: 体 }`。
 *
 * 设计要点（沿用 nectarlink `envelope.rs` 的结论）：
 * - 类型是字符串而非枚举整数，便于跨版本演进与日志排查；
 * - 请求/应答用单调递增的 `id` 配对，`re` 指向被应答的 `id`；
 * - 体为 CBOR，未知字段忽略，保证"新对端 ↔ 旧对端"不会炸。
 */

import { Decoder, Encoder } from 'cbor-x';

import { ErrorBody, ErrorCode, ProtocolError, RemoteError, normalizeErrorCode } from './errors.js';

/** 线上信封。 */
export interface Envelope {
  /** 消息类型，见 {@link MsgType}。 */
  t: string;
  /** 请求号（请求方填写）。 */
  id?: number;
  /** 应答号（应答方填写，等于被应答请求的 id）。 */
  re?: number;
  /** 消息体。 */
  b?: unknown;
}

// 只保留 map 结构：不开启 record/结构化克隆等扩展，保证与其它语言实现互通。
const encoder = new Encoder({ useRecords: false, mapsAsObjects: true, variableMapSize: true });
const decoder = new Decoder({ useRecords: false, mapsAsObjects: true, variableMapSize: true });

/** 序列化信封为 CBOR 字节。 */
export function encodeEnvelope(env: Envelope): Uint8Array {
  return encoder.encode(env);
}

/** 反序列化信封；结构不合法抛 {@link ProtocolError}。 */
export function decodeEnvelope(bytes: Uint8Array): Envelope {
  let value: unknown;
  try {
    value = decoder.decode(bytes);
  } catch (e) {
    throw new ProtocolError(
      `malformed CBOR envelope: ${(e as Error).message}`,
      'bad-message',
    );
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new ProtocolError('envelope is not a map', 'bad-message');
  }
  const rec = value as Record<string, unknown>;
  const t = rec['t'];
  if (typeof t !== 'string' || t.length === 0) {
    throw new ProtocolError('envelope is missing a string type', 'bad-message');
  }
  const env: Envelope = { t };
  if (rec['id'] !== undefined) {
    if (!Number.isSafeInteger(rec['id'])) {
      throw new ProtocolError('envelope id is not an integer', 'bad-message');
    }
    env.id = rec['id'] as number;
  }
  if (rec['re'] !== undefined) {
    if (!Number.isSafeInteger(rec['re'])) {
      throw new ProtocolError('envelope re is not an integer', 'bad-message');
    }
    env.re = rec['re'] as number;
  }
  if (rec['b'] !== undefined) env.b = rec['b'];
  return env;
}

/** 构造一个无请求号的消息。 */
export function message(t: string, body?: unknown): Envelope {
  return body === undefined ? { t } : { t, b: body };
}

/** 构造一个请求。 */
export function request(t: string, id: number, body?: unknown): Envelope {
  const env: Envelope = { t, id };
  if (body !== undefined) env.b = body;
  return env;
}

/** 构造一个应答。 */
export function reply(t: string, re: number, body?: unknown): Envelope {
  const env: Envelope = { t, re };
  if (body !== undefined) env.b = body;
  return env;
}

/** 构造一个错误应答。 */
export function errorReply(re: number | undefined, code: number, msg?: string): Envelope {
  const body: ErrorBody = msg === undefined ? { code } : { code, msg };
  const env: Envelope = { t: MsgType.Error, b: body };
  if (re !== undefined) env.re = re;
  return env;
}

/**
 * 断言信封类型并取出消息体。
 *
 * 若对端发来 `error`，转换为 {@link RemoteError}，这样调用方只处理一种异常。
 */
export function expectBody<T>(env: Envelope, expected: string): T {
  if (env.t === expected) {
    return (env.b ?? {}) as T;
  }
  if (env.t === MsgType.Error) {
    const body = (env.b ?? {}) as Partial<ErrorBody>;
    const code = normalizeErrorCode(typeof body.code === 'number' ? body.code : ErrorCode.Unknown);
    throw new RemoteError(code, body.msg ?? '');
  }
  throw new ProtocolError(
    `expected ${expected}, got ${env.t}`,
    'unexpected-type',
  );
}

/** 线上消息类型常量。集中定义，避免各处拼写漂移。 */
export const MsgType = {
  /** 会话握手第一步：交换临时公钥与身份签名。 */
  Hello: 'hello',
  /** 握手确认，附带双方协商结果。 */
  HelloOk: 'hello.ok',
  /** 保活。 */
  Ping: 'ping',
  Pong: 'pong',
  /** 通用错误应答。 */
  Error: 'error',
  /** 断开。 */
  Bye: 'bye',

  // ---- 配对 ----
  PairBegin: 'pair.begin',
  PairChallenge: 'pair.challenge',
  PairProof: 'pair.proof',
  PairResult: 'pair.result',

  // ---- 远程控制会话 ----
  RemoteRequest: 'remote.request',
  RemoteAccept: 'remote.accept',
  RemoteReject: 'remote.reject',
  RemoteTicket: 'remote.ticket',

  // ---- 屏幕流 ----
  ScreenStart: 'screen.start',
  ScreenConfig: 'screen.config',
  ScreenStop: 'screen.stop',
  ScreenFrame: 'screen.frame',
  ScreenRequestKeyframe: 'screen.keyframe',
  /** 媒体流打开：后续二进制块走专用流，不再包信封。 */
  StreamOpen: 'stream.open',
  StreamClose: 'stream.close',

  // ---- 输入 ----
  InputMouse: 'input.mouse',
  InputKey: 'input.key',
  InputText: 'input.text',
  InputTouch: 'input.touch',

  // ---- 文件 ----
  FileOffer: 'file.offer',
  FileAccept: 'file.accept',
  FileChunk: 'file.chunk',
  FileDone: 'file.done',
  FileCancel: 'file.cancel',

  // ---- 剪贴板 ----
  ClipPush: 'clip.push',
  ClipPull: 'clip.pull',

  // ---- 设备与能力 ----
  DeviceInfo: 'device.info',
  Capabilities: 'capabilities',
  Quality: 'quality',
} as const;

export type MsgTypeValue = (typeof MsgType)[keyof typeof MsgType];
