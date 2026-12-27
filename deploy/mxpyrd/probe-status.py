#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Probe an mxpyrd-server (ID/signalling/relay) with a `{"t":"status"}` frame.

The protocol is dead simple: 4-byte big-endian length + JSON frame, over a
plain TCP connection to the server's [server] listen port (9528 by default).

Usage:
    deploy/mxpyrd/probe-status.py 192.168.1.100:9528
    deploy/mxpyrd/probe-status.py 127.0.0.1:9528 --timeout 3

Exit code 0 when the server answers a status frame, 1 otherwise.
"""
import json
import socket
import struct
import sys


def probe(addr, timeout=5.0):
    host, _, port = addr.rpartition(":")
    host = host or "127.0.0.1"
    port = int(port or 9528)
    with socket.create_connection((host, port), timeout=timeout) as sock:
        payload = json.dumps({"t": "status"}).encode()
        sock.sendall(struct.pack(">I", len(payload)) + payload)
        header = b""
        while len(header) < 4:
            chunk = sock.recv(4 - len(header))
            if not chunk:
                raise RuntimeError("server closed the connection")
            header += chunk
        (length,) = struct.unpack(">I", header)
        body = b""
        while len(body) < length:
            chunk = sock.recv(length - len(body))
            if not chunk:
                raise RuntimeError("short frame")
            body += chunk
    return json.loads(body)


def main(argv):
    if len(argv) < 2 or argv[1] in ("-h", "--help"):
        print(__doc__.strip())
        return 2
    addr = argv[1]
    timeout = 5.0
    if "--timeout" in argv:
        timeout = float(argv[argv.index("--timeout") + 1])
    try:
        frame = probe(addr, timeout)
    except Exception as exc:  # noqa: BLE001 - CLI probe, report anything
        print(f"FAIL {addr}: {exc}")
        return 1
    print(f"OK   {addr}: {json.dumps(frame, ensure_ascii=False, sort_keys=True)}")
    return 0 if frame.get("t") == "status" else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
