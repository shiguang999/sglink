// SPDX-License-Identifier: AGPL-3.0-or-later
// 鸿蒙/Node NAPI 链路 E2E：连接 PC 端 link_probe listener，做握手 + 事件/文件收互。
// 用法：
//   ./target/release/examples/link_probe listen 19223 /tmp/napi-recv &
//   node bindings/harmony/test-link.js target/debug/libsglink_napi.dylib
const fs = require('fs');
const path = require('path');
const modulePath = process.argv[2] || './sglink_napi.node';
const m = require(modulePath);

const dir = fs.mkdtempSync('/tmp/napi-link-');
const file = path.join(dir, 'napi_to_pc.txt');
fs.writeFileSync(file, `napi file ${Date.now()}\n`);

const id = m.linkOpen('127.0.0.1', 19223);
console.log('linkOpen id:', id);
if (id <= 0) throw new Error('linkOpen failed');
const rc = m.linkHandshake(id, 1, '00112233445566778899aabbccddeeff', 'harmony-napi');
console.log('handshake rc:', rc);
if (rc !== 0) throw new Error('handshake failed');
console.log('sendBattery rc:', m.linkSendBattery(id, 55, true));
console.log('sendClipboard rc:', m.linkSendClipboard(id, 'clipboard from NAPI'));
console.log('sendNotification rc:', m.linkSendNotification(id, 'harmony', 'NAPI notification', 'hello from ArkTS module'));
console.log('sendFile rc:', m.linkSendFile(id, file));

const deadline = Date.now() + 8000;
let events = 0;
while (Date.now() < deadline && events < 6) {
    const item = m.linkPoll(id, dir);
    if (item) {
        events += 1;
        console.log('poll:', item.length > 120 ? item.slice(0, 120) + '...' : item);
    } else {
        // 简单退避，避免忙等
        const wait = Date.now() + 150;
        while (Date.now() < wait) {}
    }
}
m.linkClose(id);
console.log('NAPI link E2E: ok, events =', events);
