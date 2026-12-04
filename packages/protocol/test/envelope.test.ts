import { describe, expect, it } from 'vitest';

import {
  Envelope,
  MsgType,
  ProtocolError,
  RemoteError,
  decodeEnvelope,
  encodeEnvelope,
  errorReply,
  expectBody,
  message,
  reply,
  request,
} from '../src/index.js';

describe('信封 CBOR 往返', () => {
  it('往返带体的请求', () => {
    const env = request(MsgType.Ping, 7, { ts: 12345 });
    const decoded = decodeEnvelope(encodeEnvelope(env));
    expect(decoded.t).toBe(MsgType.Ping);
    expect(decoded.id).toBe(7);
    expect(decoded.b).toEqual({ ts: 12345 });
  });

  it('往返无体消息', () => {
    const decoded = decodeEnvelope(encodeEnvelope(message(MsgType.Bye)));
    expect(decoded).toEqual({ t: MsgType.Bye });
  });

  it('往返应答', () => {
    const decoded = decodeEnvelope(encodeEnvelope(reply(MsgType.Pong, 7, { ts: 9 })));
    expect(decoded.re).toBe(7);
    expect(decoded.id).toBeUndefined();
  });

  it('忽略未知字段（向后兼容）', () => {
    // 模拟"更新的对端"多发了一个字段
    const raw = { t: MsgType.Ping, id: 1, future: 'ignored', b: { ts: 5, extra: true } };
    const { Encoder } = require('cbor-x') as typeof import('cbor-x');
    const enc = new Encoder({ useRecords: false, mapsAsObjects: true });
    const decoded = decodeEnvelope(enc.encode(raw));
    expect(decoded.t).toBe(MsgType.Ping);
    expect(decoded.id).toBe(1);
  });

  it('保留二进制字段为 Uint8Array', () => {
    const payload = new Uint8Array([1, 2, 3, 255]);
    const decoded = decodeEnvelope(encodeEnvelope(request('x', 1, { data: payload })));
    const body = decoded.b as { data: Uint8Array };
    expect(body.data).toBeInstanceOf(Uint8Array);
    expect(Array.from(body.data)).toEqual([1, 2, 3, 255]);
  });

  it('拒绝非 map 负载', () => {
    const { Encoder } = require('cbor-x') as typeof import('cbor-x');
    const enc = new Encoder({ useRecords: false, mapsAsObjects: true });
    expect(() => decodeEnvelope(enc.encode([1, 2, 3]))).toThrow(ProtocolError);
    expect(() => decodeEnvelope(enc.encode('string'))).toThrow(ProtocolError);
    expect(() => decodeEnvelope(enc.encode(42))).toThrow(ProtocolError);
  });

  it('拒绝缺少类型或类型非字符串', () => {
    const { Encoder } = require('cbor-x') as typeof import('cbor-x');
    const enc = new Encoder({ useRecords: false, mapsAsObjects: true });
    expect(() => decodeEnvelope(enc.encode({ id: 1 }))).toThrow(ProtocolError);
    expect(() => decodeEnvelope(enc.encode({ t: 5 }))).toThrow(ProtocolError);
    expect(() => decodeEnvelope(enc.encode({ t: '' }))).toThrow(ProtocolError);
  });

  it('拒绝非整数的 id', () => {
    const { Encoder } = require('cbor-x') as typeof import('cbor-x');
    const enc = new Encoder({ useRecords: false, mapsAsObjects: true });
    expect(() => decodeEnvelope(enc.encode({ t: 'x', id: 1.5 }))).toThrow(ProtocolError);
  });

  it('拒绝垃圾字节', () => {
    expect(() => decodeEnvelope(new Uint8Array([0xff, 0x00, 0x13]))).toThrow(ProtocolError);
  });
});

describe('expectBody', () => {
  it('类型匹配时返回体', () => {
    const env = request(MsgType.Ping, 1, { ts: 3 });
    expect(expectBody<{ ts: number }>(env, MsgType.Ping).ts).toBe(3);
  });

  it('类型不匹配时抛 ProtocolError', () => {
    expect(() => expectBody({ t: MsgType.Pong }, MsgType.Ping)).toThrow(ProtocolError);
  });

  it('对端错误转成 RemoteError', () => {
    const env = errorReply(5, 3, 'nope');
    try {
      expectBody(env, MsgType.Ping);
      expect.unreachable('should have thrown');
    } catch (e) {
      expect(e).toBeInstanceOf(RemoteError);
      expect((e as RemoteError).code).toBe(3);
      expect((e as RemoteError).message).toBe('nope');
    }
  });

  it('未知错误码降级为 Unknown', () => {
    const env = errorReply(1, 9999, 'future code');
    try {
      expectBody(env, MsgType.Ping);
      expect.unreachable();
    } catch (e) {
      expect((e as RemoteError).code).toBe(0xff);
    }
  });

  it('缺少体时返回空对象', () => {
    expect(expectBody<Record<string, never>>({ t: 'x' }, 'x')).toEqual({});
  });
});

describe('信封构造器', () => {
  it('message 不填 id', () => {
    const env: Envelope = message('a', { b: 1 });
    expect(env.id).toBeUndefined();
    expect(env.re).toBeUndefined();
  });

  it('request 填 id', () => {
    expect(request('a', 3).id).toBe(3);
  });

  it('errorReply 可无 re', () => {
    const env = errorReply(undefined, 2, 'x');
    expect(env.re).toBeUndefined();
    expect((env.b as { code: number }).code).toBe(2);
  });
});
