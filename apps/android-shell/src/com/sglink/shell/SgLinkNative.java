// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

/** Thin JNI facade over the SgLink Rust core (libsglink_jni.so). */
final class SgLinkNative {
    static {
        System.loadLibrary("sglink_jni");
    }

    private SgLinkNative() {}

    /** Core/FFI version string. */
    static native String version();

    /** Create a device identity; returns "deviceIdHex:publicKeyHex:seedHex". */
    static native String createDevice();

    /** Restore an identity from a hex seed; returns "deviceIdHex:publicKeyHex:seedHex". */
    static native String deviceFromSeed(String seedHex);

    /** Sign hex-encoded bytes; returns 128-char hex signature. */
    static native String sign(String seedHex, String messageHex);

    /** Open a TCP interconnect link; returns fd or negative. */
    static native int linkOpen(String host, int port);

    /** Perform the Rust link handshake (role 0=PC, 1=phone). */
    static native int linkHandshake(int fd, int role, String deviceId, String name);

    /** Send a clipboard event on a link fd. */
    static native int linkSendClipboard(int fd, String text);

    /** Send a battery event on a link fd. */
    static native int linkSendBattery(int fd, int level, boolean charging);

    /** Send a notification event on a link fd. */
    static native int linkSendNotification(int fd, String app, String title, String body, long postedAtMs);

    /** Send a local file over a link fd. */
    static native int linkSendFile(int fd, String path);

    /** Poll one event: "kind|number|text" or null. */
    static native String linkPoll(int fd);

    /** Close a link fd. */
    static native int linkClose(int fd);
}
