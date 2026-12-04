/**
 * 浏览器控制端的开发/生产服务器。
 *
 * 做两件事：
 * 1. 静态文件（`public/`）；
 * 2. 把 TypeScript 源码在内存里打包成浏览器可加载的 ES 模块。
 *
 * 为什么不用 Vite：本项目的依赖极少（noble 库 + cbor-x 都是纯 ESM），
 * 用一个基于 esbuild 的 ~100 行打包脚本就够了，且不引入额外的构建配置面。
 */

import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { extname, join, normalize, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import * as esbuild from 'esbuild';

const here = fileURLToPath(new URL('.', import.meta.url));
const packageDir = resolve(here, '..');
const publicDir = join(packageDir, 'public');

const port = Number(process.env['PORT'] ?? 5173);
const host = process.env['HOST'] ?? '127.0.0.1';

/** MIME 类型表。 */
const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
};

/** 打包入口 → 输出文件名。 */
const BUNDLES: Record<string, string> = {
  '/app.js': 'src/app.ts',
  '/controller.js': 'src/controller.ts',
};

/** 已打包产物缓存。 */
const cache = new Map<string, string>();

/** 打包一个入口。 */
async function bundle(entry: string): Promise<string> {
  const cached = cache.get(entry);
  if (cached !== undefined) return cached;

  const result = await esbuild.build({
    entryPoints: [join(packageDir, entry)],
    bundle: true,
    format: 'esm',
    platform: 'browser',
    target: ['chrome110', 'edge110', 'safari16'],
    write: false,
    sourcemap: 'inline',
    // 协议层已无 Buffer 依赖；若将来引入 Node 内置模块，这里会明确报错，
    // 而不是在运行时才炸。
    logLevel: 'warning',
    define: {
      'process.env.NODE_ENV': '"production"',
    },
  });

  const output = result.outputFiles[0];
  if (output === undefined) throw new Error(`esbuild produced no output for ${entry}`);
  const text = output.text;
  cache.set(entry, text);
  return text;
}

const server = createServer((request, response) => {
  const url = new URL(request.url ?? '/', `http://${request.headers.host ?? 'localhost'}`);
  let pathname = decodeURIComponent(url.pathname);

  // 打包产物
  const bundleEntry = BUNDLES[pathname];
  if (bundleEntry !== undefined) {
    void bundle(bundleEntry).then(
      (text) => {
        response.writeHead(200, {
          'content-type': MIME['.js']!,
          'cache-control': 'no-store',
        });
        response.end(text);
      },
      (error: Error) => {
        response.writeHead(500, { 'content-type': 'text/plain; charset=utf-8' });
        response.end(`bundle failed: ${error.message}`);
      },
    );
    return;
  }

  if (pathname === '/') pathname = '/index.html';

  // 防路径穿越
  const target = normalize(join(publicDir, pathname));
  if (!target.startsWith(publicDir)) {
    response.writeHead(403);
    response.end('forbidden');
    return;
  }

  void readFile(target).then(
    (data) => {
      const type = MIME[extname(target)] ?? 'application/octet-stream';
      response.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
      response.end(data);
    },
    () => {
      response.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
      response.end('not found');
    },
  );
});

server.listen(port, host, () => {
  console.log(`SgLink 控制端: http://${host}:${port}`);
  console.log(`本机设备标识会显示在页面上，复制给对方即可。`);
});

const shutdown = (): void => {
  server.close(() => process.exit(0));
};
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
