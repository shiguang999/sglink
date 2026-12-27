// SPDX-License-Identifier: AGPL-3.0-or-later
// 桌面 Node 冒烟测试：验证 crates/platform/sglink-napi 的 NAPI 导出（鸿蒙 ArkTS 使用同一模块）。
// 用法：
//   cargo build -p sglink-napi
//   cp target/debug/libsglink_napi.dylib /tmp/sglink-napi/sglink_napi.node
//   node bindings/harmony/test-napi.js /tmp/sglink-napi/sglink_napi.node
const path = process.argv[2] || './sglink_napi.node';
const m = require(path);

console.log('version:', m.getVersion());
const host = m.createDevice();
const peer = m.createDevice();
console.log('host:', host.deviceIdHex, 'seed bytes:', host.seedHex.length / 2);
const sig = m.sign(host.seedHex, Buffer.from('hello napi').toString('hex'));
if (sig.length !== 128) throw new Error('bad signature length');
const ticket = m.issueTicket(host.seedHex, peer.deviceIdHex, 'view,control', 600, 'napi-demo');
if (!ticket.ticketIdHex || !ticket.ticketCborBase64) throw new Error('bad ticket');
if (m.deviceFromSeed(host.seedHex).deviceIdHex !== host.deviceIdHex) throw new Error('seed not stable');
console.log('ticket:', ticket.ticketIdHex, 'cbor b64 len:', ticket.ticketCborBase64.length);
// 链路 API 存在性（离线：连接失败应返回负数）
const badLink = m.linkOpen('127.0.0.1', 1);
if (!(badLink < 0)) throw new Error('expected linkOpen failure');
if (m.linkPoll(999, '/tmp') !== null) throw new Error('bad fd poll should be null');
console.log('link API: ok');
console.log('platform:', JSON.stringify(m.showPlatform()));
console.log('NAPI smoke test: ok');
