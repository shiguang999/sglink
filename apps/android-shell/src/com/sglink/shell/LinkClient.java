// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Minimal PC link client over TCP using the SgLink interconnect frame format:
 * `uleb128(len) || CBOR` where CBOR is `{"t":"Event","b":...}` style
 * (serde externally-tagged enum). Only clipboard text notifications are
 * produced here; the Rust shell handles the full event set.
 */
public final class LinkClient implements AutoCloseable {
    private final Socket socket;
    private final DataInputStream in;
    private final OutputStream out;
    private final AtomicBoolean running = new AtomicBoolean(true);

    private LinkClient(Socket socket) throws IOException {
        this.socket = socket;
        this.in = new DataInputStream(new BufferedInputStream(socket.getInputStream()));
        this.out = new BufferedOutputStream(socket.getOutputStream());
    }

    public static LinkClient connect(String host, int port, int timeoutMs) throws IOException {
        Socket socket = new Socket();
        socket.connect(new InetSocketAddress(host, port), timeoutMs);
        socket.setTcpNoDelay(true);
        return new LinkClient(socket);
    }

    /** Send clipboard text as an interconnect event. */
    public void sendClipboard(String text) throws IOException {
        byte[] body = cborClipboardEvent(text);
        writeFrame(body);
    }

    /** Read one frame and return a short description (or null on close). */
    public String readFrameDescription() throws IOException {
        int first = in.read();
        if (first < 0) return null;
        int len = first & 0x7f;
        int shift = 7;
        int b = first;
        while ((b & 0x80) != 0) {
            b = in.read();
            if (b < 0) throw new EOFException("truncated frame prefix");
            len |= (b & 0x7f) << shift;
            shift += 7;
        }
        byte[] payload = new byte[len];
        in.readFully(payload);
        return "frame(" + len + " bytes) head=" + new String(payload, 0, Math.min(24, len), StandardCharsets.ISO_8859_1);
    }

    /** Frame writer used by tests and the shell. */
    void writeFrame(byte[] body) throws IOException {
        int len = body.length;
        // uleb128 prefix
        do {
            int byteValue = len & 0x7f;
            len >>>= 7;
            if (len != 0) byteValue |= 0x80;
            out.write(byteValue);
        } while (len != 0);
        out.write(body);
        out.flush();
    }

    static byte[] cborClipboardEvent(String text) {
        byte[] utf8 = text.getBytes(StandardCharsets.UTF_8);
        // {"t": "Event", "b": {"ClipboardText": "..."}}  (externally tagged)
        byte[] head = new byte[] {
            (byte) 0xa2,                                    // map(2)
            0x61, 't', 0x65, 'E', 'v', 'e', 'n', 't',       // "t": "Event"
            0x61, 'b', (byte) 0xa1, 0x6d,                   // "b": map(1) "ClipboardText"
            'C', 'l', 'i', 'p', 'b', 'o', 'a', 'r', 'd', 'T', 'e', 'x', 't'
        };
        byte[] lenPrefix;
        int n = utf8.length;
        if (n < 24) {
            lenPrefix = new byte[] { (byte) (0x60 + n) };
        } else if (n < 256) {
            lenPrefix = new byte[] { 0x78, (byte) n };
        } else {
            lenPrefix = new byte[] { 0x79, (byte) (n >> 8), (byte) n };
        }
        byte[] body = new byte[head.length + lenPrefix.length + utf8.length];
        System.arraycopy(head, 0, body, 0, head.length);
        System.arraycopy(lenPrefix, 0, body, head.length, lenPrefix.length);
        System.arraycopy(utf8, 0, body, head.length + lenPrefix.length, utf8.length);
        return body;
    }

    public boolean isRunning() {
        return running.get();
    }

    @Override
    public void close() throws IOException {
        running.set(false);
        socket.close();
    }
}
