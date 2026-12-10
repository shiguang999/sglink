// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;
import java.io.OutputStreamWriter;
import java.nio.charset.StandardCharsets;

/** Single background link to the PC, shared by the activity and notification listener. */
public final class LinkService {
    private static final String TAG = "SgLinkShell";
    private static final Object LOCK = new Object();
    private static volatile int sFd = -1;
    private static volatile Thread sPoller;
    private static volatile EventSink sSink;

    /** Receives formatted events for display. */
    public interface EventSink {
        void onEvent(String line);
    }

    private LinkService() {}

    public static boolean isConnected() {
        return sFd >= 0;
    }

    public static void setSink(EventSink sink) {
        sSink = sink;
    }

    private static volatile boolean sUseQuic = false;
    private static volatile int sLinkId = -1;

    /** Start a QUIC link (id-based) and poll it; returns the link id or negative. */
    public static int startQuic(Context context, String host, int port, String deviceId, String name) {
        synchronized (LOCK) {
            if (sLinkId > 0) return sLinkId;
            int id = SgLinkNative.linkQuicOpen(host, port);
            if (id <= 0) return id;
            int rc = SgLinkNative.linkQuicHandshake(id, 1, deviceId, name);
            if (rc != 0) {
                SgLinkNative.linkQuicClose(id);
                return -100 + rc;
            }
            sLinkId = id;
            sUseQuic = true;
            final Context app = context.getApplicationContext();
            Thread poller = new Thread(() -> quicPollLoop(app, id), "sglink-quic-poll");
            poller.setDaemon(true);
            poller.start();
            sPoller = poller;
            return id;
        }
    }

    private static void quicPollLoop(Context context, int id) {
        while (sLinkId == id) {
            String event = SgLinkNative.linkQuicPoll(id);
            if (event == null) {
                try {
                    Thread.sleep(150);
                } catch (InterruptedException interrupted) {
                    break;
                }
                continue;
            }
            String[] parts = event.split("\\|", 3);
            int kind = Integer.parseInt(parts[0]);
            String text = parts.length > 2 ? parts[2] : "";
            if (kind == 4) {
                // 聊天消息：sender|body
                String[] chat = text.split("\\|", 2);
                String sender = chat.length > 1 ? chat[0] : "电脑";
                String body = chat.length > 1 ? chat[1] : text;
                EventSink sink = sSink;
                if (sink != null) sink.onEvent("chat:" + sender + "|" + body);
                continue;
            }
            if (kind == 0) {
                applyClipboard(context, text);
            }
            String summary = event.length() > 120 ? event.substring(0, 120) + "..." : event;
            EventSink sink = sSink;
            if (sink != null) sink.onEvent("quic " + summary);
            Log.i(TAG, "quic event " + summary);
        }
    }

    /** Open the link and start the poll loop; returns the fd (or negative). */
    public static int start(Context context, String host, int port, String deviceId, String name) {
        synchronized (LOCK) {
            if (sFd >= 0) return sFd;
            int fd = SgLinkNative.linkOpen(host, port);
            if (fd < 0) return fd;
            int rc = SgLinkNative.linkHandshake(fd, 1, deviceId, name);
            if (rc != 0) {
                SgLinkNative.linkClose(fd);
                return -100 + rc;
            }
            sFd = fd;
            final Context app = context.getApplicationContext();
            Thread poller = new Thread(() -> pollLoop(app, fd), "sglink-link-poll");
            poller.setDaemon(true);
            poller.start();
            sPoller = poller;
            return fd;
        }
    }

    public static void stopQuic() {
        synchronized (LOCK) {
            if (sPoller != null) sPoller.interrupt();
            if (sLinkId > 0) SgLinkNative.linkQuicClose(sLinkId);
            sLinkId = -1;
            sUseQuic = false;
            sPoller = null;
        }
    }

    /** 断开当前链路（聊天/镜像等入口使用）。 */
    public static void disconnect() {
        if (sUseQuic) {
            stopQuic();
        } else {
            stop();
        }
    }

    public static void stop() {
        synchronized (LOCK) {
            if (sPoller != null) sPoller.interrupt();
            if (sFd >= 0) SgLinkNative.linkClose(sFd);
            sFd = -1;
            sPoller = null;
        }
    }

    private static void pollLoop(Context context, int fd) {
        while (sFd == fd) {
            String event = SgLinkNative.linkPoll(fd);
            if (event == null) {
                try {
                    Thread.sleep(150);
                } catch (InterruptedException interrupted) {
                    break;
                }
                continue;
            }
            String[] parts = event.split("\\|", 3);
            int kind = Integer.parseInt(parts[0]);
            String text = parts.length > 2 ? parts[2] : "";
            if (kind == 4) {
                // 聊天消息：text = sender|body
                String[] chat = text.split("\\|", 2);
                String sender = chat.length > 1 ? chat[0] : "电脑";
                String body = chat.length > 1 ? chat[1] : text;
                EventSink sink = sSink;
                if (sink != null) sink.onEvent("chat:" + sender + "|" + body);
                continue;
            }
            if (kind == 0) {
                applyClipboard(context, text);
            }
            String summary = event.length() > 120 ? event.substring(0, 120) + "..." : event;
            EventSink sink = sSink;
            if (sink != null) sink.onEvent("event " + summary);
            Log.i(TAG, "event " + summary);
        }
    }

    private static void applyClipboard(Context context, String text) {
        try {
            ClipboardManager manager = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (manager != null) {
                manager.setPrimaryClip(ClipData.newPlainText("SgLink", text));
            }
        } catch (Throwable err) {
            Log.w(TAG, "clipboard apply failed: " + err);
        }
    }

    public static void sendClipboard(String text) {
        if (sUseQuic && sLinkId > 0) {
            SgLinkNative.linkQuicSendClipboard(sLinkId, text);
        } else if (sFd >= 0) {
            SgLinkNative.linkSendClipboard(sFd, text);
        }
    }

    /** 发送一条纯文本聊天消息；返回 0 成功。 */
    public static int sendChat(String body) {
        if (sFd < 0) return -1;
        return SgLinkNative.sendChatNative(sFd, "手机", body);
    }

    /** 发送一帧镜像媒体数据（H.264 Annex-B）；返回底层发送结果，0 成功。 */
    public static int sendMedia(int codec, int flags, int width, int height, long ptsMs, byte[] payload) {
        if (sFd < 0) return -1;
        return SgLinkNative.sendMediaNative(sFd, codec, flags, width, height, ptsMs, payload);
    }

    public static void sendBattery(int level, boolean charging) {
        if (sUseQuic && sLinkId > 0) {
            SgLinkNative.linkQuicSendBattery(sLinkId, level, charging);
        } else if (sFd >= 0) {
            SgLinkNative.linkSendBattery(sFd, level, charging);
        }
    }

    public static void sendNotification(String app, String title, String body) {
        if (sFd >= 0) SgLinkNative.linkSendNotification(sFd, app, title, body, System.currentTimeMillis());
    }

    /** Send a file to the PC (path must be readable by this app). */
    public static int sendFile(String path) {
        if (sFd < 0) return -1;
        return SgLinkNative.linkSendFile(sFd, path);
    }

    /** Create a small test file in the app cache dir and send it. */
    public static int sendTestFile(Context context) {
        try {
            File file = new File(context.getCacheDir(), "android_demo.txt");
            try (FileOutputStream stream = new FileOutputStream(file)) {
                OutputStreamWriter writer = new OutputStreamWriter(stream, StandardCharsets.UTF_8);
                writer.write("android file from shell " + System.currentTimeMillis() + "\n");
                writer.flush();
            }
            return sendFile(file.getAbsolutePath());
        } catch (Throwable err) {
            Log.w(TAG, "test file failed: " + err);
            return -1;
        }
    }
}
