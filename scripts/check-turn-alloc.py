#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""STUN/TURN 连通性自检（只读）：做一次 TURN Allocate，打印中继地址与有效期。

用法（在服务器所在的局域网/公网机器上跑）：
    SGLINK_HOST=192.168.1.100 SGLINK_PORT=9585 python3 scripts/check-turn-alloc.py

凭据从 `POST /api/turn-credentials` 取（`ice_servers` 里 TURN 的 username/credential），
也可以用 `TURN_USER` / `TURN_PASS` 直接给。成功时退出码 0，并把 XOR-RELAYED-ADDRESS
（应当等于配置的 TURN 中继端口，默认 9586/UDP）打出来。
"""
import json
import os
import sys
import urllib.request

import hashlib, hmac, socket, struct

MAGIC = 0x2112A442
ATTR = {0x0001:'MAPPED',0x0006:'USERNAME',0x0008:'MI',0x0009:'ERRCODE',0x000A:'UNKNOWN',
        0x0012:'CHANNEL',0x0013:'LIFETIME',0x0014:'REALM',0x0015:'NONCE',0x0016:'XOR-RELAY',
        0x0017:'XOR-PEER',0x0018:'REQ-ADDR-FAMILY',0x0019:'REQ-TRANSPORT',0x001C:'XOR-MAPPED',
        0x0020:'XOR-MAPPED-ALT'}

def attr(t, v):
    pad = (4 - len(v) % 4) % 4
    return struct.pack('!HH', t, len(v)) + v + b'\x00'*pad

def parse_attrs(body):
    out, i = [], 0
    while i + 4 <= len(body):
        t, l = struct.unpack('!HH', body[i:i+4]); i += 4
        out.append((t, body[i:i+l])); i += l + (4 - l % 4) % 4
    return out

def msg(txid, typ, attrs):
    return struct.pack('!HHI', typ, len(attrs), MAGIC) + txid + attrs

def with_mi(txid, typ, attrs, key):
    m = msg(txid, typ, attrs)
    m = struct.pack('!HHI', typ, len(attrs) + 24, MAGIC) + txid + attrs
    digest = hmac.new(key, m, hashlib.sha1).digest()
    return m + attr(0x0008, digest)

def xor_addr(value):
    fam = value[1]; port = struct.unpack('!H', value[2:4])[0] ^ (MAGIC >> 16)
    ip = bytes(b ^ k for b, k in zip(value[4:8], struct.pack('!I', MAGIC)))
    return f"{'.'.join(str(b) for b in ip)}:{port}"

server = sys.argv[1] if len(sys.argv) > 1 else os.environ.get('SGLINK_HOST', '192.168.1.100')
port = int(sys.argv[2]) if len(sys.argv) > 2 else int(os.environ.get('SGLINK_PORT', '9585'))
if 'TURN_USER' in os.environ and 'TURN_PASS' in os.environ:
    user, pw = os.environ['TURN_USER'], os.environ['TURN_PASS']
else:
    request = urllib.request.Request(
        f'http://{server}:{port}/api/turn-credentials',
        data=b'{}',
        headers={'Content-Type': 'application/json'},
        method='POST',
    )
    with urllib.request.urlopen(request, timeout=8) as response:
        issued = json.load(response)
    user, pw = issued['username'], issued['password']
    print(f"[0] credentials from /api/turn-credentials: user={user} ttl={issued.get('ttl')}")
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); sock.settimeout(6)

def recv_matching(txid, tries=8):
    """收响应并按事务 ID（bytes[8:20]）匹配：coturn 会重传 401 challenge / 成功响应，
    不匹配会把重复的旧 401 误当成第二次请求的结果（曾误报 Allocate 401）。"""
    for _ in range(tries):
        data, _src = sock.recvfrom(2048)
        if len(data) >= 20 and data[8:20] == txid:
            return data
    raise TimeoutError("no TURN response matched the transaction id")

txid = os.urandom(12)
sock.sendto(msg(txid, 0x0003, attr(0x0019, bytes([17]) + b'\x00'*3)), (server, port))
data = recv_matching(txid)
typ, ln = struct.unpack('!HH', data[0:4])
attrs = parse_attrs(data[20:20+ln])
realm = next((v.decode() for t, v in attrs if t == 0x0014), None)
nonce = next((v for t, v in attrs if t == 0x0015), None)
err = next((v for t, v in attrs if t == 0x0009), None)
code = None
if err:
    code = err[2] * 100 + err[3]
print(f"[1] first response type=0x{typ:04x} err={code} realm={realm!r} nonce_len={len(nonce or b'')}")
if not realm or not nonce:
    print("no realm/nonce → give up"); sys.exit(1)
key = hashlib.md5(f"{user}:{realm}:{pw}".encode()).digest()
txid2 = os.urandom(12)
attrs2 = (attr(0x0019, bytes([17]) + b'\x00'*3) + attr(0x0006, user.encode())
          + attr(0x0014, realm.encode()) + attr(0x0015, nonce))
sock.sendto(with_mi(txid2, 0x0003, attrs2, key), (server, port))
data = recv_matching(txid2)
typ, ln = struct.unpack('!HH', data[0:4]); attrs = parse_attrs(data[20:20+ln])
err = next((v for t, v in attrs if t == 0x0009), None)
if err:
    print(f"[2] Allocate FAILED code={err[2]*100+err[3]}")
    sys.exit(2)
relayed = next((xor_addr(v) for t, v in attrs if t == 0x0016), None)
lifetime = next((struct.unpack('!I', v)[0] for t, v in attrs if t == 0x000D), None)
print(f"[2] Allocate OK type=0x{typ:04x} relayed={relayed} lifetime={lifetime}s")
if not relayed:
    print("missing XOR-RELAYED-ADDRESS"); sys.exit(3)
