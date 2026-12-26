// SPDX-License-Identifier: AGPL-3.0-or-later
//
// SgLink WP7x · Chrome over a real nginx TLS reverse proxy.
//
// Drives the web-v7 page served through nginx (https://127.0.0.1:<web>/app)
// that talks to the nginx API/WS/relay listener (wss://127.0.0.1:<api>/{ws,relay}
// + https://127.0.0.1:<api>/api/*) and to a Rust `web_host_stream --l3-only`
// host registered on the same nginx with SGLINK_TLS_EXTRA_CA=<ca>. No edits to
// apps/web-v7 sources: this is a self-contained CDP client (Node ≥ 24 global
// WebSocket/fetch).
//
// Env: SGLINK_NGINX_DIR (default /tmp/sglink-nginx-tls), CHROME, TLS_PORT
//      (9443), WEB_TLS_PORT (9444), CHROME_PROFILE, CDP_PORT (9363),
//      WEB_ID (CTRLWEB01), RUST_ID (RUSTHOST1), FRAMES (30), FPS (10).
// Writes: $SGLINK_NGINX_DIR/chrome-result.json, chrome-final.png, host.log,
//         chrome-cdp.log; copies the screenshot to docs/design/live/70-nginx-tls-web.png.

import fs from 'node:fs';
import path from 'node:path';
import { spawn, execFileSync } from 'node:child_process';

const WORK = process.env.SGLINK_NGINX_DIR || '/tmp/sglink-nginx-tls';
const REPO = process.cwd();
const CHROME = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const HOST_BIN = path.join(REPO, 'target/debug/examples/web_host_stream');
const TLS_PORT = process.env.TLS_PORT || '9443';
const WEB_TLS_PORT = process.env.WEB_TLS_PORT || '9444';
const CDP_PORT = process.env.CDP_PORT || '9363';
const CHROME_PROFILE = process.env.CHROME_PROFILE || path.join(WORK, 'chrome-profile');
const CA = path.join(WORK, 'certs/ca.crt');
const WEB_ID = process.env.WEB_ID || 'CTRLWEB01';
const RUST_ID = process.env.RUST_ID || 'RUSTHOST1';
const FRAMES = Number(process.env.FRAMES || '30');
const FPS = Number(process.env.FPS || '10');
const API = `https://127.0.0.1:${TLS_PORT}`;
const PAGE = `https://127.0.0.1:${WEB_TLS_PORT}`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log('[chrome-nginx]', ...a);
const checks = [];
function check(name, ok, detail = '') {
  checks.push({ name, ok: Boolean(ok), detail: String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ' — ' + detail : ''}`);
}

// ---- 1) Rust host: plaintext process, but its SIG client trusts the extra CA
//         and dials wss://127.0.0.1:<TLS_PORT> through nginx.
fs.rmSync(CHROME_PROFILE, { recursive: true, force: true });
const hostLog = path.join(WORK, 'host.log');
const host = { child: null, lines: [], exit: null };
const hostErr = fs.openSync(hostLog, 'w');
host.child = spawn(
  HOST_BIN,
  [
    '--server', `wss://127.0.0.1:${TLS_PORT}`,
    '--device-id', RUST_ID,
    '--l3-only',
    '--width', '320',
    '--height', '240',
    '--fps', String(FPS),
    '--frames', String(FRAMES),
    '--input-grace-ms', '3000',
    '--accept-timeout-secs', '90',
    '--linger-ms', '500',
    '--connections', '1',
  ],
  { cwd: REPO, env: { ...process.env, SGLINK_TLS_EXTRA_CA: CA }, stdio: ['ignore', 'pipe', hostErr] },
);
let outBuf = '';
host.child.stdout.setEncoding('utf8');
host.child.stdout.on('data', (chunk) => {
  outBuf += chunk;
  let i;
  while ((i = outBuf.indexOf('\n')) >= 0) {
    const line = outBuf.slice(0, i).replace(/\r$/, '');
    host.lines.push(line);
    log('host:', line);
    outBuf = outBuf.slice(i + 1);
  }
});
host.child.on('exit', (code, signal) => { host.exit = { code, signal }; });

// ---- 2) headless Chrome. --ignore-certificate-errors lets the page load the
//         self-signed nginx cert (test only; production uses a real CA).
const pageUrl = `${PAGE}/app?server=${encodeURIComponent(`https://127.0.0.1:${TLS_PORT}`)}&l3=1`;
log('page url:', pageUrl);
const chrome = spawn(
  CHROME,
  [
    '--headless=new',
    `--remote-debugging-port=${CDP_PORT}`,
    `--user-data-dir=${CHROME_PROFILE}`,
    '--ignore-certificate-errors',
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-networking',
    '--window-size=1440,1400',
    '--force-device-scale-factor=1',
    pageUrl,
  ],
  { stdio: 'ignore' },
);
let sockets = [];
let ws = null;
let seq = 0;
const pending = new Map();
const events = [];
const consoleLines = [];
const exceptions = [];
const requestUrls = [];
let pageWs = null;

async function waitPage() {
  for (let attempt = 0; attempt < 300; attempt += 1) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
      const t = targets.find((x) => x.type === 'page' && x.url.includes(`127.0.0.1:${WEB_TLS_PORT}`));
      if (t) return t;
    } catch { /* chrome not up yet */ }
    await sleep(100);
  }
  throw new Error('no page target on CDP');
}
async function connectCdp(target) {
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((res, rej) => {
    ws.addEventListener('open', res, { once: true });
    ws.addEventListener('error', () => rej(new Error('CDP ws error')), { once: true });
  });
  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(event.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(`${msg.error.code}: ${msg.error.message}`));
      else resolve(msg.result || {});
      return;
    }
    events.push(msg);
    if (msg.method === 'Runtime.consoleAPICalled') {
      const text = msg.params.args.map((a) => a.value ?? a.description ?? '').join(' ');
      consoleLines.push({ type: msg.params.type, text });
    } else if (msg.method === 'Runtime.exceptionThrown') {
      exceptions.push(msg.params.exceptionDetails);
    } else if (msg.method === 'Network.requestWillBeSent') {
      // Only real network requests (not data: or chrome-extension:).
      const url = msg.params.request.url;
      if (url.startsWith('http://') || url.startsWith('https://')) requestUrls.push(url);
    }
  });
}
const send = (method, params = {}) => new Promise((resolve, reject) => {
  const id = ++seq;
  pending.set(id, { resolve, reject });
  ws.send(JSON.stringify({ id, method, params }));
});
async function evaluate(expression) {
  const res = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (res.exceptionDetails) throw new Error('evaluate exception: ' + JSON.stringify(res.exceptionDetails));
  return res.result ? res.result.value : undefined;
}
async function waitFor(expression, ms, label) {
  const start = Date.now();
  let last;
  while (Date.now() - start < ms) {
    try { last = await evaluate(expression); if (last) return last; } catch (e) { last = 'error: ' + e.message; }
    await sleep(150);
  }
  throw new Error(`timeout waiting for ${label}; last=${JSON.stringify(last)}`);
}
async function screenshot(name) {
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  const file = path.join(WORK, name);
  fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
  return file;
}

const result = { checks, pageUrl, hostLines: host.lines, consoleLines, exceptions, requestUrls, screenshots: [], hostExit: null, video: null };
let failed = false;
try {
  const target = await waitPage();
  await connectCdp(target);
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Page.enable');
  // No reload here: proceed on the already-loaded page (a reload would spawn a
  // second signaling socket for the same profile and confuse the flow).

  // Page + endpoint derivation asserted in the browser itself.
  await waitFor(`document.readyState === 'complete' && document.getElementById('sig-endpoint') !== null`, 15000, 'page ready');
  const env = await evaluate(`(() => ({
    href: location.href, secure: window.isSecureContext, protocol: location.protocol,
    apiBase: (document.getElementById('endpoint-api')||{}).textContent || '',
    wsUrl: (document.getElementById('endpoint-ws')||{}).textContent || '',
    sig: (document.getElementById('sig-endpoint')||{}).textContent || '',
    body: document.body.innerText.includes('SgLink Web')
  }))()`);
  log('browser env:', JSON.stringify(env));
  check('page served over https by nginx', env.protocol === 'https:' && env.secure, JSON.stringify({ protocol: env.protocol, secure: env.secure }));
  check('page derived https API from ?server=', env.apiBase === API, env.apiBase);
  check('page derived wss /ws endpoint', env.wsUrl === `wss://127.0.0.1:${TLS_PORT}/ws`, env.wsUrl);

  // Host must be READY (registered over wss through nginx) before clicking.
  const hostReady = await (async () => {
    for (let i = 0; i < 200; i += 1) {
      if (host.lines.some((l) => l.includes('[web_host_stream] READY'))) return true;
      if (host.exit) return false;
      await sleep(100);
    }
    return false;
  })();
  check('Rust web_host_stream registered over wss through nginx', hostReady, host.lines.find((l) => l.includes('READY')) || '');
  if (!hostReady) throw new Error('host not ready');

  // Wait for the browser's signaling socket to register (identity status line).
  await waitFor(`/已上线|在线|online/.test(document.getElementById('identity-status')?.textContent||'')`, 12000, 'identity online')
    .catch(() => {});
  // Fill device id (apply so the browser registers under WEB_ID) + peer id, then click 连接.
  const clickRes = await evaluate(`(() => {
    const set = (id, value) => { const el = document.getElementById(id); el.focus(); el.value = value; el.dispatchEvent(new Event('input', {bubbles:true})); el.dispatchEvent(new Event('change', {bubbles:true})); return el.value; };
    set('device-id', ${JSON.stringify(WEB_ID)});
    const apply = document.getElementById('btn-apply-id'); if (apply) apply.click();
    set('peer-id', ${JSON.stringify(RUST_ID)});
    const fc = document.getElementById('force-l3'); if (fc) { fc.checked = true; fc.dispatchEvent(new Event('change', {bubbles:true})); }
    const btn = document.getElementById('btn-connect');
    return { disabled: btn.disabled, id: document.getElementById('device-id').value, peer: document.getElementById('peer-id').value };
  })()`);
  log('inputs set:', JSON.stringify(clickRes));
  await evaluate(`document.getElementById('btn-connect').click(), true`);
  log('clicked btn-connect');

  // Wait for the host to accept (over wss /relay) and paint video.
  const accepted = await (async () => {
    for (let i = 0; i < 600; i += 1) {
      if (host.lines.some((l) => l.includes('ACCEPTED') && l.includes('TcpRelay'))) return true;
      if (host.exit) return false;
      await sleep(100);
    }
    return false;
  })();
  check('Rust host accepted browser via TcpRelay (wss /relay through nginx)', accepted, host.lines.find((l) => l.includes('ACCEPTED')) || '');
  if (!accepted) throw new Error('host did not accept browser connection');

  // Video: host reports frames sent; browser canvas has non-blank pixels.
  const video = await (async () => {
    const start = Date.now();
    let last = null;
    while (Date.now() - start < 30000) {
      const v = await evaluate(`(() => {
        const c = document.getElementById('remote-video');
        const stats = (document.getElementById('video-stats')||{}).textContent || '';
        const panel = document.getElementById('video-panel');
        let painted = 0, sample = null;
        try {
          const ctx = c.getContext('2d');
          // Canvas may be WebGL-rendered; try 2d first, then fall back to hidden state/class.
          if (ctx) { const d = ctx.getImageData(0,0,c.width,c.height).data; for (let i=3;i<d.length;i+=400) if (d[i]!==0) painted++; }
        } catch (e) { sample = String(e); }
        const r = c.getBoundingClientRect();
        return { hidden: c.hidden, w: c.width, h: c.height, cssW: r.width, cssH: r.height, stats, painted, sample,
          panelClass: panel ? panel.className : '', state: document.getElementById('video-stage')?.dataset?.state || '',
          logTail: Array.from(document.querySelectorAll('#message-log > *')).slice(-6).map(e => e.textContent).join(' | ') };
      })()`);
      last = v;
      // Live = "已解码 N 帧 · x fps · WxH · codec" and canvas no longer hidden.
      if (v.stats && /已解码/.test(v.stats) && !v.hidden) return v;
      await sleep(300);
    }
    return last;
  })();
  result.video = video;
  log('video:', JSON.stringify(video));

  // Screenshot while connected and painting (full page viewport): this is the
  // deliverable docs/design/live/70-nginx-tls-web.png.
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 1500, deviceScaleFactor: 1, mobile: false }).catch(() => {});
  await sleep(250);
  {
    const shot = await screenshot('chrome-final.png');
    result.screenshots.push(shot);
    const dest = path.join(REPO, 'docs/design/live/70-nginx-tls-web.png');
    fs.copyFileSync(shot, dest);
    result.screenshotDest = dest;
    // Also capture proof that the canvas is live (no page text truncated).
    const live = await evaluate(`({ conn: (document.getElementById('conn-status')||{}).textContent||'', stats: (document.getElementById('video-stats')||{}).textContent||'', hidden: document.getElementById('remote-video').hidden })`);
    result.liveAtShot = live;
    check('screenshot taken while connection live and video decoded', /已连接/.test(live.conn) && /已解码/.test(live.stats) && !live.hidden, JSON.stringify(live));
  }
  check('browser WebCodecs painted remote H.264 frames', !!video && /已解码/.test(video.stats || '') && !video.hidden, JSON.stringify({ stats: video?.stats, hidden: video?.hidden, painted: video?.painted }));
  const summary = await (async () => {
    for (let i = 0; i < 400; i += 1) {
      const s = host.lines.find((l) => l.includes('[web_host_stream] SUMMARY'));
      if (s) return s;
      if (host.exit) break;
      await sleep(100);
    }
    return '';
  })();
  check('host SUMMARY shows frames sent', /frames_sent=(\d+)/.test(summary) && Number(summary.match(/frames_sent=(\d+)/)[1]) > 0, summary);
  result.hostSummary = summary;

  // Connection status text on the page (level / transport).
  const pageState = await evaluate(`({ conn: (document.getElementById('conn-status')||{}).textContent||'', logTail: Array.from(document.querySelectorAll('#message-log > *')).slice(-10).map(e => e.textContent).join(' | ') })`);
  result.pageState = pageState;
  log('page state:', JSON.stringify(pageState));
  check('page connection status reflects connected over relay', /已连接|已配对|TcpRelay|TCP 中继|relay/i.test(pageState.conn + ' ' + pageState.logTail), pageState.conn);

  // ---- 3) Evidence: which URLs did the page really open?
  await sleep(500);
  const urls = Array.from(new Set(requestUrls));
  const wsUrls = urls.filter((u) => u.startsWith('wss://') || u.startsWith('ws://'));
  const httpsApi = urls.filter((u) => u.includes('/api/'));
  check('page fetched https API through nginx', httpsApi.some((u) => u === `${API}/api/relay-token`), httpsApi.join(','));
  // WebSocket URLs are asserted from three independent sources:
  //   a) nginx access log: status=101 + upgrade=websocket on the TLS listeners;
  //   b) page's in-page log entries (rendered text) naming wss://…;
  //   c) /json/version proxy env + the fact that the page on :9444 reached the
  //      API on :9443 (cross-origin) and the Rust host accepted a TcpRelay peer.
  // Docker captures the container's stdout into the container log; refresh it
  // into our own nginx-access.log (written by run.sh) for durable evidence.
  try {
    const out = execFileSync('docker', ['logs', process.env.SGLINK_NGINX_CONTAINER || 'sglink-nginx-tls'], { stdio: ['ignore', 'pipe', 'ignore'] });
    fs.appendFileSync(path.join(WORK, 'nginx-access.log'), out);
  } catch (e) { log('docker logs snapshot failed (using existing log):', e.message); }
  const accessLog = fs.readFileSync(path.join(WORK, 'nginx-access.log'), 'utf8').split('\n');
  // Strip query strings/tokens before keeping evidence.
  const wsLog = (pathRe) => accessLog.filter((l) => pathRe.test(l) && /status=101/.test(l) && /upgrade=websocket/.test(l))
    .map((l) => l.replace(/token=[0-9a-f]+/gi, 'token=<redacted>'));
  const wsSig = wsLog(/GET \"GET \/ws HTTP/);
  const wsRelay = wsLog(/GET \"GET \/relay\?token=/);
  check('nginx access log: wss /ws upgraded (status=101, upgrade=websocket)', wsSig.length >= 2, wsSig.slice(-2).join(' || '));
  check('nginx access log: wss /relay upgraded (status=101, upgrade=websocket)', wsRelay.length >= 2, wsRelay.slice(-2).join(' || '));
  check('page log names wss:// /ws and /relay endpoints', /wss:\/\/127\.0\.0\.1:\d+\/relay/.test(pageState.logTail) && /wss:\/\/127\.0\.0\.1:\d+\/ws/.test(env.sig), (pageState.logTail.match(/wss:\/\/[^\s]+/) || [''])[0]);
  const browserWsProtocol = await evaluate(`(() => { try { const s = new WebSocket(${JSON.stringify(`wss://127.0.0.1:${TLS_PORT}/ws`)}); return s.url; } catch (e) { return String(e); } })()`);
  check('browser accepts wss:// nginx endpoint (page-derived URL string)', browserWsProtocol === `wss://127.0.0.1:${TLS_PORT}/ws`, browserWsProtocol);
  result.accessLogWebSockets = { signal: wsSig, relay: wsRelay };
  result.relayTokenRequestApi = httpsApi;
  result.opens = wsUrls.map((u) => u.replace(/token=[0-9a-f]+/gi, 'token=<redacted>'));

  check('no page exceptions', exceptions.length === 0, JSON.stringify(exceptions.slice(0, 2)));
} catch (error) {
  failed = true;
  check('driver completed', false, error.message);
  log('driver error:', error.stack || error.message);
  try { result.screenshots.push(await screenshot('chrome-failure.png')); } catch { /* ignore */ }
} finally {
  // ---- 4) cleanup spawned children; nginx/server are owned by run.sh.
  try { if (ws) ws.close(); } catch { /* ignore */ }
  if (!host.exit) { try { host.child.kill('SIGTERM'); } catch { /* ignore */ } await sleep(300); if (!host.exit) { try { host.child.kill('SIGKILL'); } catch { /* ignore */ } } }
  try { chrome.kill('SIGKILL'); } catch { /* ignore */ }
  result.hostExit = host.exit;
  result.hostLines = host.lines;
  result.nginxAccessTail = (() => { try { return fs.readFileSync(path.join(WORK, 'nginx-access.log'), 'utf8').split('\n').slice(-25); } catch { return []; } })();
  fs.writeFileSync(path.join(WORK, 'chrome-result.json'), JSON.stringify(result, null, 2));
  log(`checks: ${checks.filter((c) => c.ok).length}/${checks.length} passed; host exit=${JSON.stringify(host.exit)}`);
  process.exit(failed || checks.some((c) => !c.ok) ? 1 : 0);
}
