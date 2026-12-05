// mxpyrd viewer protocol in the browser: password handshake (PBKDF2 +
// HMAC proofs), AES-256-GCM message channel, and the message types the web
// controller uses. Mirrors internal/session/crypto.go and protocol.go of
// the desktop app. The gateway only carries bytes; everything here runs end
// to end with the host.

export const Msg = {
  Frame: 0x10, ScreenInfo: 0x11, Pong: 0x12, Notice: 0x13, Video: 0x14,
  CodecInfo: 0x15, HostStats: 0x16, Clipboard: 0x26, Cursor: 0x29,
  Mouse: 0x20, Key: 0x21, Ping: 0x22, Quality: 0x23, RequestKey: 0x24,
  Disconnect: 0x25, SelectMonitor: 0x27, FrameAck: 0x2A, CodecCaps: 0x2B,
  SAS: 0x2C, ViewerScreen: 0x34, ScreenState: 0x1C, StreamSettings: 0x28, AudioState: 0x1A, Audio: 0x1B, AudioReq: 0x31,
};

export const Codec = { JPEG: 0, H264: 1, H265: 2, AV1: 3 };
export const CodecCap = { H264: 1, H265: 2, AV1: 4 };

const enc = new TextEncoder();
const dec = new TextDecoder();
const subtle = () => {
  if (!globalThis.crypto || !crypto.subtle) {
    throw new Error('浏览器不允许在非 HTTPS 页面上加密，请用 https:// 打开');
  }
  return crypto.subtle;
};

export function concat(...parts) {
  let n = 0;
  for (const p of parts) n += p.length;
  const out = new Uint8Array(n);
  let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}

async function hmac(key, ...parts) {
  const k = await subtle().importKey('raw', key, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const data = concat(...parts.map(p => (typeof p === 'string' ? enc.encode(p) : p)));
  return new Uint8Array(await subtle().sign('HMAC', k, data));
}

async function deriveMaster(password, cn, sn) {
  const k = await subtle().importKey('raw', enc.encode(password), 'PBKDF2', false, ['deriveBits']);
  const bits = await subtle().deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: concat(cn, sn), iterations: 40000 }, k, 256);
  return new Uint8Array(bits);
}

function eq(a, b) {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a[i] ^ b[i];
  return d === 0;
}

function incIV(iv) {
  for (let i = iv.length - 1; i >= 0; i--) {
    iv[i] = (iv[i] + 1) & 0xff;
    if (iv[i] !== 0) return;
  }
}

const STATUS_ERR = {
  1: '密码错误', 2: '对方已有连接，请稍后再试', 3: '对方服务已停止',
  5: '对方拒绝了连接', 6: '对方没有在 30 秒内接受，连接已取消',
};

// ByteQueue turns WebSocket messages into a byte stream with read(n).
class ByteQueue {
  constructor() { this.bufs = []; this.len = 0; this.waiter = null; this.err = null; }
  push(b) { this.bufs.push(b); this.len += b.length; this.wake(); }
  fail(e) { this.err = e; this.wake(); }
  wake() { if (this.waiter) { const w = this.waiter; this.waiter = null; w(); } }
  async read(n) {
    while (this.len < n) {
      if (this.err) throw this.err;
      await new Promise(r => { this.waiter = r; });
    }
    const out = new Uint8Array(n);
    let o = 0;
    while (o < n) {
      const b = this.bufs[0];
      const take = Math.min(b.length, n - o);
      out.set(b.subarray(0, take), o);
      o += take;
      if (take === b.length) this.bufs.shift(); else this.bufs[0] = b.subarray(take);
    }
    this.len -= n;
    return out;
  }
}

// Session: connect(), then onMessage(type, payload) for every host message.
export class Session {
  constructor(url) {
    this.url = url;
    this.q = new ByteQueue();
    this.sendChain = Promise.resolve();
    this.closed = false;
    this.onMessage = () => {};
    this.onClose = () => {};
    this.onStage = () => {};
  }

  // Opens the gateway and asks it for the host. target: {id, token} or {addr}.
  open(target) {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(this.url);
      ws.binaryType = 'arraybuffer';
      this.ws = ws;
      let ready = false;
      ws.onopen = () => ws.send(JSON.stringify(target));
      ws.onmessage = ev => {
        if (typeof ev.data === 'string') {
          let r;
          try { r = JSON.parse(ev.data); } catch { return; }
          if (r.stage) { this.onStage(r.stage); return; }
          if (r.ok) { ready = true; resolve(r.via || ''); return; }
          reject(new Error(r.err || '网关拒绝了连接'));
          return;
        }
        this.q.push(new Uint8Array(ev.data));
      };
      ws.onerror = () => { if (!ready) reject(new Error('无法连接网关')); };
      ws.onclose = () => {
        const e = new Error('连接已关闭');
        this.q.fail(e);
        if (!ready) reject(e);
        if (!this.closed) { this.closed = true; this.onClose(this.closeReason || ''); }
      };
    });
  }

  // handshake runs the LRD1 password exchange; onWait is called when the
  // host's user has to accept first.
  async handshake(password, viewer, onWait) {
    const cn = crypto.getRandomValues(new Uint8Array(16));
    this.ws.send(concat(enc.encode('LRD1'), cn));
    const sn = await this.q.read(16);
    const master = await deriveMaster(password, cn, sn);
    this.ws.send(await hmac(master, 'mxpyrd-client-auth', cn, sn));
    let status = (await this.q.read(1))[0];
    if (status === 4) {
      const body = enc.encode(JSON.stringify(viewer || {}));
      const len = new Uint8Array(2);
      new DataView(len.buffer).setUint16(0, body.length);
      this.ws.send(concat(len, body, await hmac(master, 'mxpyrd-viewer-info', body)));
      if (onWait) onWait();
      status = (await this.q.read(1))[0];
    }
    if (status !== 0) throw new Error(STATUS_ERR[status] || '协议错误或版本不兼容');
    const proof = await this.q.read(32);
    if (!eq(proof, await hmac(master, 'mxpyrd-server-auth', cn, sn))) {
      throw new Error('被控端身份校验失败');
    }
    const imp = async (label, uses) => subtle().importKey('raw', await hmac(master, label), 'AES-GCM', false, uses);
    this.sendKey = await imp('mxpyrd-c2s', ['encrypt']);
    this.recvKey = await imp('mxpyrd-s2c', ['decrypt']);
    this.sendIV = new Uint8Array(12);
    this.recvIV = new Uint8Array(12);
  }

  // send encrypts one message; order is kept by the promise chain.
  send(type, payload) {
    if (this.closed) return;
    const p = payload || new Uint8Array(0);
    const plain = new Uint8Array(1 + p.length);
    plain[0] = type;
    plain.set(p, 1);
    const iv = this.sendIV.slice();
    incIV(this.sendIV);
    const sealing = subtle().encrypt({ name: 'AES-GCM', iv }, this.sendKey, plain);
    this.sendChain = this.sendChain.then(async () => {
      const sealed = new Uint8Array(await sealing);
      const hdr = new Uint8Array(4);
      new DataView(hdr.buffer).setUint32(0, sealed.length);
      // Not this.closed: close() queues MsgDisconnect and then marks the
      // session closed before the encryption finishes (test5 never sent it,
      // so the host waited for its 30 s timeout).
      if (this.ws.readyState === 1) this.ws.send(concat(hdr, sealed));
    }).catch(() => {});
    this.prepareBye();
  }

  // prepareBye keeps a sealed MsgDisconnect for the next IV ready, so a
  // page being closed (no time for async encryption) can still tell the
  // host at once.
  prepareBye() {
    if (this.byeBusy || !this.sendKey) return;
    this.byeBusy = true;
    setTimeout(() => {
      this.byeBusy = false;
      if (this.closed) return;
      const iv = this.sendIV.slice();
      subtle().encrypt({ name: 'AES-GCM', iv }, this.sendKey, new Uint8Array([Msg.Disconnect])).then(buf => {
        const sealed = new Uint8Array(buf);
        const hdr = new Uint8Array(4);
        new DataView(hdr.buffer).setUint32(0, sealed.length);
        this.bye = { iv, frame: concat(hdr, sealed) };
      }).catch(() => {});
    }, 300);
  }

  // closeNow is for pagehide / beforeunload: everything synchronous.
  closeNow() {
    if (this.closed) return;
    const b = this.bye;
    if (b && this.ws && this.ws.readyState === 1 && b.iv.every((v, i) => v === this.sendIV[i])) {
      try { this.ws.send(b.frame); } catch {}
    }
    this.closed = true;
    try { this.ws.close(); } catch {}
  }

  // run reads messages until the connection ends.
  async run() {
    try {
      for (;;) {
        const hdr = await this.q.read(4);
        const n = new DataView(hdr.buffer).getUint32(0);
        if (n < 17 || n > (16 << 20)) throw new Error('协议错误');
        const sealed = await this.q.read(n);
        let plain;
        try {
          plain = new Uint8Array(await subtle().decrypt({ name: 'AES-GCM', iv: this.recvIV }, this.recvKey, sealed));
        } catch { throw new Error('数据校验失败'); }
        incIV(this.recvIV);
        await this.onMessage(plain[0], plain.subarray(1));
      }
    } catch (e) {
      this.close(e.message);
    }
  }

  close(reason) {
    if (this.closed) return;
    if (this.sendKey && this.ws && this.ws.readyState === 1) {
      this.send(Msg.Disconnect);
    }
    this.closeReason = reason || '';
    const ws = this.ws;
    this.sendChain.then(() => setTimeout(() => ws && ws.close(), 50));
    this.closed = true;
    this.onClose(this.closeReason);
  }
}

// ---- payload helpers ----

export function u16(v) { const b = new Uint8Array(2); new DataView(b.buffer).setUint16(0, v); return b; }
export function u32(v) { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, v >>> 0); return b; }

export function mouse(kind, button, nx, ny, delta) {
  const b = new Uint8Array(8);
  const d = new DataView(b.buffer);
  b[0] = kind; b[1] = button;
  d.setUint16(2, nx); d.setUint16(4, ny); d.setInt16(6, delta || 0);
  return b;
}

export function key(down, ext, vk, scan) {
  const b = new Uint8Array(6);
  const d = new DataView(b.buffer);
  b[0] = down ? 1 : 0; b[1] = ext ? 1 : 0;
  d.setUint16(2, vk); d.setUint16(4, scan);
  return b;
}

export function ping() {
  const b = new Uint8Array(8);
  new DataView(b.buffer).setBigUint64(0, BigInt(Date.now()));
  return b;
}

export function pongRTT(p) {
  if (p.length < 8) return -1;
  return Date.now() - Number(new DataView(p.buffer, p.byteOffset, 8).getBigUint64(0));
}

export function viewerScreen(w, h) {
  const b = new Uint8Array(5);
  b[0] = 1;
  new DataView(b.buffer).setUint16(1, w);
  new DataView(b.buffer).setUint16(3, h);
  return b;
}

export function parseScreenInfo(p) {
  const d = new DataView(p.buffer, p.byteOffset, p.length);
  const info = { width: d.getUint16(0), height: d.getUint16(2), monitors: [] };
  const n = p[4];
  for (let i = 0, o = 5; i < n && o + 13 <= p.length; i++, o += 13) {
    info.monitors.push({ x: d.getInt32(o), y: d.getInt32(o + 4), width: d.getUint16(o + 8), height: d.getUint16(o + 10), primary: p[o + 12] !== 0 });
  }
  return info;
}

export function parseVideo(p) {
  const d = new DataView(p.buffer, p.byteOffset, p.length);
  return { codec: p[0], key: (p[1] & 1) !== 0, width: d.getUint16(2), height: d.getUint16(4), data: p.subarray(6) };
}

export function parseFrame(p) {
  const d = new DataView(p.buffer, p.byteOffset, p.length);
  const f = { mode: p[0], width: d.getUint16(1), height: d.getUint16(3), tiles: [] };
  if (f.mode === 1) { f.jpeg = p.subarray(5); return f; }
  const n = d.getUint16(5);
  let o = 7;
  for (let i = 0; i < n && o + 12 <= p.length; i++) {
    const t = { x: d.getUint16(o), y: d.getUint16(o + 2), w: d.getUint16(o + 4), h: d.getUint16(o + 6) };
    const len = d.getUint32(o + 8);
    o += 12;
    t.jpeg = p.subarray(o, o + len);
    o += len;
    f.tiles.push(t);
  }
  return f;
}

export function parseCursor(p) {
  const d = new DataView(p.buffer, p.byteOffset, p.length);
  return { nx: d.getUint16(0), ny: d.getUint16(2), shape: p[4] };
}

export function parseCodecInfo(p) {
  return { codec: p[0], hw: (p[1] & 1) !== 0, name: dec.decode(p.subarray(2)) };
}

export function text(p) { return dec.decode(p); }
export function utf8(s) { return enc.encode(s); }

// avcCodecString reads profile/level from the SPS in an Annex-B access unit.
export function avcCodecString(data) {
  for (let i = 0; i + 4 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && (data[i + 2] === 1 || (data[i + 2] === 0 && data[i + 3] === 1))) {
      const s = data[i + 2] === 1 ? i + 3 : i + 4;
      if ((data[s] & 0x1f) === 7 && s + 3 < data.length) {
        const h = x => x.toString(16).padStart(2, '0');
        return 'avc1.' + h(data[s + 1]) + h(data[s + 2]) + h(data[s + 3]);
      }
    }
  }
  return 'avc1.640033';
}

// MsgStreamSettings (0x28): max width u16, JPEG quality, fps, 0, max kbps u16.
export const PRESETS = [
  { maxWidth: 1280, quality: 60 },
  { maxWidth: 2560, quality: 80 },
  { maxWidth: 0, quality: 95 },
];
export function streamSettings(level, fps, kbps) {
  const p = PRESETS[level] || PRESETS[1];
  const b = new Uint8Array(7);
  const v = new DataView(b.buffer);
  v.setUint16(0, p.maxWidth);
  b[2] = p.quality;
  b[3] = Math.max(1, Math.min(255, fps | 0));
  v.setUint16(5, Math.max(0, Math.min(65535, kbps | 0)));
  return b;
}
