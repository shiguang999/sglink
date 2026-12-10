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
            if (kind == 5) {
                handleInput(text);
                continue;
            }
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

    /** 经中继连接（跨网串流）：返回 fd（负值失败），成功后启动轮询。 */
    public static int startViaRelay(Context context, String relay, String room,
                                    String deviceId, String name) {
        synchronized (LOCK) {
            stop();
            int fd = SgLinkNative.openRelayNative(relay, room, deviceId, name);
            if (fd < 0) return fd;
            sUseQuic = false;
            sFd = fd;
            Thread poller = new Thread(() -> pollLoop(context, fd), "sglink-relay-poll");
            poller.setDaemon(true);
            poller.start();
            sPoller = poller;
            return fd;
        }
    }

    private static volatile int sP2pHandle = -1;
    private static volatile Thread sP2pPoller;

    /** 启动 P2P 会话（打洞 + QUIC），返回会话 id（负值失败）。 */
    public static int startP2P(Context context, String server, String room, String deviceId, String name) {
        synchronized (LOCK) {
            stopP2P();
            int handle = SgLinkNative.p2pListenNative(server, room, deviceId, name);
            if (handle < 0) return handle;
            sP2pHandle = handle;
            Thread poller = new Thread(() -> p2pPollLoop(context, handle), "sglink-p2p-poll");
            poller.setDaemon(true);
            poller.start();
            sP2pPoller = poller;
            return handle;
        }
    }

    /** 停止 P2P 会话。 */
    public static void stopP2P() {
        synchronized (LOCK) {
            if (sP2pPoller != null) sP2pPoller.interrupt();
            if (sP2pHandle > 0) SgLinkNative.p2pCloseNative(sP2pHandle);
            sP2pHandle = -1;
            sP2pPoller = null;
        }
    }

    public static boolean isP2PActive() {
        return sP2pHandle > 0;
    }

    /** 通过 P2P 发送聊天。 */
    public static int sendChatP2P(String body) {
        if (sP2pHandle <= 0) return -1;
        return SgLinkNative.p2pSendChatNative(sP2pHandle, "手机", body);
    }

    private static void p2pPollLoop(Context context, int handle) {
        while (sP2pHandle == handle) {
            String event = SgLinkNative.p2pPollNative(handle);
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
            EventSink sink = sSink;
            if (kind == 4) {
                if (sink != null) sink.onEvent("chat:" + text);
                continue;
            }
            if (kind == 1) {
                // P2P 失败：交给 UI 决定是否自动回落中继
                if (sink != null) sink.onEvent("p2p-failed:" + text);
                continue;
            }
            if (kind == 6) {
                if (sink != null) sink.onEvent("p2p-ready:" + text);
                continue;
            }
            if (sink != null) sink.onEvent("p2p-event:" + text);
            Log.i(TAG, "p2p event " + kind + " " + text);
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

    /** 处理反向控制输入事件（kind=5，text 形如 "Tap { x: 1.0, y: 2.0 }" 或统一 JSON 化前的 Debug 串）。 */
    private static void handleInput(String text) {
        try {
            android.util.DisplayMetrics metrics = android.content.res.Resources.getSystem().getDisplayMetrics();
            float screenWidth = metrics.widthPixels;
            float screenHeight = metrics.heightPixels;
            if (text.startsWith("Tap")) {
                float[] values = numbers(text);
                if (values.length >= 2) {
                    // 归一化坐标（0.0–1.0）→ 屏幕像素
                    float x = values[0] <= 1.0f ? values[0] * screenWidth : values[0];
                    float y = values[1] <= 1.0f ? values[1] * screenHeight : values[1];
                    InputInjector.tap(x, y);
                }
            } else if (text.startsWith("Swipe")) {
                float[] values = numbers(text);
                if (values.length >= 4) {
                    long duration = values.length >= 5 ? (long) values[4] : 120L;
                    float fromX = values[0] <= 1.0f ? values[0] * screenWidth : values[0];
                    float fromY = values[1] <= 1.0f ? values[1] * screenHeight : values[1];
                    float toX = values[2] <= 1.0f ? values[2] * screenWidth : values[2];
                    float toY = values[3] <= 1.0f ? values[3] * screenHeight : values[3];
                    InputInjector.swipe(fromX, fromY, toX, toY, duration);
                }
            } else if (text.startsWith("Key")) {
                float[] values = numbers(text);
                if (values.length >= 1) {
                    int action = globalActionFor((int) values[0]);
                    if (action > 0) {
                        InputInjector.globalAction(action);
                    } else {
                        Log.i(TAG, "unsupported key code: " + (int) values[0]);
                    }
                }
            } else {
                Log.i(TAG, "input event: " + text);
            }
        } catch (Throwable error) {
            Log.w(TAG, "input inject failed: " + error);
        }
    }

    /** Android keycode → 无障碍全局动作。 */
    private static int globalActionFor(int keyCode) {
        switch (keyCode) {
            case 4: // KEYCODE_BACK
                return android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK;
            case 3: // KEYCODE_HOME
                return android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_HOME;
            case 187: // KEYCODE_APP_SWITCH
                return android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_RECENTS;
            case 83: // KEYCODE_NOTIFICATION
                return android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS;
            default:
                return -1;
        }
    }

    private static float[] numbers(String text) {
        String digits = text.replaceAll("[^0-9.\\-]", " ").trim();
        if (digits.isEmpty()) return new float[0];
        String[] parts = digits.split("\\s+");
        java.util.ArrayList<Float> values = new java.util.ArrayList<>();
        for (String part : parts) {
            try {
                values.add(Float.parseFloat(part));
            } catch (NumberFormatException ignored) {
                // 跳过非数字片段
            }
        }
        float[] result = new float[values.size()];
        for (int index = 0; index < values.size(); index++) {
            result[index] = values.get(index);
        }
        return result;
    }

    /** 供其他组件向 UI 报告事件。 */
    public static void sendEvent(String line) {
        EventSink sink = sSink;
        if (sink != null) sink.onEvent(line);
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
            if (kind == 5) {
                handleInput(text);
                continue;
            }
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
