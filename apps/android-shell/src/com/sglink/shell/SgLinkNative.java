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
    static native int sendMediaNative(int fd, int codec, int flags, int width, int height, long ptsMs, byte[] payload);

    static native int linkSendBattery(int fd, int level, boolean charging);

    /** Send a notification event on a link fd. */
    static native int linkSendNotification(int fd, String app, String title, String body, long postedAtMs);

    /** Send a local file over a link fd. */
    static native int linkSendFile(int fd, String path);

    /** Poll one event: "kind|number|text" or null. */
    static native String linkPoll(int fd);

    /** Close a link fd. */
    static native int linkClose(int fd);

    /** QUIC 变体：打开连接，返回链路 id。 */
    static native int linkQuicOpen(String host, int port);

    /** QUIC 握手（role 0=PC 1=phone）。 */
    static native int linkQuicHandshake(int id, int role, String deviceId, String name);

    /** QUIC 发送剪贴板文本。 */
    static native int linkQuicSendClipboard(int id, String text);

    /** QUIC 发送电量。 */
    static native int linkQuicSendBattery(int id, int level, boolean charging);

    /** QUIC 发送通知。 */
    static native int linkQuicSendNotification(int id, String app, String title, String body);

    /** QUIC 轮询事件："kind|number|text" 或 null。 */
    static native String linkQuicPoll(int id);

    /** 关闭 QUIC 链路。 */
    static native int linkQuicClose(int id);

    static native int sendChatNative(int fd, String sender, String body);

    static native int sendInputNative(int fd, int kind, float a, float b, float c, float d, long extra);

    static native int openRelayNative(String relay, String room, String deviceId, String name);

    static native int p2pListenNative(String server, String room, String deviceId, String name);
    static native String p2pPollNative(int handle);
    static native int p2pSendChatNative(int handle, String sender, String body);
    static native int p2pCloseNative(int handle);
}
