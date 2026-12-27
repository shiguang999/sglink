// SPDX-License-Identifier: AGPL-3.0-or-later
//
// WP20b end-to-end: real `apps/web-v7` page (headless Chrome, CDP) ↔ Node mxpyrd
// host over raw 9585/TCP, with L3 carried by `GET /mxpyrd` WebSocket.
//
// What it does:
//   * starts `sglink-server` (19585/19588/19589, :memory:) if 19585 /health is
//     not already up;
//   * opens `/app?server=127.0.0.1:19585&l3=1&l3proto=mxpyrd` (skip L2, pin the
//     mxpyrd carrier);
//   * runs a Node "被控端": registers `RUSTHOST1` on `/ws` (so the page's lookup
//     preflight passes), waits for the page's `relay_token` signal, then does
//     the mxpyrd host handshake over raw TCP (`register` → `incoming` → new TCP
//     `accept` → `paired` → `relay` → `relay-ack` → `tag||u32 len||payload`);
//   * asserts the page paired over `/mxpyrd` (logs, panel facts, no legacy
//     `/relay` line, no fallback), and that bytes flow both ways:
//       host → page   `0x02 || len || 12 bytes`  → page log `收到 · 二进制`
//       page → host   「发送二进制示例」          → `0x02 || len || 00..07`
//       page → host   text message               → `0x01 || len || UTF-8`
//       page → host   「发送 InputEvent::Text」   → `0x02 || len || LinkMessage`
//   * asserts 0 uncaught exceptions / console.error / Log error / failed network.
//
// Prerequisites:
//   1. `cargo build -p sglink-server`
//   2. `node apps/web-v7/tests/l3-mxpyrd-cdp.mjs`
//
// Env overrides: CDP_PORT, RESULT_FILE, CHROME, SERVER_BIN, CHROME_PROFILE,
// PAGE_ORIGIN, SERVER, WEB_ID, RUST_ID, AUTO_SERVER=0, SHOT_DIR.

import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '../../..');
const CHROME =
  process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const SERVER = process.env.SERVER || '127.0.0.1:19585';
const PAGE_ORIGIN = process.env.PAGE_ORIGIN || 'http://127.0.0.1:19589';
const SERVER_BIN = process.env.SERVER_BIN || path.join(REPO, 'target/debug/sglink-server');
const CDP_PORT = process.env.CDP_PORT || '9364';
const CHROME_PROFILE = process.env.CHROME_PROFILE || '/tmp/sglink-web-mxpyrd-chrome';
const RESULT_FILE = process.env.RESULT_FILE || '/tmp/sglink-web-mxpyrd-result.json';
const SHOT_DIR = process.env.SHOT_DIR || path.join(REPO, 'apps/web-v7/screenshots');
const WEB_ID = process.env.WEB_ID || 'CTRLWEB01';
const RUST_ID = process.env.RUST_ID || 'RUSTHOST1';
const AUTO_SERVER = process.env.AUTO_SERVER !== '0';
// `LEGACY_RELAY=off` + `SKIP_FALLBACK=1` exercises the local-token path
// (`POST /api/relay-token` → 410, mxpyrd mints 32 random bytes itself).
const LEGACY_RELAY = process.env.LEGACY_RELAY || 'on';
const SKIP_FALLBACK = process.env.SKIP_FALLBACK === '1' || LEGACY_RELAY === 'off';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const log = (...args) => console.log(...args);
const checks = [];
function check(name, ok, detail) {
  checks.push({ name, ok: Boolean(ok), detail: detail === undefined ? '' : String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail !== undefined ? ' — ' + detail : ''}`);
}

const result = {
  checks,
  console: [],
  errors: [],
  logEntries: [],
  network: [],
  screenshots: [],
  hostFrames: [],
  hostMessages: [],
  signal: null,
};
let chrome = null;
let ws = null;
let hostWs = null;
let hostTcp = null;
let hostSession = null;
let legacyHost = null;
let legacyOnly = false;
let serverChild = null;
let serverExit = null;

// ---- sglink-server --------------------------------------------------------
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
  serverChild = spawn(
    SERVER_BIN,
    [
      '--role', 'all',
      '--bind-signal', SERVER,
      '--bind-admin', '127.0.0.1:19588',
      '--bind-web', '127.0.0.1:19589',
      '--legacy-relay', LEGACY_RELAY,
      '--db', ':memory:',
    ],
    { cwd: REPO, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  serverChild.on('exit', (code, signal) => {
    serverExit = { code, signal };
  });
  serverChild.stdout.resume();
  serverChild.stderr.resume();
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (await serverHealthy()) return 'started';
    if (serverExit) throw new Error(`sglink-server exited early: ${JSON.stringify(serverExit)}`);
    await sleep(100);
  }
  throw new Error('sglink-server did not become healthy');
}
async function stopServer() {
  if (!serverChild || serverExit) return;
  serverChild.kill('SIGTERM');
  await sleep(300);
  if (!serverExit) serverChild.kill('SIGKILL');
}

// ---- mxpyrd framing -------------------------------------------------------
function encodeControl(frame) {
  const body = Buffer.from(JSON.stringify(frame), 'utf8');
  const out = Buffer.alloc(4 + body.length);
  out.writeUInt32BE(body.length, 0);
  body.copy(out, 4);
  return out;
}
function encodeMessage(tag, payload) {
  const out = Buffer.alloc(5 + payload.length);
  out[0] = tag;
  out.writeUInt32BE(payload.length, 1);
  payload.copy(out, 5);
  return out;
}
function roomKey(token) {
  return crypto
    .createHash('sha256')
    .update(Buffer.from('mxpyrd-room-v1\0sglink\0', 'utf8'))
    .update(Buffer.from(token, 'utf8'))
    .digest('hex');
}

function tcpClient(label) {
  const [host, port] = SERVER.split(':');
  const socket = net.connect(Number(port), host);
  const state = {
    label,
    socket,
    buf: Buffer.alloc(0),
    relay: false,
    controls: [],
    messages: [],
    waiters: [],
  };
  state.notify = () => {
    while (state.waiters.length) {
      const waiter = state.waiters.shift();
      const pool = waiter.kind === 'control' ? state.controls : state.messages;
      if (pool.length) {
        waiter.resolve(pool.shift());
        continue;
      }
      state.waiters.unshift(waiter);
      return;
    }
  };
  socket.on('data', (chunk) => {
    state.buf = Buffer.concat([state.buf, chunk]);
    for (;;) {
      if (state.relay) {
        if (state.buf.length < 5) break;
        const tag = state.buf[0];
        const length = state.buf.readUInt32BE(1);
        if (state.buf.length < 5 + length) break;
        const payload = Buffer.from(state.buf.subarray(5, 5 + length));
        state.buf = state.buf.subarray(5 + length);
        result.hostMessages.push({ from: label, tag, length, hex: payload.toString('hex'), text: tag === 1 ? payload.toString('utf8') : undefined });
        state.messages.push({ tag, payload });
      } else {
        if (state.buf.length < 4) break;
        const length = state.buf.readUInt32BE(0);
        if (state.buf.length < 4 + length) break;
        const frame = JSON.parse(state.buf.subarray(4, 4 + length).toString('utf8'));
        state.buf = state.buf.subarray(4 + length);
        result.hostFrames.push({ from: label, ...frame });
        state.controls.push(frame);
      }
    }
    state.notify();
  });
  state.next = (kind, timeoutMs, what) =>
    new Promise((resolve, reject) => {
      const pool = kind === 'control' ? state.controls : state.messages;
      if (pool.length) {
        resolve(pool.shift());
        return;
      }
      const waiter = { kind, resolve, reject, timer: null };
      waiter.timer = setTimeout(() => {
        const index = state.waiters.indexOf(waiter);
        if (index >= 0) state.waiters.splice(index, 1);
        reject(new Error(`host timeout waiting for ${what}`));
      }, timeoutMs);
      state.waiters.push(waiter);
    });
  state.nextControl = (timeoutMs, what) => state.next('control', timeoutMs, what);
  state.nextMessage = (timeoutMs, what) => state.next('message', timeoutMs, what);
  state.sendControl = (frame) => socket.write(encodeControl(frame));
  state.sendMessage = (tag, payload) => socket.write(encodeMessage(tag, payload));
  state.close = () => {
    try {
      socket.destroy();
    } catch {
      // ignore
    }
  };
  return state;
}

const hostState = { token: '', key: '', stage: 'idle' };

/** Node 被控端: registers on `/ws`, waits for the page's `relay_token`, then
 *  performs the mxpyrd host handshake over raw TCP. */
async function startHost() {
  hostWs = new WebSocket(`ws://${SERVER}/ws`);
  await new Promise((resolve, reject) => {
    hostWs.addEventListener('open', resolve, { once: true });
    hostWs.addEventListener('error', () => reject(new Error('host signalling WS error')), {
      once: true,
    });
  });
  hostWs.addEventListener('message', (event) => {
    let message;
    try {
      message = JSON.parse(String(event.data));
    } catch {
      return;
    }
    if (message.type !== 'signal') return;
    const data = message.data || {};
    if (data.type !== 'relay_token') return;
    result.signal = { from: message.from, type: data.type, tokenLength: String(data.token || '').length, relay_path: data.relay_path || null, device_id: data.device_id || null };
    if (legacyOnly) {
      // Scenario B: behave like an old host that only knows `/relay`.
      hostState.stage = 'legacy-relay';
      void joinLegacyRelay(String(data.token || '')).catch((error) => {
        hostState.error = String(error && error.stack ? error.stack : error);
        result.hostError = hostState.error;
      });
      return;
    }
    if (hostState.stage !== 'idle') return;
    hostState.stage = 'handshake';
    void runHostHandshake(String(data.token || '')).catch((error) => {
      hostState.error = String(error && error.stack ? error.stack : error);
      result.hostError = hostState.error;
    });
  });
  hostWs.send(JSON.stringify({ type: 'register', device_id: RUST_ID }));
  await sleep(150);
}

async function runHostHandshake(token) {
  hostState.token = token;
  hostState.key = roomKey(token);
  hostTcp = tcpClient('control');
  await new Promise((resolve, reject) => {
    hostTcp.socket.once('connect', resolve);
    hostTcp.socket.once('error', reject);
  });
  hostTcp.sendControl({ t: 'register', key: hostState.key, id: RUST_ID, ver: 2 });
  const registered = await hostTcp.nextControl(8000, 'registered');
  if (registered.t !== 'registered') throw new Error(`host register failed: ${JSON.stringify(registered)}`);
  const incoming = await hostTcp.nextControl(20000, 'incoming');
  if (incoming.t !== 'incoming') throw new Error(`host expected incoming: ${JSON.stringify(incoming)}`);
  hostSession = tcpClient('session');
  await new Promise((resolve, reject) => {
    hostSession.socket.once('connect', resolve);
    hostSession.socket.once('error', reject);
  });
  hostSession.sendControl({ t: 'accept', key: hostState.key, sid: incoming.sid, ver: 2 });
  const paired = await hostSession.nextControl(8000, 'paired');
  if (paired.t !== 'paired') throw new Error(`host accept expected paired: ${JSON.stringify(paired)}`);
  const relay = await hostSession.nextControl(8000, 'relay');
  if (relay.t !== 'relay') throw new Error(`host expected relay: ${JSON.stringify(relay)}`);
  hostSession.sendControl({ t: 'relay-ack' });
  hostSession.relay = true;
  hostState.stage = 'relay';
  log('host: mxpyrd relay-ack sent; byte pipe is up');
}

/** Legacy `/relay?token=` peer (one WS message = one `tag || payload` frame). */
async function joinLegacyRelay(token) {
  legacyHost = new WebSocket(`ws://${SERVER}/relay?token=${encodeURIComponent(token)}`);
  legacyHost.binaryType = 'arraybuffer';
  await new Promise((resolve, reject) => {
    legacyHost.addEventListener('open', resolve, { once: true });
    legacyHost.addEventListener('error', () => reject(new Error('legacy /relay host WS error')), {
      once: true,
    });
  });
  hostState.stage = 'legacy-relay';
  log('host: joined the legacy /relay WebSocket with the same token');
}

async function waitHostMessage(predicate, timeoutMs, label) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (hostState.error) throw new Error('host error: ' + hostState.error);
    const found = result.hostMessages.find(predicate);
    if (found) return found;
    await sleep(60);
  }
  throw new Error(
    `timeout waiting for host message (${label}); got ${JSON.stringify(result.hostMessages)}`,
  );
}

// ---- headless Chrome + CDP ------------------------------------------------
fs.rmSync(CHROME_PROFILE, { recursive: true, force: true });
chrome = spawn(
  CHROME,
  [
    '--headless=new',
    `--remote-debugging-port=${CDP_PORT}`,
    `--user-data-dir=${CHROME_PROFILE}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-networking',
    '--disable-features=WebRtcHideLocalIpsWithMdns',
    '--allow-loopback-in-peer-connection',
    '--window-size=1440,1400',
    '--force-device-scale-factor=1',
    `${PAGE_ORIGIN}/app?server=${SERVER}&l3=1&l3proto=mxpyrd`,
  ],
  { stdio: 'ignore' },
);

let pageTarget = null;
for (let attempt = 0; attempt < 200; attempt += 1) {
  try {
    const targets = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
    pageTarget = targets.find((t) => t.type === 'page' && t.url.includes('127.0.0.1:19589'));
    if (pageTarget) break;
  } catch {
    // Chrome not up yet
  }
  await sleep(100);
}
if (!pageTarget) {
  console.error('no page target on CDP port', CDP_PORT);
  process.exit(1);
}

ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
let seq = 0;
const pending = new Map();
const events = [];
ws.addEventListener('message', (event) => {
  const msg = JSON.parse(event.data);
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(`${msg.error.code}: ${msg.error.message}`));
    else resolve(msg.result || {});
  } else if (msg.method) {
    events.push(msg);
  }
});
await new Promise((resolve, reject) => {
  ws.addEventListener('open', resolve, { once: true });
  ws.addEventListener('error', () => reject(new Error('CDP websocket error')), { once: true });
});
const send = (method, params = {}) =>
  new Promise((resolve, reject) => {
    const id = ++seq;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
const evaluate = async (expression) => {
  const res = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (res.exceptionDetails) throw new Error('page evaluate exception: ' + JSON.stringify(res.exceptionDetails));
  return res.result ? res.result.value : undefined;
};
async function waitFor(expression, timeoutMs = 15000, label = expression) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeoutMs) {
    try {
      last = await evaluate(expression);
      if (last) return last;
    } catch (error) {
      last = `error: ${error.message}`;
    }
    await sleep(120);
  }
  throw new Error(`timeout waiting for ${label}; last=${JSON.stringify(last)}`);
}
async function setInput(id, value) {
  return evaluate(
    `(() => { const el = document.getElementById(${JSON.stringify(id)}); el.focus(); el.value = ${JSON.stringify(value)}; el.dispatchEvent(new Event('input', { bubbles: true })); return el.value; })()`,
  );
}
async function click(id) {
  return evaluate(
    `(() => { const el = document.getElementById(${JSON.stringify(id)}); if (!el) return 'missing'; if (el.disabled) return 'disabled'; el.click(); return 'clicked'; })()`,
  );
}
const pageText = (id) => evaluate(`document.getElementById(${JSON.stringify(id)}).textContent`);
const pageLog = () => evaluate(`document.getElementById('message-log').innerText`);

const SCRIPT_START = Date.now();
let exitCode = 0;

try {
  fs.mkdirSync(SHOT_DIR, { recursive: true });
  result.serverMode = await ensureServer();
  log(`sglink-server: ${result.serverMode} (http://${SERVER}/health)`);
  await startHost();
  log(`host: registered ${RUST_ID} on /ws; waiting for relay_token…`);

  await send('Runtime.enable');
  await send('Log.enable');
  await send('Page.enable');
  await send('Network.enable');
  await send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height: 1400,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await waitFor(`document.readyState === 'complete'`, 15000, 'page ready');
  await waitFor(
    `document.getElementById('identity-status').textContent.includes('已上线')`,
    20000,
    'initial WS registration',
  );

  let pageId = await evaluate(`document.getElementById('device-id').value`);
  if (pageId !== WEB_ID) {
    await setInput('device-id', WEB_ID);
    await click('btn-apply-id');
    await waitFor(
      `document.getElementById('identity-status').textContent.includes('已上线') && document.getElementById('identity-status').textContent.includes(${JSON.stringify(WEB_ID)})`,
      20000,
      'custom device id registered',
    );
    pageId = WEB_ID;
  }
  check('browser device id is ' + WEB_ID, pageId === WEB_ID, pageId);

  const startLog = await pageLog();
  check(
    'load log announces the pinned mxpyrd carrier and the forced L3 path',
    startLog.includes('L3 中继（mxpyrd/WS）') &&
      startLog.includes('已强制走 L3') &&
      startLog.includes('/mxpyrd'),
    (startLog.match(/SgLink Web 客户端已加载[^\n]*/) || [''])[0],
  );

  await setInput('peer-id', RUST_ID);
  const clicked = await click('btn-connect');
  check('clicked 「连接」', clicked === 'clicked', clicked);
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'connected'`,
    30000,
    'page connected over /mxpyrd',
  );
  log('connected: page ↔ Node mxpyrd host over GET /mxpyrd');
  await waitFor(`document.getElementById('pill-dc-text').textContent.includes('已连接')`, 5000, 'transport pill');

  check(
    'host received the relay_token signal (type=relay_token, token present)',
    result.signal && result.signal.type === 'relay_token' && result.signal.tokenLength >= 32,
    JSON.stringify(result.signal),
  );
  check(
    'host completed the mxpyrd handshake (register → incoming → accept → paired → relay → relay-ack)',
    hostState.stage === 'relay',
    `stage=${hostState.stage}`,
  );
  check(
    'host frames: registered, incoming, paired, relay',
    ['registered', 'incoming', 'paired', 'relay'].every((t) => result.hostFrames.some((f) => f.t === t)),
    result.hostFrames.map((f) => f.t).join(','),
  );

  const connLog = await pageLog();
  if (LEGACY_RELAY === 'off') {
    check(
      'legacy-relay off: the page minted a local 32-byte hex token (POST /api/relay-token → 410)',
      result.signal.tokenLength === 64 &&
        /^[0-9a-f]{64}$/.test(hostState.token) &&
        connLog.includes('本地生成 32 字节随机 token'),
      `tokenLength=${result.signal.tokenLength}`,
    );
  }
  check(
    'page log: mxpyrd room key derived from the token',
    /mxpyrd 房间键 [0-9a-f]{12}…/.test(connLog) && /sha256\("mxpyrd-room-v1/.test(connLog),
  );
  check(
    'page log: paired → relay-ack → L3 中继（mxpyrd/WS） connected',
    connLog.includes('mxpyrd 已配对（paired') &&
      connLog.includes('mxpyrd relay-ack 已收到') &&
      connLog.includes(`已连接 ${RUST_ID} · L3 中继（mxpyrd/WS）`),
  );
  check(
    'page log: L2 skipped and the legacy /relay path was NOT used',
    !connLog.includes('已发送 rtc_offer') &&
      !connLog.includes('L2 P2P 失败') &&
      !connLog.includes('L3 /relay WebSocket 已打开') &&
      !connLog.includes('回退旧 WS /relay'),
  );
  check(
    'page log: token is not printed in the clear',
    !/relay\?token=[0-9a-f]{8,}/.test(connLog),
  );

  const facts = await evaluate(`(() => ({
    level: document.getElementById('fact-level').textContent,
    role: document.getElementById('fact-role').textContent,
    ice: document.getElementById('fact-ice').textContent,
    transport: document.getElementById('fact-dc').textContent,
    pill: document.getElementById('pill-dc-text').textContent,
    conn: document.getElementById('pill-conn-text').textContent,
    hint: document.getElementById('role-hint').textContent,
  }))()`);
  check(
    'panel facts show L3 中继（mxpyrd/WS） with an open /mxpyrd transport',
    facts.level.includes('L3 中继（mxpyrd/WS）') &&
      facts.transport.includes('open · /mxpyrd') &&
      facts.pill.includes('/mxpyrd 已连接') &&
      facts.conn.includes('L3 /mxpyrd'),
    JSON.stringify(facts),
  );

  // host → page: `0x02 || u32 len || payload` → page logs the binary hex.
  const hostPayload = Buffer.from([0xaa, 0xbb, 0xcc, 0xdd, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
  hostSession.sendMessage(0x02, hostPayload);
  await waitFor(
    `document.getElementById('message-log').innerText.includes('aa bb cc dd 01 02 03 04 05 06 07 08')`,
    8000,
    'page log shows the host binary payload',
  );
  check('page received and logged the host binary message (0x02 + u32 len)', true);

  // page → host: 8-byte binary sample.
  const sampleClick = await click('btn-send-binary');
  check('clicked 「发送二进制示例」', sampleClick === 'clicked', sampleClick);
  const sample = await waitHostMessage((m) => m.tag === 2 && m.hex === '0001020304050607', 8000, '8-byte sample');
  check(
    'host received the page 8-byte binary sample as `0x02 || u32 len || 00..07`',
    sample.tag === 2 && sample.hex === '0001020304050607',
    JSON.stringify(sample),
  );

  // page → host: text message (`0x01 || u32 len || UTF-8`).
  await setInput('message-input', 'hello mxpyrd');
  const textClick = await click('btn-send');
  check('clicked 「发送」', textClick === 'clicked', textClick);
  const textMessage = await waitHostMessage((m) => m.tag === 1, 8000, 'text message');
  check(
    'host received the page text message as `0x01 || u32 len || UTF-8`',
    textMessage.tag === 1 && textMessage.text === 'hello mxpyrd',
    JSON.stringify(textMessage),
  );

  // page → host: LinkMessage Input via 「发送 InputEvent::Text」 (`0x02 || len || uleb128 || CBOR`).
  await setInput('remote-text-input', 'hi');
  const inputClick = await click('btn-send-remote-text');
  check('clicked 「发送 InputEvent::Text」', inputClick === 'clicked', inputClick);
  const inputMessage = await waitHostMessage(
    (m) => m.tag === 2 && m.hex.includes(Buffer.from('hi', 'utf8').toString('hex')),
    8000,
    'Input LinkMessage',
  );
  check(
    'host received a LinkMessage Input frame inside the mxpyrd binary message',
    inputMessage.tag === 2 && inputMessage.hex.includes(Buffer.from('hi', 'utf8').toString('hex')),
    `${inputMessage.length} bytes`,
  );

  // ---- scenario B: mxpyrd cannot pair → automatic legacy /relay fallback ----
  if (!SKIP_FALLBACK) {
  log('\n=== scenario B: mxpyrd offline → fallback to legacy /relay (same token) ===');
  const disc = await click('btn-disconnect');
  check('clicked 「断开」', disc === 'clicked', disc);
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'idle'`,
    8000,
    'page idle after disconnect',
  );
  legacyOnly = true;
  hostState.stage = 'idle';
  const reconnect = await click('btn-connect');
  check('clicked 「连接」 again (auto carrier: mxpyrd first)', reconnect === 'clicked', reconnect);
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'connected'`,
    40000,
    'page connected after the mxpyrd → /relay fallback',
  );
  const fallbackLog = await pageLog();
  check(
    'page log: mxpyrd failed and the same token was reused on the legacy /relay path',
    fallbackLog.includes('L3 中继（mxpyrd/WS）未连通') &&
      fallbackLog.includes('用同一 token 回退旧 WS /relay') &&
      fallbackLog.includes('L3 /relay WebSocket 已打开') &&
      fallbackLog.includes(`已连接 ${RUST_ID} · L3 中继（旧 WS /relay）`),
  );
  const fallbackFacts = await evaluate(`(() => ({
    level: document.getElementById('fact-level').textContent,
    transport: document.getElementById('fact-dc').textContent,
    pill: document.getElementById('pill-dc-text').textContent,
    conn: document.getElementById('pill-conn-text').textContent,
  }))()`);
  check(
    'panel facts now show the legacy carrier (open · /relay)',
    fallbackFacts.level.includes('L3 中继（旧 WS /relay）') &&
      fallbackFacts.transport.includes('open · /relay') &&
      fallbackFacts.pill.includes('/relay 已连接') &&
      fallbackFacts.conn.includes('L3 /relay'),
    JSON.stringify(fallbackFacts),
  );
  check('legacy host joined /relay with the same token', hostState.stage === 'legacy-relay', hostState.stage);
  legacyHost.send(Buffer.concat([Buffer.from([0x02]), Buffer.from([0x11, 0x22, 0x33])]));
  await waitFor(
    `document.getElementById('message-log').innerText.includes('11 22 33')`,
    8000,
    'page log shows the legacy host payload',
  );
  check('page received a legacy /relay binary frame (0x02 || payload, no length prefix)', true);
  }

  const shot = await send('Page.captureScreenshot', { format: 'png' });
  const shotFile = path.join(SHOT_DIR, 'l3-mxpyrd-connected.png');
  fs.writeFileSync(shotFile, Buffer.from(shot.data, 'base64'));
  result.screenshots.push(shotFile);

  // ---- console / error accounting ----------------------------------------
  for (const ev of events) {
    if (ev.method === 'Runtime.consoleAPICalled') {
      const line = (ev.params.args || [])
        .map((arg) => (arg.value !== undefined ? String(arg.value) : arg.description || ''))
        .join(' ');
      result.console.push({ type: ev.params.type, text: line, timestamp: ev.params.timestamp });
    } else if (ev.method === 'Runtime.exceptionThrown') {
      result.errors.push({
        text: ev.params.exceptionDetails?.exception?.description || ev.params.exceptionDetails?.text || '',
        timestamp: ev.params.timestamp,
      });
    } else if (ev.method === 'Log.entryAdded') {
      result.logEntries.push({
        level: ev.params.entry.level,
        text: ev.params.entry.text,
        url: ev.params.entry.url || '',
        timestamp: ev.params.entry.timestamp,
      });
    } else if (ev.method === 'Network.loadingFailed') {
      result.network.push({ error: ev.params.errorText, blocked: ev.params.blockedReason || '' });
    }
  }
  const fresh = (ts) => typeof ts === 'number' && ts >= SCRIPT_START - 1000;
  const freshErrors = result.errors.filter((e) => fresh(e.timestamp));
  const consoleErrors = result.console.filter(
    (c) => fresh(c.timestamp) && (c.type === 'error' || c.type === 'assert'),
  );
  // `--legacy-relay off`: Chrome logs the expected 410 for POST /api/relay-token
  // right before the page falls back to a locally minted token.
  const expectedGone = (entry) =>
    LEGACY_RELAY === 'off' &&
    /\/api\/relay-token/.test(entry.url || '') &&
    /410/.test(entry.text || '');
  const expectedGoneLog = result.logEntries.filter(
    (e) => fresh(e.timestamp) && e.level === 'error' && expectedGone(e),
  );
  const logErrors = result.logEntries.filter(
    (e) => fresh(e.timestamp) && e.level === 'error' && !expectedGone(e),
  );
  if (LEGACY_RELAY === 'off') {
    check(
      'the legacy-relay-off 410 on POST /api/relay-token is the only expected error log',
      expectedGoneLog.length === 1,
      JSON.stringify(expectedGoneLog),
    );
  }
  check('no uncaught page exceptions', freshErrors.length === 0, JSON.stringify(freshErrors));
  check('no console.error', consoleErrors.length === 0, JSON.stringify(consoleErrors));
  check(
    LEGACY_RELAY === 'off'
      ? 'no Log.entryAdded errors besides the expected 410 on POST /api/relay-token'
      : 'no Log.entryAdded errors',
    logErrors.length === 0,
    JSON.stringify(logErrors),
  );
  check('no failed network requests', result.network.length === 0, JSON.stringify(result.network));

  result.ok = checks.every((c) => c.ok);
  fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 2));
  log(`\nSUMMARY: ${checks.filter((c) => c.ok).length}/${checks.length} checks passed; ok=${result.ok}; result=${RESULT_FILE}`);
  log(`screenshot: ${shotFile}`);
  if (!result.ok) {
    log('FAILED CHECKS:', JSON.stringify(checks.filter((c) => !c.ok), null, 2));
    exitCode = 1;
  }
} catch (error) {
  result.fatal = error.stack || String(error);
  result.ok = false;
  exitCode = 1;
  try {
    result.failedSnapshot = await evaluate(
      `JSON.stringify({ identity: document.getElementById('identity-status').textContent, conn: document.getElementById('conn-status').textContent, sub: document.getElementById('conn-sub').textContent, log: document.getElementById('message-log').innerText })`,
    );
  } catch {
    // ignore
  }
  fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 2));
  log('FATAL:', error.stack || error);
  if (result.failedSnapshot) log('page snapshot:\n' + result.failedSnapshot);
} finally {
  await stopServer();
  for (const socket of [hostSession, hostTcp]) {
    if (socket) socket.close();
  }
  for (const socket of [hostWs, legacyHost, ws]) {
    if (socket) {
      try {
        socket.close();
      } catch {
        // ignore
      }
    }
  }
  if (chrome) {
    try {
      chrome.kill('SIGKILL');
    } catch {
      // ignore
    }
  }
  process.exit(exitCode);
}
