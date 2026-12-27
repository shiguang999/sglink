// SPDX-License-Identifier: AGPL-3.0-or-later
//
// SgLink v8 服务端冒烟：真实 WebSocket 信令 + 自研 TCP 中继配对（L3）
//
// 依赖：Node.js ≥ 22（内置全局 WebSocket，无需 npm 包）。
// 用法：node deploy/smoke-signaling.mjs [host:port] [--admin-token TOKEN]
//   默认 host:port = 127.0.0.1:9585（9585 同时承载 /ws、/relay 与 /api/*）
//
// 覆盖：
//   1. GET /health                      → {"ok":true,...}
//   2. /ws  register + lookup + signal  → 两个设备互相看到、signal 真正转发
//   3. POST /api/relay-token            → 拿短时 token
//   4. /relay?token=...  两端配对        → 第一个连接发的二进制帧原样到达第二个
//   5. /relay 无 token                  → HTTP 400（不是 500）
//
// 退出码：0 全通过；1 有失败。

const target = process.argv[2]?.startsWith('--') || !process.argv[2]
  ? '127.0.0.1:9585'
  : process.argv[2];
const adminIdx = process.argv.indexOf('--admin-token');
const adminToken = adminIdx > 0 ? process.argv[adminIdx + 1] : null;

const httpBase = `http://${target}`;
const wsBase = `ws://${target}`;

let failed = 0;
const check = (name, ok, detail = '') => {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ` — ${detail}` : ''}`);
  if (!ok) failed += 1;
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function openWs(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    // 二进制帧按 ArrayBuffer 交付（默认是 Blob，中继转发的是二进制字节）。
    ws.binaryType = 'arraybuffer';
    const timer = setTimeout(() => reject(new Error(`timeout opening ${url}`)), 5000);
    ws.addEventListener('open', () => {
      clearTimeout(timer);
      resolve(ws);
    });
    ws.addEventListener('error', (event) => {
      clearTimeout(timer);
      reject(new Error(`ws error on ${url}: ${event?.message ?? 'unknown'}`));
    });
    ws.addEventListener('close', (event) => {
      clearTimeout(timer);
      reject(new Error(`ws closed before open on ${url}: ${event.code} ${event.reason}`));
    });
  });
}

/** 收集下一条 JSON 文本帧（可选按 type 过滤）。 */
function nextJson(ws, type, timeoutMs = 5000) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      ws.removeEventListener('message', onMessage);
      reject(new Error(`timeout waiting for ${type ?? 'message'}`));
    }, timeoutMs);
    function onMessage(event) {
      if (typeof event.data !== 'string') return;
      let parsed;
      try {
        parsed = JSON.parse(event.data);
      } catch {
        return;
      }
      if (type && parsed.type !== type) return;
      clearTimeout(timer);
      ws.removeEventListener('message', onMessage);
      resolve(parsed);
    }
    ws.addEventListener('message', onMessage);
  });
}

async function healthCheck() {
  const response = await fetch(`${httpBase}/health`);
  const body = await response.json();
  check('GET /health 200 + ok:true', response.status === 200 && body.ok === true,
    JSON.stringify(body));
  return body;
}

async function signalingCheck() {
  const a = await openWs(`${wsBase}/ws`);
  const b = await openWs(`${wsBase}/ws`);

  a.send(JSON.stringify({ type: 'register', device_id: 'smoke-a' }));
  const ackA = await nextJson(a, 'ack');
  check('/ws register smoke-a', ackA.type === 'ack' && ackA.device_id === 'smoke-a',
    JSON.stringify(ackA));

  b.send(JSON.stringify({ type: 'register', device_id: 'smoke-b' }));
  const ackB = await nextJson(b, 'ack');
  check('/ws register smoke-b', ackB.type === 'ack' && ackB.device_id === 'smoke-b',
    JSON.stringify(ackB));

  a.send(JSON.stringify({ type: 'lookup', device_id: 'smoke-b' }));
  const lookup = await nextJson(a, 'lookup_result');
  check('/ws lookup 看得到对端在线', lookup.online === true, JSON.stringify(lookup));

  const delivered = nextJson(b, 'signal');
  a.send(JSON.stringify({ type: 'signal', to: 'smoke-b', data: { hello: 'sglink' } }));
  const [ackSignal, received] = await Promise.all([nextJson(a, 'ack'), delivered]);
  check('/ws signal 投递成功', ackSignal.delivered === 1 && received.data?.hello === 'sglink',
    `ack=${JSON.stringify(ackSignal)} rx=${JSON.stringify(received)}`);

  a.close();
  b.close();
  await sleep(150);
}

async function relayCheck() {
  const response = await fetch(`${httpBase}/api/relay-token`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ device_id: 'smoke-a' }),
  });
  const body = await response.json();
  check('POST /api/relay-token', response.status === 200 && typeof body.token === 'string',
    JSON.stringify(body));
  if (!body.token) return;

  // 无 token 必须是 HTTP 400（握手前拒绝），不是 500。
  const missing = await fetch(`${httpBase}/relay`);
  check('/relay 无 token → 400', missing.status === 400, `status=${missing.status}`);

  const first = await openWs(`${wsBase}/relay?token=${body.token}`);
  const second = await openWs(`${wsBase}/relay?token=${body.token}`);

  const payload = Buffer.from([0x02, 0x01, 0x02, 0x03, 0xde, 0xad, 0xbe, 0xef]);
  const echoed = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('timeout waiting relay bytes')), 5000);
    second.addEventListener('message', async (event) => {
      clearTimeout(timer);
      try {
        // Blob（binaryType 未生效时）/ ArrayBuffer / Buffer 都归一成 Buffer。
        if (typeof event.data === 'string') {
          resolve(Buffer.from(event.data, 'utf8'));
        } else if (event.data instanceof Blob) {
          resolve(Buffer.from(await event.data.arrayBuffer()));
        } else {
          resolve(Buffer.from(event.data));
        }
      } catch (error) {
        reject(error);
      }
    });
  });
  await sleep(150);
  first.send(new Uint8Array(payload));
  const seen = await echoed;
  check('/relay 两端配对并双向转发二进制帧', Buffer.compare(seen, payload) === 0,
    `sent=${payload.toString('hex')} recv=${seen.toString('hex')}`);

  first.close();
  second.close();
  await sleep(150);
}

async function adminCheck() {
  const response = await fetch(`${httpBase.replace(/:(\d+)$/, ':9588')}/health`);
  const body = await response.json();
  check('GET 9588 /health 200', response.status === 200 && body.ok === true,
    JSON.stringify(body));
  if (adminToken) {
    const stats = await fetch(`${httpBase.replace(/:(\d+)$/, ':9588')}/api/admin/stats`, {
      headers: { authorization: `Bearer ${adminToken}` },
    });
    const statsBody = await stats.json();
    check('GET 9588 /api/admin/stats（带 token）', stats.status === 200 && statsBody.ok === true,
      JSON.stringify(statsBody));
  }
}

try {
  console.log(`# SgLink v8 冒烟：${target}`);
  await healthCheck();
  await signalingCheck();
  await relayCheck();
  await adminCheck();
} catch (error) {
  check('冒烟脚本异常', false, error.message);
}

console.log(failed === 0 ? '# 全部通过' : `# ${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
