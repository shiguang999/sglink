// SPDX-License-Identifier: AGPL-3.0-or-later
//
// WP9c end-to-end: Chrome (9589 web client) ↔ Rust `web_host_stream` over the
// self-hosted L3 relay — WebSocket `/relay` + WebCodecs.
//
// What it does:
//   * starts `sglink-server` (19585/19588/19589, :memory:) if 19585 /health
//     is not already up (the same ports as apps/web-v7/README.md §2);
//   * launches headless Chrome on `/app?server=127.0.0.1:19585&l3=1` so the page
//     SKIPS L2 and goes straight to L3 (asserted from the page log: no rtc_offer);
//   * launches `target/debug/examples/web_host_stream --l3-only` (passive
//     `accept_incoming` host: accepts the browser's relay_token directly; L2
//     disabled, L4 TURN disabled);
//   * clicks 「连接」; asserts the page used `POST /api/relay-token` →
//     signal `relay_token` → `ws://…/relay?token=…`, that Rust printed
//     `ACCEPTED … level=TcpRelay`, and that the WebCodecs decoder painted the
//     canvas from 0x02-tagged Media frames;
//   * dispatches a real mouse click (Tap), a drag (Swipe), Enter (Key), the 'a'
//     key (Text) and the remote-text input (Text "hello 世界") via CDP; these
//     Input frames go over the relay WebSocket with the 0x02 prefix;
//   * asserts the Rust example printed the matching DesktopInput lines
//     (`INPUT {...}`) and a `SUMMARY` with input_events=6 / desktop_events=18;
//   * captures screenshots into apps/web-v7/screenshots/video-l3-*.png;
//   * checks there were no page exceptions / console errors / failed requests.
//
// Prerequisites:
//   1. `cargo build -p sglink-server -p sglink-flow --example web_host_stream`
//   2. `node apps/web-v7/tests/l3-relay-cdp.mjs`  (starts the server itself)
//
// Env overrides: CDP_PORT, RESULT_FILE, CHROME, HOST_BIN, SERVER_BIN, CHROME_PROFILE,
// PAGE_ORIGIN, WEB_ID, RUST_ID, FRAMES, FPS, AUTO_SERVER.

import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '../../..');
const CHROME =
  process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const HOST_BIN =
  process.env.HOST_BIN || path.join(REPO, 'target/debug/examples/web_host_stream');
const SERVER = process.env.SERVER || '127.0.0.1:19585';
const PAGE_ORIGIN = process.env.PAGE_ORIGIN || 'http://127.0.0.1:19589';
const SERVER_BIN = process.env.SERVER_BIN || path.join(REPO, 'target/debug/sglink-server');
const CDP_PORT = process.env.CDP_PORT || '9363';
const CHROME_PROFILE = process.env.CHROME_PROFILE || '/tmp/sglink-web-l3-chrome';
const RESULT_FILE = process.env.RESULT_FILE || '/tmp/sglink-web-l3-result.json';
const SHOT_DIR = path.join(REPO, 'apps/web-v7/screenshots');
const WEB_ID = process.env.WEB_ID || 'CTRLWEB01';
const RUST_ID = process.env.RUST_ID || 'RUSTHOST1';
const FRAMES = Number(process.env.FRAMES || 30);
const FPS = Number(process.env.FPS || 15);
const WIDTH = 320;
const HEIGHT = 240;
const INPUT_GRACE_MS = 8000;
const AUTO_SERVER = process.env.AUTO_SERVER !== '0';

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
  inputs: [],
  summary: null,
  host: null,
  video: null,
};
let chrome = null;
let host = null;
let ws = null;
const server = { child: null, lines: [], exit: null };

// ---- optional: start sglink-server on 19585/19588/19589 -------------------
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
  if (!AUTO_SERVER) {
    throw new Error(`sglink-server not healthy on http://${SERVER}/health and AUTO_SERVER=0`);
  }
  const child = spawn(
    SERVER_BIN,
    [
      '--role', 'all',
      '--bind-signal', SERVER,
      '--bind-admin', '127.0.0.1:19588',
      '--bind-web', '127.0.0.1:19589',
      '--db', ':memory:',
    ],
    { cwd: REPO, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  server.child = child;
  let outBuf = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    outBuf += chunk;
    let idx;
    while ((idx = outBuf.indexOf('\n')) >= 0) {
      server.lines.push(outBuf.slice(0, idx).replace(/\r$/, ''));
      outBuf = outBuf.slice(idx + 1);
    }
  });
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => {
    let buf = String(chunk);
    let idx;
    while ((idx = buf.indexOf('\n')) >= 0) {
      server.lines.push('[stderr] ' + buf.slice(0, idx).replace(/\r$/, ''));
      buf = buf.slice(idx + 1);
    }
  });
  child.on('exit', (code, signal) => {
    server.exit = { code, signal };
  });
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (await serverHealthy()) return 'started';
    if (server.exit) {
      throw new Error(`sglink-server exited early: ${JSON.stringify(server.exit)}\n${server.lines.join('\n')}`);
    }
    await sleep(100);
  }
  throw new Error(`sglink-server did not become healthy on http://${SERVER}/health\n${server.lines.join('\n')}`);
}
async function stopServer() {
  const child = server.child;
  if (!child || server.exit) return;
  try {
    child.kill('SIGTERM');
  } catch {
    // ignore
  }
  await sleep(300);
  if (!server.exit) {
    try {
      child.kill('SIGKILL');
    } catch {
      // ignore
    }
  }
}

// ---- launch headless Chrome + attach CDP ---------------------------------
const serverMode = await ensureServer();
result.serverMode = serverMode;
log(`sglink-server: ${serverMode} (http://${SERVER}/health)`);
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
    `${PAGE_ORIGIN}/app?server=${SERVER}&l3=1`,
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
  if (chrome) chrome.kill('SIGKILL');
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
const evaluate = async (expression, awaitPromise = true) => {
  const res = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise,
  });
  if (res.exceptionDetails) {
    throw new Error('page evaluate exception: ' + JSON.stringify(res.exceptionDetails));
  }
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
async function text(id) {
  return evaluate(`document.getElementById(${JSON.stringify(id)}).textContent`);
}
async function screenshot(name) {
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  const file = path.join(SHOT_DIR, name);
  fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
  result.screenshots.push(file);
  return file;
}

// ---- Rust web_host_stream process helper ---------------------------------
function startHost(extraArgs = ['--l3-only']) {
  const state = { child: null, lines: [], stderrChunks: [], exit: null, spawnError: null };
  const child = spawn(
    HOST_BIN,
    [
      '--server', SERVER,
      '--device-id', RUST_ID,
      '--rtc', 'lan',
      ...extraArgs,
      '--width', String(WIDTH),
      '--height', String(HEIGHT),
      '--fps', String(FPS),
      '--frames', String(FRAMES),
      '--input-grace-ms', String(INPUT_GRACE_MS),
      '--accept-timeout-secs', '90',
      '--linger-ms', '500',
      '--connections', '1',
    ],
    { cwd: REPO, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  state.child = child;
  let outBuf = '';
  let errBuf = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    outBuf += chunk;
    let idx;
    while ((idx = outBuf.indexOf('\n')) >= 0) {
      state.lines.push(outBuf.slice(0, idx).replace(/\r$/, ''));
      outBuf = outBuf.slice(idx + 1);
    }
  });
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => {
    errBuf += chunk;
    state.stderrChunks.push(chunk);
    let idx;
    while ((idx = errBuf.indexOf('\n')) >= 0) {
      state.lines.push('[stderr] ' + errBuf.slice(0, idx).replace(/\r$/, ''));
      errBuf = errBuf.slice(idx + 1);
    }
  });
  child.on('error', (err) => {
    state.spawnError = err;
  });
  child.on('exit', (code, signal) => {
    state.exit = { code, signal };
  });
  return state;
}
async function waitHostLine(state, predicate, timeoutMs, label) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (state.spawnError) throw new Error('host spawn error: ' + state.spawnError.message);
    const found = state.lines.find(predicate);
    if (found) return found;
    await sleep(60);
  }
  throw new Error(
    `timeout waiting for host line (${label}); exit=${JSON.stringify(state.exit)}\n--- host output ---\n${state.lines.join('\n')}\n--- stderr ---\n${state.stderrChunks.join('')}`,
  );
}
async function waitHostExit(state, timeoutMs) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (state.exit) return state.exit;
    await sleep(60);
  }
  throw new Error(`timeout waiting for host exit; output:\n${state.lines.join('\n')}`);
}
async function stopHost(state) {
  if (!state || state.exit) return;
  try {
    state.child.kill('SIGTERM');
  } catch {
    // ignore
  }
  await sleep(300);
  if (!state.exit) {
    try {
      state.child.kill('SIGKILL');
    } catch {
      // ignore
    }
  }
}

// ---- CDP input helpers ----------------------------------------------------
async function mouse(type, x, y, extra = {}) {
  await send('Input.dispatchMouseEvent', { type, x, y, ...extra });
}
async function key(type, keyName, code, vk, extra = {}) {
  await send('Input.dispatchKeyEvent', {
    type,
    key: keyName,
    code,
    windowsVirtualKeyCode: vk,
    nativeVirtualKeyCode: vk,
    ...extra,
  });
}

const SCRIPT_START = Date.now();

try {
  fs.mkdirSync(SHOT_DIR, { recursive: true });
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

  // Use a device id that sorts before RUSTHOST1 → the browser is the offerer.
  let chromeId = await evaluate(`document.getElementById('device-id').value`);
  if (chromeId !== WEB_ID) {
    await setInput('device-id', WEB_ID);
    const applied = await click('btn-apply-id');
    check('apply browser device id via UI', applied === 'clicked', applied);
    await waitFor(
      `document.getElementById('identity-status').textContent.includes('已上线') && document.getElementById('identity-status').textContent.includes(${JSON.stringify(WEB_ID)})`,
      20000,
      'custom device id registered',
    );
    chromeId = await evaluate(`document.getElementById('device-id').value`);
  }
  check('browser device id is CTRLWEB01', chromeId === WEB_ID, chromeId);
  const forceL3 = await evaluate(`(() => {
    const box = document.getElementById('force-l3');
    return { checked: Boolean(box && box.checked), hasBox: Boolean(box) };
  })()`);
  check(
    '?l3=1 pre-checks the 「强制走 TCP 中继」 checkbox',
    forceL3.hasBox === true && forceL3.checked === true,
    JSON.stringify(forceL3),
  );
  const startLog = await evaluate(`document.getElementById('message-log').innerText`);
  check(
    'page announces the forced L3 path (?l3=1) at load',
    startLog.includes('已强制走 L3'),
    (startLog.match(/SgLink Web 客户端已加载[^\n]*/) || [''])[0],
  );
  check(
    'WebCodecs VideoDecoder exists in this (secure) page',
    await evaluate(`typeof VideoDecoder !== 'undefined' && typeof EncodedVideoChunk !== 'undefined'`),
  );

  // Start the Rust HostSession example (it registers, prints READY, waits for offer).
  host = startHost();
  await waitHostLine(host, (l) => l.includes('REGISTERED'), 15000, 'host REGISTERED');
  await waitHostLine(host, (l) => l.includes('READY'), 5000, 'host READY');

  await setInput('peer-id', RUST_ID);
  const hint = await text('role-hint');
  check(
    'role hint: forced L3 skips L2 (relay_token, no offer/answer)',
    hint.includes('L3') && hint.includes('强制') && hint.includes('跳过 L2'),
    hint,
  );
  await click('btn-connect');
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'connected'`,
    45000,
    'page connected',
  );
  await waitHostLine(host, (l) => l.includes('ACCEPTED'), 15000, 'host ACCEPTED');
  await waitHostLine(host, (l) => l.includes('SESSION_START'), 5000, 'host SESSION_START');
  log('connected: browser ↔ Rust HostSession over L3 WebSocket /relay');
  const acceptedLine = host.lines.find((l) => l.includes('ACCEPTED')) || '';
  check(
    'Rust accept_incoming accepted the browser relay_token as L3 (level=TcpRelay)',
    acceptedLine.includes('peer_id=' + WEB_ID) &&
      acceptedLine.includes('level=TcpRelay') &&
      acceptedLine.includes('transport=TCP 中继'),
    acceptedLine,
  );
  const connLog = await evaluate(`document.getElementById('message-log').innerText`);
  check(
    'page log: L2 was skipped (no rtc_offer sent)',
    !connLog.includes('已发送 rtc_offer') && !connLog.includes('L2 P2P 失败'),
    'no rtc_offer / no L2 failure in log',
  );
  check(
    'page log: relay token was requested and signalled as type=relay_token',
    /已申请 L3 relay token/.test(connLog) &&
      connLog.includes('已发送 relay_token → ' + RUST_ID) &&
      connLog.includes('type=relay_token'),
  );
  check(
    'page log: WebSocket /relay opened and the session is L3 TCP 中继（WebSocket）',
    connLog.includes('L3 /relay WebSocket 已打开') &&
      connLog.includes('已连接 ' + RUST_ID + ' · L3 TCP 中继（WebSocket）'),
  );
  check(
    'page keeps credentials out of the log (token redacted)',
    !/relay\?token=[0-9a-f]{8,}/.test(connLog),
  );
  const l3Facts = await evaluate(`(() => ({
    level: document.getElementById('fact-level').textContent,
    role: document.getElementById('fact-role').textContent,
    ice: document.getElementById('fact-ice').textContent,
    transport: document.getElementById('fact-dc').textContent,
    pill: document.getElementById('pill-dc-text').textContent,
    connPill: document.getElementById('pill-conn-text').textContent,
    sub: document.getElementById('conn-sub').textContent,
  }))()`);
  result.l3Facts = l3Facts;
  check(
    'connection panel facts show L3 TCP 中继（WebSocket） with an open /relay transport',
    l3Facts.level.includes('L3 TCP 中继（WebSocket）') &&
      l3Facts.transport.includes('open · /relay') &&
      l3Facts.pill.includes('/relay 已连接') &&
      l3Facts.connPill.includes('L3 中继'),
    JSON.stringify(l3Facts),
  );

  // ---- video: WebCodecs → canvas -----------------------------------------
  await waitFor(
    `document.getElementById('video-stage').dataset.state === 'live'`,
    20000,
    'video stage live (first decoded frame)',
  );
  await sleep(400); // let a few more frames paint + fps stats settle
  const video = await evaluate(`(() => {
    const c = document.getElementById('remote-video');
    const ctx = c.getContext('2d');
    const data = ctx.getImageData(0, 0, c.width, c.height).data;
    let nonBg = 0, sum = 0;
    for (let i = 0; i < data.length; i += 4) {
      const v = data[i] + data[i + 1] + data[i + 2];
      sum += v;
      if (v > 60) nonBg += 1;
    }
    return {
      width: c.width, height: c.height, hidden: c.hidden,
      nonBgPixels: nonBg, totalPixels: data.length / 4, meanRgb: sum / (data.length / 4 * 3),
      dataUrlLength: c.toDataURL('image/png').length,
      stats: document.getElementById('video-stats').textContent,
      stageState: document.getElementById('video-stage').dataset.state,
      placeholderHidden: document.getElementById('video-placeholder').hidden,
    };
  })()`);
  result.video = video;
  check(
    'canvas is visible with 320×240 intrinsic size',
    video.width === WIDTH && video.height === HEIGHT && video.hidden === false,
    JSON.stringify({ width: video.width, height: video.height, hidden: video.hidden }),
  );
  check(
    'canvas has decoded (non-background) pixels',
    video.nonBgPixels > 3000 && video.meanRgb > 20 && video.dataUrlLength > 3000,
    JSON.stringify({
      nonBgPixels: video.nonBgPixels,
      totalPixels: video.totalPixels,
      meanRgb: Number(video.meanRgb.toFixed(1)),
      dataUrlLength: video.dataUrlLength,
    }),
  );
  check(
    'video stats show decoded frames / fps / codec',
    video.stats.includes('已解码') && video.stats.includes('fps') && video.stats.includes('320×240'),
    video.stats,
  );
  check(
    'placeholder hidden while live',
    video.placeholderHidden === true,
    String(video.placeholderHidden),
  );
  const logText1 = await evaluate(`document.getElementById('message-log').innerText`);
  check(
    'log shows WebCodecs VideoDecoder configured with an H.264 codec string',
    /WebCodecs VideoDecoder 已配置：avc1\.[0-9a-f]{6}/.test(logText1),
    (logText1.match(/WebCodecs VideoDecoder 已配置：[^\n]*/) || [''])[0],
  );
  check(
    'log shows first Media frame received',
    logText1.includes('收到首帧视频 Media：H.264 Annex-B 320×240'),
  );

  // Screenshots (viewport with the session card + full page).
  await evaluate(
    `document.getElementById('session').scrollIntoView({ block: 'start', behavior: 'instant' }); true`,
  );
  await sleep(400);
  await screenshot('video-l3-relay.png');
  const metrics = await send('Page.getLayoutMetrics');
  const content = metrics.cssContentSize || metrics.contentSize;
  const full = await send('Page.captureScreenshot', {
    format: 'png',
    captureBeyondViewport: true,
    clip: { x: 0, y: 0, width: content.width, height: content.height, scale: 1 },
  });
  fs.writeFileSync(path.join(SHOT_DIR, 'video-l3-fullpage.png'), Buffer.from(full.data, 'base64'));
  result.screenshots.push(path.join(SHOT_DIR, 'video-l3-fullpage.png'));

  // ---- inputs: real CDP mouse / keyboard events on the canvas ------------
  await evaluate(
    `document.getElementById('remote-video').scrollIntoView({ block: 'center', behavior: 'instant' }); true`,
  );
  await sleep(300);
  const rect = await evaluate(`(() => {
    const r = document.getElementById('remote-video').getBoundingClientRect();
    return { left: r.left, top: r.top, width: r.width, height: r.height };
  })()`);
  result.canvasRect = rect;
  const cx = rect.left + rect.width / 2;
  const cy = rect.top + rect.height / 2;

  // 1) Tap: mousedown + mouseup at the canvas centre → Tap {x:0.5,y:0.5}.
  await mouse('mousePressed', cx, cy, { button: 'left', buttons: 1, clickCount: 1 });
  await sleep(40);
  await mouse('mouseReleased', cx, cy, { button: 'left', buttons: 0, clickCount: 1 });
  await waitFor(
    `/Tap x=0\\.(49|50)\\d y=0\\.(49|50)\\d/.test(document.getElementById('message-log').innerText)`,
    5000,
    'page log shows Tap near (0.5, 0.5)',
  );
  const tapLine = await evaluate(
    `(document.getElementById('message-log').innerText.match(/Tap x=[^\\n]*/) || [''])[0]`,
  );
  check('Tap sent from canvas click (page log)', /Tap x=0\.(49|50)\d y=0\.(49|50)\d/.test(tapLine), tapLine);

  // 2) Swipe: press at 30% width, drag to 70%, release → Swipe.
  const sx = rect.left + rect.width * 0.3;
  const sy = rect.top + rect.height * 0.5;
  const ex = rect.left + rect.width * 0.7;
  const ey = rect.top + rect.height * 0.5;
  await mouse('mousePressed', sx, sy, { button: 'left', buttons: 1, clickCount: 1 });
  for (let step = 1; step <= 6; step += 1) {
    await mouse('mouseMoved', sx + ((ex - sx) * step) / 6, sy + ((ey - sy) * step) / 6, {
      button: 'left',
      buttons: 1,
    });
    await sleep(15);
  }
  await mouse('mouseReleased', ex, ey, { button: 'left', buttons: 0, clickCount: 1 });
  await waitFor(
    `/Swipe \\(0\\.(29|30)\\d, 0\\.(49|50)\\d\\) → \\(0\\.(69|70)\\d, 0\\.(49|50)\\d\\)/.test(document.getElementById('message-log').innerText)`,
    5000,
    'page log shows Swipe from 0.3 to 0.7 at mid height',
  );
  const swipeLine = await evaluate(
    `(document.getElementById('message-log').innerText.match(/Swipe \\([^\\n]*/) || [''])[0]`,
  );
  check('Swipe sent from canvas drag (page log)', swipeLine.includes('Swipe ('), swipeLine);

  // 3) Keyboard: Enter on the focused canvas → Key {code:66, down:true/false}.
  await evaluate(`document.getElementById('remote-video').focus(); true`);
  await key('keyDown', 'Enter', 'Enter', 13);
  await sleep(40);
  await key('keyUp', 'Enter', 'Enter', 13);
  await waitFor(
    `document.getElementById('message-log').innerText.includes('Key code=66 down') && document.getElementById('message-log').innerText.includes('Key code=66 up')`,
    5000,
    'page log shows Key code=66 down + up',
  );
  check('Key sent from canvas Enter keydown/keyup (page log)', true, 'Key code=66 down + up');

  // 4) Printable key 'a' on the canvas → InputEvent::Text {text:"a"}.
  await key('keyDown', 'a', 'KeyA', 65, { text: 'a' });
  await sleep(40);
  await key('keyUp', 'a', 'KeyA', 65);
  await waitFor(
    `document.getElementById('message-log').innerText.includes('Text "a"')`,
    5000,
    'page log shows Text "a"',
  );

  // 5) Remote text input → InputEvent::Text {text:"hello 世界"}.
  await setInput('remote-text-input', 'hello 世界');
  const textSent = await click('btn-send-remote-text');
  check('remote text input button clickable', textSent === 'clicked', textSent);
  await waitFor(
    `document.getElementById('message-log').innerText.includes('Text "hello 世界"')`,
    5000,
    'page log shows Text "hello 世界"',
  );
  const cleared = await evaluate(`document.getElementById('remote-text-input').value`);
  check('remote text input cleared after send', cleared === '', JSON.stringify(cleared));

  const logText2 = await evaluate(`document.getElementById('message-log').innerText`);
  check(
    'log shows outgoing InputEvent entries (发出 · 输入)',
    logText2.includes('发出 · 输入') &&
      logText2.includes('Key code=66 down') &&
      logText2.includes('Text "hello 世界"'),
    'out-input entries present',
  );
  check(
    'existing session log entries still present (L3 connection + /relay open)',
    logText2.includes('已连接 RUSTHOST1 · L3 TCP 中继（WebSocket）') &&
      logText2.includes('L3 /relay WebSocket 已打开'),
  );

  // All 30 Media frames the host sends over /relay must reach the WebCodecs
  // decoder (the frame source takes ~2 s at 15 fps; wait for the last one).
  await waitFor(
    `document.getElementById('video-stats').textContent.includes('已解码 ${FRAMES} 帧')`,
    12000,
    `all ${FRAMES} L3 Media frames decoded`,
  );
  const finalVideo = await evaluate(`(() => {
    const c = document.getElementById('remote-video');
    const ctx = c.getContext('2d');
    const data = ctx.getImageData(0, 0, c.width, c.height).data;
    let nonBg = 0;
    for (let i = 0; i < data.length; i += 4) {
      if (data[i] + data[i + 1] + data[i + 2] > 60) nonBg += 1;
    }
    return {
      stats: document.getElementById('video-stats').textContent,
      stageState: document.getElementById('video-stage').dataset.state,
      nonBgPixels: nonBg,
      totalPixels: data.length / 4,
    };
  })()`);
  result.videoFinal = finalVideo;
  check(
    `WebCodecs decoded all ${FRAMES} L3 Media frames and the canvas is still non-empty`,
    finalVideo.stats.includes(`已解码 ${FRAMES} 帧`) &&
      finalVideo.stageState === 'live' &&
      finalVideo.nonBgPixels > 3000,
    JSON.stringify(finalVideo),
  );

  // Second screenshot: canvas + input log entries.
  await evaluate(
    `document.getElementById('session').scrollIntoView({ block: 'start', behavior: 'instant' }); true`,
  );
  await sleep(400);
  await screenshot('video-l3-input.png');

  // ---- wait for the Rust HostSession summary + clean exit -----------------
  // `HostSession::run` returns only after the frame source is exhausted AND the
  // input grace window (8 s) has elapsed; the example prints SUMMARY and all
  // `INPUT` lines at that point (MockInjector is read after `run`).
  const summaryLine = await waitHostLine(host, (l) => l.includes('SUMMARY '), 30000, 'host SUMMARY');
  const summary = {};
  for (const match of summaryLine.matchAll(/(\w+)=([^\s]+)/g)) summary[match[1]] = match[2];
  result.summary = summary;
  const exit = await waitHostExit(host, 15000);
  result.host = { lines: [...host.lines], exit };
  check('Rust HostSession exited cleanly (code 0)', exit.code === 0 && exit.signal === null, JSON.stringify(exit));
  check(
    'HostSummary: frames_sent=30, frames_skipped=0, keyframes>=1',
    summary.frames_sent === String(FRAMES) &&
      summary.frames_skipped === '0' &&
      Number(summary.keyframes_sent) >= 1,
    summaryLine,
  );
  check(
    'HostSummary: input_events=6 and desktop_events=18 (Tap 3 + Swipe 11 + Key 2 + Text 1 + Text 1)',
    summary.input_events === '6' && summary.desktop_events === '18',
    JSON.stringify({ input_events: summary.input_events, desktop_events: summary.desktop_events }),
  );

  // Parse every `INPUT <json>` line the example printed.
  result.inputs = host.lines
    .filter((line) => line.includes('] INPUT '))
    .map((line) => JSON.parse(line.slice(line.indexOf('] INPUT ') + '] INPUT '.length)));
  const inputTypes = result.inputs.map((e) => e.type);
  check(
    'Rust INPUT lines: Tap → mouse_move near (160,120) + left down/up',
    result.inputs.some(
      (e) => e.type === 'mouse_move' && Math.abs(e.x - 160) <= 2 && Math.abs(e.y - 120) <= 2,
    ) && inputTypes.filter((t) => t === 'mouse_button').length === 4,
    JSON.stringify(result.inputs.slice(0, 4)),
  );
  check(
    'Rust INPUT lines: Swipe → 11 desktop events (from-move + down + 8 moves + up)',
    result.inputs.filter((e) => e.type === 'mouse_move').length === 1 + 1 + 8 &&
      result.inputs.filter((e) => e.type === 'mouse_button').length === 4, // Tap down/up + Swipe down/up
    `mouse_move=${result.inputs.filter((e) => e.type === 'mouse_move').length} mouse_button=${result.inputs.filter((e) => e.type === 'mouse_button').length}`,
  );
  check(
    'Rust INPUT lines: Enter key down + up',
    result.inputs.filter((e) => e.type === 'key' && e.key === 'enter' && e.down === true).length === 1 &&
      result.inputs.filter((e) => e.type === 'key' && e.key === 'enter' && e.down === false).length === 1,
  );
  check(
    'Rust INPUT lines: Text "a" and Text "hello 世界"',
    result.inputs.some((e) => e.type === 'text' && e.text === 'a') &&
      result.inputs.some((e) => e.type === 'text' && e.text === 'hello 世界'),
    JSON.stringify(result.inputs.filter((e) => e.type === 'text')),
  );

  // The session ends (HostSession closes after input grace) → page goes idle.
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'idle'`,
    10000,
    'page idle after host close',
  );
  check('page returns to idle after HostSession closes', true);
  const afterEnd = await evaluate(`(() => {
    const c = document.getElementById('remote-video');
    return {
      canvasHidden: c.hidden,
      placeholderHidden: document.getElementById('video-placeholder').hidden,
      stageState: document.getElementById('video-stage').dataset.state,
      videoStats: document.getElementById('video-stats').textContent,
    };
  })()`);
  check(
    'video panel reset to placeholder after session ends',
    afterEnd.canvasHidden === true &&
      afterEnd.placeholderHidden === false &&
      afterEnd.stageState === 'idle',
    JSON.stringify(afterEnd),
  );

  // ---- L3 failure path: host ignores relay_token → pair timeout → L4 unavailable ----
  // The default host (no --l3) only accepts L2; its accept_incoming filters the
  // browser's relay_token out of the plan, so nobody joins the token. The relay
  // server reports relay_pair_timeout after pair_timeout_secs (15 s), the page
  // records the L3 error and tries L4 TURN, which is 503 (no SGLINK_TURN_SECRET).
  log('\n=== L3 failure path: /relay pair timeout → L4 TURN unavailable ===');
  const failurePhaseStart = Date.now();
  await send('Page.reload', { ignoreCache: true });
  await waitFor(`document.readyState === 'complete'`, 15000, 'reload complete');
  await waitFor(
    `document.getElementById('identity-status').textContent.includes('已上线')`,
    20000,
    'WS registered after reload',
  );
  const forcedAfterReload = await evaluate(`document.getElementById('force-l3').checked`);
  check(
    '?l3=1 survives the reload and still pre-checks the L3 toggle',
    forcedAfterReload === true,
    String(forcedAfterReload),
  );
  host = startHost([]); // default: L2-only host, ignores relay_token (L3 in backlog)
  await waitHostLine(host, (l) => l.includes('REGISTERED'), 15000, 'failure host REGISTERED');
  await waitHostLine(host, (l) => l.includes('READY'), 5000, 'failure host READY');
  await setInput('peer-id', RUST_ID);
  await click('btn-connect');
  await waitFor(
    `document.getElementById('conn-panel').dataset.state === 'error'`,
    40000,
    'L3 failure → final error state',
  );
  const failState = await evaluate(`(() => ({
    sub: document.getElementById('conn-sub').textContent,
    log: document.getElementById('message-log').innerText,
    identity: document.getElementById('identity-status').textContent,
  }))()`);
  result.l3Failure = { sub: failState.sub };
  check(
    'L3 pair timeout is reported (relay_pair_timeout) and L4 TURN unavailable is merged into the error',
    failState.sub.includes('L3 TCP 中继（WebSocket）未连通') &&
      failState.sub.includes('relay_pair_timeout') &&
      failState.sub.includes('L4 TURN 不可用'),
    failState.sub,
  );
  check(
    'failure log records the L3 server error + L3 failure + final connection failure',
    failState.log.includes('L3 /relay 服务端错误：relay_pair_timeout') &&
      failState.log.includes('L3 TCP 中继（WebSocket）失败：') &&
      failState.log.includes('连接失败：') &&
      failState.log.includes('已启用「强制走 L3 TCP 中继」'),
    'L3 error entries present',
  );
  check(
    'L3 failure does not break the page: still registered on /ws and 连接 is re-enabled',
    failState.identity.includes('已上线') &&
      (await evaluate(`!document.getElementById('btn-connect').disabled`)),
    JSON.stringify({
      identity: failState.identity,
      connectDisabled: await evaluate(`document.getElementById('btn-connect').disabled`),
    }),
  );
  await stopHost(host);
  host = null;

  // ---- console / log / network error analysis -----------------------------
  for (const ev of events) {
    if (ev.method === 'Runtime.consoleAPICalled') {
      const line = ev.params.args
        .map((a) => (a.value !== undefined ? String(a.value) : a.description || a.type))
        .join(' ');
      result.console.push({ type: ev.params.type, text: line, timestamp: ev.params.timestamp });
    } else if (ev.method === 'Runtime.exceptionThrown') {
      result.errors.push({
        source: 'exception',
        timestamp: ev.params.timestamp,
        text: ev.params.exceptionDetails.text || '',
        detail: ev.params.exceptionDetails.exception
          ? ev.params.exceptionDetails.exception.description || ''
          : '',
      });
    } else if (ev.method === 'Log.entryAdded') {
      const entry = ev.params.entry;
      result.logEntries.push({
        level: entry.level,
        source: entry.source,
        text: entry.text,
        url: entry.url || '',
        timestamp: entry.timestamp,
      });
    } else if (ev.method === 'Network.loadingFailed') {
      result.network.push({ error: ev.params.errorText, blocked: ev.params.blockedReason || '' });
    }
  }
  const fresh = (ts) => typeof ts === 'number' && ts >= SCRIPT_START - 1000;
  const freshErrors = result.errors.filter((e) => fresh(e.timestamp));
  const freshConsole = result.console.filter((c) => fresh(c.timestamp));
  const freshLog = result.logEntries.filter((e) => fresh(e.timestamp));
  const consoleErrors = freshConsole.filter((c) => c.type === 'error' || c.type === 'assert');
  // The failure-path phase deliberately calls POST /api/turn-credentials on a
  // server without SGLINK_TURN_SECRET, so Chrome logs exactly one network
  // 503 for that probe. Everything else must still be error-free.
  const isExpected503 = (entry) =>
    typeof entry.timestamp === 'number' &&
    entry.timestamp >= failurePhaseStart &&
    /\/api\/turn-credentials/.test(entry.url || '') &&
    /503/.test(entry.text || '');
  const expected503Log = freshLog.filter(isExpected503);
  result.expected503Log = expected503Log;
  const logErrors = freshLog.filter((e) => e.level === 'error' && !isExpected503(e));
  check('no uncaught page exceptions', freshErrors.length === 0, JSON.stringify(freshErrors));
  check('no console.error', consoleErrors.length === 0, JSON.stringify(consoleErrors));
  check(
    'no unexpected Log.entryAdded errors (only the expected /api/turn-credentials 503 from the L4 probe)',
    logErrors.length === 0,
    JSON.stringify(logErrors),
  );
  check(
    'the failure-path L4 probe produced exactly one expected 503 network log',
    expected503Log.length === 1,
    JSON.stringify(expected503Log),
  );
  check('no failed network requests', result.network.length === 0, JSON.stringify(result.network));

  result.ok = checks.every((c) => c.ok);
  fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 2));
  log(`\nSUMMARY: ${checks.filter((c) => c.ok).length}/${checks.length} checks passed; ok=${result.ok}; result=${RESULT_FILE}`);
  log(`screenshots: ${result.screenshots.join(', ')}`);
  if (!result.ok) {
    log('FAILED CHECKS:', JSON.stringify(checks.filter((c) => !c.ok), null, 2));
    process.exitCode = 1;
  }
} catch (error) {
  result.fatal = error.stack || String(error);
  result.ok = false;
  if (host) {
    result.failedHost = { lines: [...host.lines], stderr: host.stderrChunks.join(''), exit: host.exit };
    await stopHost(host);
  }
  try {
    result.failedSnapshot = await evaluate(
      `JSON.stringify({ identity: document.getElementById('identity-status').textContent, conn: document.getElementById('conn-status').textContent, sub: document.getElementById('conn-sub').textContent, videoStats: document.getElementById('video-stats').textContent, videoState: document.getElementById('video-stage').dataset.state, log: document.getElementById('message-log').innerText })`,
    );
  } catch {
    // ignore
  }
  fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 2));
  log('FATAL:', error.stack || error);
  if (result.failedHost) log('host output:\n' + result.failedHost.lines.join('\n'));
  process.exitCode = 1;
} finally {
  if (host) await stopHost(host);
  await stopServer();
  if (chrome) {
    try {
      chrome.kill('SIGKILL');
    } catch {
      // ignore
    }
  }
  if (ws) {
    try {
      ws.close();
    } catch {
      // ignore
    }
  }
}
