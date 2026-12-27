// SPDX-License-Identifier: AGPL-3.0-or-later
//
// WP20b: L3 over `GET /mxpyrd` (mxpyrd native frames carried by one WebSocket).
//
// This is the pure-protocol companion of `l3-mxpyrd-cdp.mjs` (no browser): a Node
// TCP host (the mxpyrd "被控端", raw 9585/TCP) and a Node WebSocket viewer (the
// browser side, `GET /mxpyrd`) pair through the server's shared room table and
// relay bytes both ways, exercising exactly the framing `apps/web-v7/app.js`
// implements:
//
//   1. token  = `POST /api/relay-token` (a locally minted 32-byte hex token works
//               too; mxpyrd only mixes it into the room key);
//   2. key    = sha256("mxpyrd-room-v1\0sglink\0" + token), lowercase hex (64);
//   3. host   = TCP `register{key,id,ver:2}` → `registered` → `incoming{sid}`
//               → new TCP `accept{key,sid,ver:2}` → `relay` → `relay-ack`;
//   4. viewer = WS `connect{key,mode:"relay",ver:2}` → `paired` → `relay`
//               → `relay-ack` → raw pipe;
//   5. pipe   = `tag(1) || u32 BE length || payload` (0x01 text / 0x02 bytes).
//
// Usage:
//   cargo build -p sglink-server
//   node apps/web-v7/tests/l3-mxpyrd-wire.mjs
//
// Env overrides: SERVER, SERVER_BIN, AUTO_SERVER=0, RESULT_FILE.

import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '../../..');
const SERVER = process.env.SERVER || '127.0.0.1:19585';
const SERVER_BIN = process.env.SERVER_BIN || path.join(REPO, 'target/debug/sglink-server');
const RESULT_FILE = process.env.RESULT_FILE || '/tmp/sglink-web-mxpyrd-wire.json';
const AUTO_SERVER = process.env.AUTO_SERVER !== '0';
const HOST_ID = 'WIREHOST1';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const checks = [];
function check(name, ok, detail) {
  checks.push({ name, ok: Boolean(ok), detail: detail === undefined ? '' : String(detail) });
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail !== undefined ? ' — ' + detail : ''}`);
}

// ---- mxpyrd frames --------------------------------------------------------
const MAX_CONTROL_FRAME = 64 << 10;
const MAX_MESSAGE = 16 * 1024 * 1024;

function encodeControl(frame) {
  const body = Buffer.from(JSON.stringify(frame), 'utf8');
  if (body.length > MAX_CONTROL_FRAME) throw new Error('control frame too large');
  const out = Buffer.alloc(4 + body.length);
  out.writeUInt32BE(body.length, 0);
  body.copy(out, 4);
  return out;
}
function encodeMessage(tag, payload) {
  if (payload.length > MAX_MESSAGE) throw new Error('message too large');
  const out = Buffer.alloc(5 + payload.length);
  out[0] = tag;
  out.writeUInt32BE(payload.length, 1);
  payload.copy(out, 5);
  return out;
}
function roomKey(token) {
  const digest = crypto
    .createHash('sha256')
    .update(Buffer.from('mxpyrd-room-v1\0sglink\0', 'utf8'))
    .update(Buffer.from(token, 'utf8'))
    .digest();
  return digest.toString('hex');
}

/** Byte-stream reassembler: `u32 BE length || JSON` (control) or `tag||len||payload`. */
function makeReader() {
  return { buf: Buffer.alloc(0) };
}

function takeControl(reader) {
  if (reader.buf.length < 4) return null;
  const length = reader.buf.readUInt32BE(0);
  if (length > MAX_CONTROL_FRAME) throw new Error(`control frame too large: ${length}`);
  if (reader.buf.length < 4 + length) return null;
  const body = reader.buf.subarray(4, 4 + length);
  reader.buf = reader.buf.subarray(4 + length);
  return JSON.parse(body.toString('utf8'));
}

function takeMessage(reader) {
  if (reader.buf.length < 5) return null;
  const tag = reader.buf[0];
  const length = reader.buf.readUInt32BE(1);
  if (length > MAX_MESSAGE) throw new Error(`message too large: ${length}`);
  if (reader.buf.length < 5 + length) return null;
  const payload = Buffer.from(reader.buf.subarray(5, 5 + length));
  reader.buf = reader.buf.subarray(5 + length);
  return { tag, payload };
}

function pushBytes(reader, chunk) {
  reader.buf = Buffer.concat([reader.buf, chunk]);
}

// ---- sglink-server -------------------------------------------------------
const server = { child: null, lines: [], exit: null };

async function serverHealthy() {
  try {
    const response = await fetch(`http://${SERVER}/health`, { signal: AbortSignal.timeout(800) });
    return response.ok;
  } catch {
    return false;
  }
}

async function ensureServer() {
  if (await serverHealthy()) return 'already-running';
  if (!AUTO_SERVER) throw new Error(`sglink-server not healthy on http://${SERVER}/health`);
  const child = spawn(
    SERVER_BIN,
    [
      '--role',
      'signal',
      '--bind-signal',
      SERVER,
      '--bind-relay-tcp',
      'same',
      '--legacy-relay',
      'on',
      '--db',
      ':memory:',
    ],
    { cwd: REPO, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  server.child = child;
  const collect = (stream, prefix) => {
    let buf = '';
    stream.setEncoding('utf8');
    stream.on('data', (chunk) => {
      buf += chunk;
      let index;
      while ((index = buf.indexOf('\n')) >= 0) {
        server.lines.push(prefix + buf.slice(0, index).replace(/\r$/, ''));
        buf = buf.slice(index + 1);
      }
    });
  };
  collect(child.stdout, '');
  collect(child.stderr, '[stderr] ');
  child.on('exit', (code, signal) => {
    server.exit = { code, signal };
  });
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (await serverHealthy()) return 'started';
    if (server.exit) {
      throw new Error(`sglink-server exited early: ${JSON.stringify(server.exit)}`);
    }
    await sleep(100);
  }
  throw new Error('sglink-server did not become healthy');
}

async function stopServer() {
  const child = server.child;
  if (!child || server.exit) return;
  child.kill('SIGTERM');
  await sleep(300);
  if (!server.exit) child.kill('SIGKILL');
}

// ---- TCP host (mxpyrd 被控端, raw 9585/TCP) ------------------------------
function tcpConnect() {
  const socket = net.connect(Number(SERVER.split(':')[1]), SERVER.split(':')[0]);
  const reader = makeReader();
  const controlQueue = [];
  const messageQueue = [];
  let pairedRelay = false;
  const waiters = [];
  const notify = () => {
    while (waiters.length) {
      const waiter = waiters.shift();
      if (waiter.kind === 'control' && controlQueue.length) {
        waiter.resolve(controlQueue.shift());
        continue;
      }
      if (waiter.kind === 'message' && messageQueue.length) {
        waiter.resolve(messageQueue.shift());
        continue;
      }
      waiters.unshift(waiter);
      return;
    }
  };
  socket.on('data', (chunk) => {
    pushBytes(reader, chunk);
    for (;;) {
      if (pairedRelay) {
        const message = takeMessage(reader);
        if (!message) break;
        messageQueue.push(message);
      } else {
        const frame = takeControl(reader);
        if (!frame) break;
        if (process.env.WIRE_DEBUG) console.error('[tcp-frame]', JSON.stringify(frame));
        controlQueue.push(frame);
      }
    }
    notify();
  });
  const next = (kind, timeoutMs, label) =>
    new Promise((resolve, reject) => {
      const existing = kind === 'control' ? controlQueue : messageQueue;
      if (existing.length) {
        resolve(existing.shift());
        return;
      }
      const waiter = { kind, resolve, reject, timer: null };
      waiter.timer = setTimeout(() => {
        const index = waiters.indexOf(waiter);
        if (index >= 0) waiters.splice(index, 1);
        reject(new Error(`timeout waiting for ${label}`));
      }, timeoutMs);
      waiters.push(waiter);
    });
  return {
    socket,
    send(frame) {
      socket.write(encodeControl(frame));
    },
    sendMessage(tag, payload) {
      socket.write(encodeMessage(tag, payload));
    },
    nextControl: (timeoutMs, label) => next('control', timeoutMs, label),
    nextMessage: (timeoutMs, label) => next('message', timeoutMs, label),
    /** Switch the reader to `tag || u32 len || payload` (after relay-ack). */
    enterRelayMode() {
      pairedRelay = true;
    },
    close() {
      try {
        socket.destroy();
      } catch {
        // ignore
      }
    },
  };
}

// ---- main ---------------------------------------------------------------
let exitCode = 0;
const result = { checks, key: '', tokenSource: '', hostBytes: null, viewerBytes: null };

try {
  result.serverMode = await ensureServer();
  console.log(`sglink-server: ${result.serverMode} (http://${SERVER}/health)`);

  // 1. Token from the legacy endpoint (the same one the page prefers).
  const tokenResponse = await fetch(`http://${SERVER}/api/relay-token`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ device_id: 'WIREVIEW1' }),
  });
  const tokenPayload = await tokenResponse.json().catch(() => null);
  const token = tokenPayload && tokenPayload.token ? String(tokenPayload.token) : '';
  result.tokenSource = 'server';
  check('POST /api/relay-token returns a token', tokenResponse.ok && token.length >= 32, token.length);

  // 2. Room key.
  const key = roomKey(token);
  result.key = key;
  check(
    'room key is sha256("mxpyrd-room-v1\\0sglink\\0"+token) hex',
    /^[0-9a-f]{64}$/.test(key),
    key,
  );

  // 3. Host registers over raw TCP.
  const hostControl = tcpConnect();
  await new Promise((resolve, reject) => {
    hostControl.socket.once('connect', resolve);
    hostControl.socket.once('error', reject);
  });
  hostControl.send({ t: 'register', key, id: HOST_ID, ver: 2 });
  const registered = await hostControl.nextControl(5000, 'registered');
  check('TCP host got `registered`', registered.t === 'registered', JSON.stringify(registered));

  // 4. Viewer over `GET /mxpyrd`.
  const viewer = new WebSocket(`ws://${SERVER}/mxpyrd`);
  viewer.binaryType = 'arraybuffer';
  const viewerReader = makeReader();
  const viewerControl = [];
  const viewerMessages = [];
  let viewerRelay = false;
  let viewerError = null;
  const viewerWaiters = [];
  const viewerNotify = () => {
    while (viewerWaiters.length) {
      const waiter = viewerWaiters.shift();
      if (waiter.kind === 'control' && viewerControl.length) {
        waiter.resolve(viewerControl.shift());
        continue;
      }
      if (waiter.kind === 'message' && viewerMessages.length) {
        waiter.resolve(viewerMessages.shift());
        continue;
      }
      viewerWaiters.unshift(waiter);
      return;
    }
  };
  viewer.addEventListener('message', (event) => {
    const chunk = Buffer.from(event.data);
    pushBytes(viewerReader, chunk);
    for (;;) {
      if (viewerRelay) {
        const message = takeMessage(viewerReader);
        if (!message) break;
        viewerMessages.push(message);
      } else {
        const frame = takeControl(viewerReader);
        if (!frame) break;
        if (process.env.WIRE_DEBUG) console.error('[viewer-frame]', JSON.stringify(frame));
        if (frame.t === 'error') viewerError = frame;
        viewerControl.push(frame);
      }
    }
    viewerNotify();
  });
  const viewerNext = (kind, timeoutMs, label) =>
    new Promise((resolve, reject) => {
      const existing = kind === 'control' ? viewerControl : viewerMessages;
      if (existing.length) {
        resolve(existing.shift());
        return;
      }
      const waiter = { kind, resolve, reject, timer: null };
      waiter.timer = setTimeout(() => {
        const index = viewerWaiters.indexOf(waiter);
        if (index >= 0) viewerWaiters.splice(index, 1);
        reject(new Error(`timeout waiting for ${label}`));
      }, timeoutMs);
      viewerWaiters.push(waiter);
    });
  await new Promise((resolve, reject) => {
    viewer.addEventListener('open', resolve, { once: true });
    viewer.addEventListener('error', () => reject(new Error('viewer WS error')), { once: true });
  });
  viewer.send(encodeControl({ t: 'connect', key, mode: 'relay', ver: 2 }));

  // 5. Host: incoming → accept on a new TCP connection.
  const incoming = await hostControl.nextControl(10000, 'incoming');
  check(
    'TCP host got `incoming` with a sid',
    incoming.t === 'incoming' && typeof incoming.sid === 'string' && incoming.sid.length > 0,
    JSON.stringify(incoming),
  );
  const hostSession = tcpConnect();
  await new Promise((resolve, reject) => {
    hostSession.socket.once('connect', resolve);
    hostSession.socket.once('error', reject);
  });
  hostSession.send({ t: 'accept', key, sid: incoming.sid, ver: 2 });

  // 6. Viewer: paired → relay (the host answers `paired` and then waits for
  // `relay`, so the viewer must send it before the host blocks on it).
  const paired = await viewerNext('control', 10000, 'paired');
  check('viewer got `paired`', paired.t === 'paired', JSON.stringify(paired));
  viewer.send(encodeControl({ t: 'relay' }));

  const hostPaired = await hostSession.nextControl(10000, 'paired');
  check('TCP host got `paired` after accept', hostPaired.t === 'paired', JSON.stringify(hostPaired));
  const hostRelay = await hostSession.nextControl(10000, 'relay');
  check('TCP host got `relay` from the viewer', hostRelay.t === 'relay', JSON.stringify(hostRelay));
  hostSession.send({ t: 'relay-ack' });
  hostSession.enterRelayMode();

  const viewerAck = await viewerNext('control', 10000, 'relay-ack');
  check('viewer got `relay-ack` and switched to the byte pipe', viewerAck.t === 'relay-ack', JSON.stringify(viewerAck));
  viewerRelay = true;

  // 7. Viewer → host: `0x02 || u32 len || payload`.
  const payload = Buffer.from([0xde, 0xad, 0xbe, 0xef, 0x00, 0x01, 0x02, 0x03]);
  viewer.send(encodeMessage(0x02, payload));
  const fromViewer = await hostSession.nextMessage(10000, 'host bytes');
  check(
    'host received the viewer bytes with `0x02 || u32 len` framing',
    fromViewer.tag === 0x02 && fromViewer.payload.equals(payload),
    `tag=${fromViewer.tag} payload=${fromViewer.payload.toString('hex')}`,
  );
  result.hostBytes = fromViewer.payload.toString('hex');

  // 8. Host → viewer: one text message and one binary message.
  hostSession.sendMessage(0x01, Buffer.from('hello from host', 'utf8'));
  hostSession.sendMessage(0x02, Buffer.from('pong-from-host', 'utf8'));
  const textMessage = await viewerNext('message', 10000, 'viewer text');
  const binaryMessage = await viewerNext('message', 10000, 'viewer bytes');
  result.viewerBytes = binaryMessage.payload.toString('hex');
  check(
    'viewer received the host text message (`0x01 || u32 len`)',
    textMessage.tag === 0x01 && textMessage.payload.toString('utf8') === 'hello from host',
    `tag=${textMessage.tag} text=${textMessage.payload.toString('utf8')}`,
  );
  check(
    'viewer received the host binary message (`0x02 || u32 len`)',
    binaryMessage.tag === 0x02 && binaryMessage.payload.toString('utf8') === 'pong-from-host',
    `tag=${binaryMessage.tag} payload=${binaryMessage.payload.toString('hex')}`,
  );

  // 9. The session counts toward the relay load (`status.n`) via a raw `status` frame.
  const statusSocket = tcpConnect();
  await new Promise((resolve, reject) => {
    statusSocket.socket.once('connect', resolve);
    statusSocket.socket.once('error', reject);
  });
  statusSocket.send({ t: 'status' });
  const status = await statusSocket.nextControl(5000, 'status');
  check(
    'the /mxpyrd session is counted in `status.n`',
    status.t === 'status' && Number(status.n) >= 1 && Number(status.ver) === 2,
    JSON.stringify(status),
  );
  statusSocket.close();

  check('no mxpyrd error frame reached the viewer', viewerError === null, JSON.stringify(viewerError));

  hostSession.close();
  hostControl.close();
  viewer.close();
  await sleep(150);
} catch (error) {
  exitCode = 1;
  console.error('ERROR', error && error.stack ? error.stack : error);
  result.error = String((error && error.message) || error);
} finally {
  const failed = checks.filter((entry) => !entry.ok).length;
  result.passed = checks.length - failed;
  result.failed = failed;
  fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 2));
  console.log(`\n${result.passed}/${checks.length} checks passed (result: ${RESULT_FILE})`);
  await stopServer();
  process.exit(failed === 0 && exitCode === 0 ? 0 : 1);
}
