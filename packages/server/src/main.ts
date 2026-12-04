/**
 * 服务端可执行入口。
 *
 * 用法：
 *   node --experimental-strip-types packages/server/src/main.ts
 *   PORT=8443 node ... (或 --port)
 *
 * 环境变量：
 *   PORT          监听端口（默认 8443）
 *   HOST          监听地址（默认 0.0.0.0）
 *   ROOM_TTL_MS   中继房间有效期（默认 600000）
 */

import { SgLinkServer } from './server.js';

const port = Number(process.env['PORT'] ?? 8443);
const host = process.env['HOST'] ?? '0.0.0.0';
const roomTtlMs = Number(process.env['ROOM_TTL_MS'] ?? 10 * 60 * 1000);

const server = new SgLinkServer({
  port,
  host,
  roomTtlMs,
  log: (msg) => console.log(`[sglink] ${msg}`),
});

server.start().then(
  ({ port: actual, host: actualHost }) => {
    console.log(`SgLink server ready: http://${actualHost}:${actual}`);
    console.log(`  health : http://${actualHost}:${actual}/health`);
    console.log(`  signal : ws://${actualHost}:${actual}/signal`);
    console.log(`  relay  : ws://${actualHost}:${actual}/relay`);
  },
  (error: Error) => {
    console.error('failed to start:', error.message);
    process.exitCode = 1;
  },
);

const shutdown = async (signal: string): Promise<void> => {
  console.log(`\n${signal} received, shutting down…`);
  await server.stop();
  process.exit(0);
};

process.on('SIGINT', () => void shutdown('SIGINT'));
process.on('SIGTERM', () => void shutdown('SIGTERM'));
