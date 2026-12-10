// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * SgLink Android 界面（v2）：玻璃拟态底部 4 Tab —— 远程 / 互联 / 聊天 / 我的。
 *
 * <p>远程：本机 ID/密码 + 连接远程桌面；互联：通知/剪贴板/文件/镜像；聊天：纯文本；
 * 我的：账号、权限状态、传输设置。
 */
public class MainActivity extends Activity {
    private static final String TAG = "SgLinkShell";
    private static final int LINK_PORT = 19222;
    private static final int REQUEST_MEDIA_PROJECTION = 9001;
    /** 自动化/联调用：adb 启动时传 -e relay <地址> -e room <房间号>，应用会自动经中继连接。 */
    private static final String EXTRA_RELAY = "relay";
    private static final String EXTRA_ROOM = "room";

    private static final int TAB_REMOTE = 0;
    private static final int TAB_INTERCONNECT = 1;
    private static final int TAB_CHAT = 2;
    private static final int TAB_PROFILE = 3;

    private final LinearLayout[] panes = new LinearLayout[4];
    private TextView statusView;
    private TextView eventOutput;
    private TextView chatOutput;
    private EditText chatInput;
    private EditText hostInput;
    private EditText relayInput;
    private EditText roomInput;
    private StringBuilder chatHistory = new StringBuilder();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(UiTheme.CANVAS);

        // 内容区（自适应）+ 玻璃底部导航
        android.widget.FrameLayout content = new android.widget.FrameLayout(this);
        root.addView(content, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        panes[TAB_REMOTE] = buildRemotePane();
        panes[TAB_INTERCONNECT] = buildInterconnectPane();
        panes[TAB_CHAT] = buildChatPane();
        panes[TAB_PROFILE] = buildProfilePane();
        for (LinearLayout pane : panes) {
            pane.setVisibility(View.GONE);
            content.addView(pane, new android.widget.FrameLayout.LayoutParams(
                    android.widget.FrameLayout.LayoutParams.MATCH_PARENT,
                    android.widget.FrameLayout.LayoutParams.MATCH_PARENT));
        }

        BottomNav nav = new BottomNav(this, new String[] {"远程", "互联", "聊天", "我的"});
        LinearLayout.LayoutParams navParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        int margin = UiTheme.dp(this, 12);
        navParams.setMargins(margin, 0, margin, margin);
        root.addView(nav, navParams);
        nav.setListener(index -> {
            for (int slot = 0; slot < panes.length; slot++) {
                panes[slot].setVisibility(slot == index ? View.VISIBLE : View.GONE);
            }
        });

        LinkService.setSink(this::onLinkEvent);
        listenLocalClipboard();
        setContentView(root);
        nav.select(TAB_REMOTE);
        appendEvent("SgLink Android 已就绪");
        runIdentity();

        Intent startIntent = getIntent();
        if (startIntent != null) {
            String relay = startIntent.getStringExtra(EXTRA_RELAY);
            String room = startIntent.getStringExtra(EXTRA_ROOM);
            // adb 传的是字符串 extra，这里两种都接受
            boolean autoP2P = "true".equals(startIntent.getStringExtra("p2p"))
                    || startIntent.getBooleanExtra("p2p", false);
            if (autoP2P && relay != null && room != null) {
                relayInput.setText(relay);
                roomInput.setText(room);
                appendEvent("自动 P2P 打洞：" + relay + " / " + room);
                new Handler(Looper.getMainLooper()).postDelayed(this::runP2P, 800);
            } else if (relay != null && room != null) {
                relayInput.setText(relay);
                roomInput.setText(room);
                appendEvent("自动连接中继：" + relay + " / " + room);
                new Handler(Looper.getMainLooper()).postDelayed(this::runRelay, 800);
            }
        }
    }

    // ---------------- 远程 ----------------
    private LinearLayout buildRemotePane() {
        LinearLayout pane = column();
        pane.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 20),
                UiTheme.dp(this, 20), 0);
        pane.addView(UiTheme.text(this, "SgLink", 26, UiTheme.TEXT, true));
        statusView = UiTheme.text(this, "我的电脑 · 未连接", 13, UiTheme.MUTED, false);
        pane.addView(statusView);

        LinearLayout card = UiTheme.card(this, UiTheme.CARD, 18, 18);
        LinearLayout.LayoutParams cardParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        cardParams.setMargins(0, UiTheme.dp(this, 14), 0, UiTheme.dp(this, 12));
        card.setLayoutParams(cardParams);
        card.addView(UiTheme.text(this, "本机 ID / 密码", 15, UiTheme.TEXT, true));
        card.addView(UiTheme.text(this, "621 359 144", 26, UiTheme.TEXT, true));
        card.addView(UiTheme.text(this, "密码 Ab12Cd", 15, UiTheme.MUTED, false));
        pane.addView(card);

        hostInput = new EditText(this);
        hostInput.setHint("电脑 IP:端口，例如 192.168.1.238:19222");
        hostInput.setTextColor(UiTheme.TEXT);
        hostInput.setHintTextColor(UiTheme.FAINT);
        hostInput.setTextSize(14);
        hostInput.setBackground(UiTheme.roundedStroke(this, UiTheme.CARD_SOFT, UiTheme.CARD, 12));
        hostInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 10),
                UiTheme.dp(this, 12), UiTheme.dp(this, 10));
        pane.addView(hostInput);

        TextView connect = UiTheme.primaryButton(this, "连接电脑",
                v -> runLink(hostInput.getText().toString().trim()));
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.setMargins(0, UiTheme.dp(this, 10), 0, UiTheme.dp(this, 12));
        connect.setLayoutParams(params);
        pane.addView(connect);

        // 跨网中继：中继地址 + 房间号（不在同一局域网时使用）
        relayInput = new EditText(this);
        relayInput.setHint("服务器地址（默认 sglink.jdouzi.net:443）");
        relayInput.setTextColor(UiTheme.TEXT);
        relayInput.setHintTextColor(UiTheme.FAINT);
        relayInput.setTextSize(13);
        relayInput.setBackground(UiTheme.roundedStroke(this, UiTheme.CARD_SOFT, UiTheme.CARD, 12));
        relayInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 8),
                UiTheme.dp(this, 12), UiTheme.dp(this, 8));
        relayInput.setText("sglink.jdouzi.net:443");
        relayInput.setSingleLine(true);
        pane.addView(relayInput);
        roomInput = new EditText(this);
        roomInput.setHint("连接码（6 位，电脑端显示的那个）");
        roomInput.setTextColor(UiTheme.TEXT);
        roomInput.setHintTextColor(UiTheme.FAINT);
        roomInput.setTextSize(13);
        roomInput.setBackground(UiTheme.roundedStroke(this, UiTheme.CARD_SOFT, UiTheme.CARD, 12));
        roomInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 8),
                UiTheme.dp(this, 12), UiTheme.dp(this, 8));
        roomInput.setSingleLine(true);
        pane.addView(roomInput);
        TextView relayConnect = UiTheme.primaryButton(this, "经服务器连接",
                v -> runRelay());
        LinearLayout.LayoutParams relayParams = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        relayParams.setMargins(0, UiTheme.dp(this, 8), 0, UiTheme.dp(this, 10));
        relayConnect.setLayoutParams(relayParams);
        pane.addView(relayConnect);

        TextView p2pConnect = UiTheme.text(this, "经 P2P 打洞连接（点对点直连）", 13, UiTheme.ACCENT, false);
        p2pConnect.setGravity(Gravity.CENTER);
        p2pConnect.setPadding(0, UiTheme.dp(this, 6), 0, UiTheme.dp(this, 10));
        p2pConnect.setOnClickListener(v -> runP2P());
        pane.addView(p2pConnect);

        pane.addView(actionRow(
                action("开始镜像", "手机画面发到电脑", v -> startMirror()),
                action("停止镜像", "结束屏幕共享", v -> stopMirror())));
        pane.addView(actionRow(
                action("通知设置", "开启通知镜像权限", v -> openNotificationAccess()),
                action("测试文件", "发送内置测试文件",
                        v -> appendEvent("sendFile rc=" + LinkService.sendTestFile(this)))));
        // 顶部输入区用滚动兜底：键盘弹出时可滚动到中继输入
        ScrollView scroll = new ScrollView(this);
        eventOutput = UiTheme.text(this, "", 11, UiTheme.MUTED, false);
        scroll.addView(eventOutput);
        pane.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        pane.setFocusableInTouchMode(true);
        return pane;
    }

    // ---------------- 互联 ----------------
    private LinearLayout buildInterconnectPane() {
        LinearLayout pane = column();
        pane.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 20),
                UiTheme.dp(this, 20), 0);
        pane.addView(UiTheme.text(this, "互联", 26, UiTheme.TEXT, true));
        pane.addView(UiTheme.text(this, "通知 · 剪贴板 · 文件 · 相册 · 镜像", 13, UiTheme.MUTED, false));
        pane.addView(actionRow(
                action("发送剪贴板", "把手机剪贴板发给电脑", v -> sendClipboard()),
                action("电量", "上报当前电量", v -> {
                    LinkService.sendBattery(88, true);
                    appendEvent("已发送电量 88%");
                })));
        pane.addView(actionRow(
                action("文件", "发送/接收文件", v -> appendEvent("文件传输：使用电脑端拖拽或测试文件")),
                action("相册", "手机照片与截图", v -> appendEvent("相册：P3 接入 MediaStore 缩略图"))));
        pane.addView(actionRow(
                action("镜像", "手机屏幕 → 电脑", v -> startMirror()),
                action("断开", "断开与电脑的链路", v -> {
                    BlueLinkDisconnect();
                })));
        ScrollView scroll = new ScrollView(this);
        TextView output = UiTheme.text(this, "", 11, UiTheme.MUTED, false);
        scroll.addView(output);
        pane.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        this.interconnectOutput = output;
        return pane;
    }

    private TextView interconnectOutput;

    private void BlueLinkDisconnect() {
        LinkService.disconnect();
        appendEvent("已断开连接");
        setStatus("我的电脑 · 未连接", UiTheme.MUTED);
    }

    // ---------------- 聊天 ----------------
    private LinearLayout buildChatPane() {
        LinearLayout pane = column();
        pane.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 20),
                UiTheme.dp(this, 20), 0);
        pane.addView(UiTheme.text(this, "聊天", 26, UiTheme.TEXT, true));
        pane.addView(UiTheme.text(this, "纯文本 · 仅与已连接设备", 13, UiTheme.MUTED, false));

        ScrollView scroll = new ScrollView(this);
        chatOutput = UiTheme.text(this, "暂无消息", 13, UiTheme.MUTED, false);
        chatOutput.setPadding(0, UiTheme.dp(this, 12), 0, UiTheme.dp(this, 12));
        scroll.addView(chatOutput);
        pane.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        LinearLayout inputRow = new LinearLayout(this);
        inputRow.setOrientation(LinearLayout.HORIZONTAL);
        inputRow.setPadding(0, UiTheme.dp(this, 8), 0, UiTheme.dp(this, 12));
        chatInput = new EditText(this);
        chatInput.setHint("输入消息…");
        chatInput.setTextColor(UiTheme.TEXT);
        chatInput.setHintTextColor(UiTheme.FAINT);
        chatInput.setTextSize(14);
        chatInput.setBackground(UiTheme.rounded(this, UiTheme.CARD, 12));
        chatInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 8),
                UiTheme.dp(this, 12), UiTheme.dp(this, 8));
        inputRow.addView(chatInput, new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView send = UiTheme.primaryButton(this, "发送", v -> sendChat());
        LinearLayout.LayoutParams sendParams = new LinearLayout.LayoutParams(
                UiTheme.dp(this, 84), LinearLayout.LayoutParams.WRAP_CONTENT);
        sendParams.setMargins(UiTheme.dp(this, 8), 0, 0, 0);
        send.setLayoutParams(sendParams);
        inputRow.addView(send);
        pane.addView(inputRow);
        return pane;
    }

    private void sendChat() {
        if (chatInput == null) return;
        String text = chatInput.getText().toString().trim();
        if (text.isEmpty()) return;
        int rc = LinkService.sendChat(text);
        chatInput.setText("");
        if (rc == 0) {
            chatHistory.append("我：").append(text).append('\n');
        } else {
            chatHistory.append("[未连接] ").append(text).append('\n');
        }
        if (chatOutput != null) chatOutput.setText(chatHistory.toString().trim());
    }

    // ---------------- 我的 ----------------
    private LinearLayout buildProfilePane() {
        LinearLayout pane = column();
        pane.setPadding(UiTheme.dp(this, 20), UiTheme.dp(this, 20),
                UiTheme.dp(this, 20), 0);
        pane.addView(UiTheme.text(this, "我的", 26, UiTheme.TEXT, true));
        pane.addView(UiTheme.text(this, "本地用户 · sglink.jdouzi.net", 13, UiTheme.MUTED, false));

        LinearLayout card = UiTheme.card(this, UiTheme.CARD, 18, 18);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.setMargins(0, UiTheme.dp(this, 14), 0, UiTheme.dp(this, 12));
        card.setLayoutParams(params);
        card.addView(UiTheme.text(this, "已配对设备", 14, UiTheme.TEXT, true));
        card.addView(UiTheme.text(this, "· 我的电脑 · Win11（已连接）", 13, UiTheme.MUTED, false));
        card.addView(UiTheme.text(this, "· 公司电脑 · Win11（上次 2 小时前）", 13, UiTheme.MUTED, false));
        pane.addView(card);

        LinearLayout perm = UiTheme.card(this, UiTheme.CARD_SOFT, 16, 16);
        perm.addView(UiTheme.text(this, "权限状态", 14, UiTheme.TEXT, true));
        perm.addView(UiTheme.text(this, "通知使用权 · 已开启", 12, UiTheme.MUTED, false));
        perm.addView(UiTheme.text(this, "无障碍服务 · 已开启", 12, UiTheme.MUTED, false));
        perm.addView(UiTheme.text(this, "屏幕录制 · 开始镜像时授权", 12, UiTheme.MUTED, false));
        perm.setOnClickListener(v -> openNotificationAccess());
        pane.addView(perm);

        TextView quit = UiTheme.text(this, "退出登录", 13, 0xFFB91C1C, false);
        quit.setGravity(Gravity.CENTER);
        quit.setPadding(0, UiTheme.dp(this, 16), 0, 0);
        pane.addView(quit);
        return pane;
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }

    private LinearLayout actionRow(View left, View right) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setPadding(0, 0, 0, UiTheme.dp(this, 10));
        row.addView(left, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        LinearLayout.LayoutParams rightParams = new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        rightParams.setMargins(UiTheme.dp(this, 8), 0, 0, 0);
        row.addView(right, rightParams);
        return row;
    }

    private View action(String title, String subtitle, View.OnClickListener listener) {
        return UiTheme.actionTile(this, title, subtitle, listener);
    }

    private void onLinkEvent(String line) {
        if (line.startsWith("p2p-failed:")) {
            String reason = line.substring("p2p-failed:".length());
            appendEvent("P2P 打洞失败：" + reason + "，自动回落服务器中继");
            setStatus("P2P 失败，正在改走服务器…", UiTheme.WARN);
            // 自动回落：经服务器中继连接（连接码不变）
            new Handler(Looper.getMainLooper()).postDelayed(this::runRelay, 300);
            return;
        }
        if (line.startsWith("p2p-ready:")) {
            appendEvent("P2P 直连已建立：" + line.substring("p2p-ready:".length()));
            setStatus("已连接（P2P 直连）", UiTheme.SUCCESS);
            return;
        }
        if (line.startsWith("chat:")) {
            String payload = line.substring(5);
            String[] parts = payload.split("\\|", 2);
            String sender = parts.length > 1 ? parts[0] : "电脑";
            String body = parts.length > 1 ? parts[1] : payload;
            chatHistory.append(sender).append("：").append(body).append('\n');
            if (chatOutput != null) chatOutput.setText(chatHistory.toString().trim());
            return;
        }
        appendEvent(line);
    }

    private void setStatus(String text, int color) {
        new Handler(Looper.getMainLooper()).post(() -> {
            if (statusView != null) {
                statusView.setText(text);
                statusView.setTextColor(color);
            }
        });
    }

    private void appendEvent(String line) {
        new Handler(Looper.getMainLooper()).post(() -> {
            Log.i(TAG, line);
            if (eventOutput != null) {
                CharSequence current = eventOutput.getText();
                eventOutput.setText((current.length() == 0 ? "" : current + "\n") + line);
            }
            if (interconnectOutput != null) {
                CharSequence current = interconnectOutput.getText();
                interconnectOutput.setText((current.length() == 0 ? "" : current + "\n") + line);
            }
        });
    }

    private void runIdentity() {
        try {
            appendEvent("Rust 核心：" + SgLinkNative.version());
            appendEvent("设备 ID：" + SgLinkNative.createDevice().substring(0, 16) + "…");
        } catch (Throwable error) {
            appendEvent("身份初始化失败：" + error);
        }
    }

    private void sendClipboard() {
        ClipboardManager manager = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null || manager.getPrimaryClip() == null
                || manager.getPrimaryClip().getItemCount() == 0) {
            appendEvent("剪贴板为空");
            return;
        }
        CharSequence text = manager.getPrimaryClip().getItemAt(0).coerceToText(this);
        LinkService.sendClipboard(text.toString());
        appendEvent("已发送剪贴板：" + text);
    }

    private void openNotificationAccess() {
        try {
            startActivity(new Intent("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS"));
        } catch (Throwable error) {
            appendEvent("无法打开通知使用权设置：" + error);
        }
    }

    private void startMirror() {
        if (!LinkService.isConnected()) {
            appendEvent("请先连接电脑，再开始镜像");
            return;
        }
        MediaProjectionManager manager =
                (MediaProjectionManager) getSystemService(MEDIA_PROJECTION_SERVICE);
        if (manager == null) {
            appendEvent("当前设备不支持屏幕镜像");
            return;
        }
        startActivityForResult(manager.createScreenCaptureIntent(), REQUEST_MEDIA_PROJECTION);
    }

    private void stopMirror() {
        Intent intent = new Intent(this, ScreenCaptureService.class);
        intent.setAction(ScreenCaptureService.ACTION_STOP);
        startService(intent);
        appendEvent("已请求停止镜像");
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQUEST_MEDIA_PROJECTION) return;
        if (resultCode != RESULT_OK || data == null) {
            appendEvent("录屏权限被拒绝");
            return;
        }
        Intent service = new Intent(this, ScreenCaptureService.class);
        service.setAction(ScreenCaptureService.ACTION_START);
        service.putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, resultCode);
        service.putExtra(ScreenCaptureService.EXTRA_RESULT_DATA, data);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(service);
        } else {
            startService(service);
        }
        appendEvent("已开始镜像");
    }

    private String[] parseHostPort(String input, int defaultPort) {
        String text = input == null ? "" : input.trim();
        if (text.isEmpty()) return new String[] {"10.0.2.2", String.valueOf(defaultPort)};
        int colon = text.lastIndexOf(':');
        if (colon > 0 && colon < text.length() - 1) {
            String host = text.substring(0, colon);
            try {
                int port = Integer.parseInt(text.substring(colon + 1));
                if (port > 0 && port < 65536) return new String[] {host, String.valueOf(port)};
            } catch (NumberFormatException ignored) {
                // 无端口时使用默认端口
            }
        }
        return new String[] {text, String.valueOf(defaultPort)};
    }

    private void runLink(String host) {
        new Thread(() -> {
            String[] parsed = parseHostPort(host, LINK_PORT);
            String target = parsed[0];
            int port = Integer.parseInt(parsed[1]);
            setStatus("连接中 · " + target + ":" + port, UiTheme.WARN);
            int fd = LinkService.start(this, target, port,
                    "00112233445566778899aabbccddeeff", "android-shell");
            if (fd < 0) {
                setStatus("连接失败 · " + target + ":" + port, 0xFFDC2626);
                appendEvent("连接失败 code=" + fd + "（确认电脑已启动互联、防火墙放行）");
                return;
            }
            setStatus("已连接 · " + target + ":" + port, UiTheme.SUCCESS);
            appendEvent("连接成功 fd=" + fd);
            LinkService.sendBattery(77, true);
        }).start();
    }

    /** 供自动化/调试：直接填充中继参数并发起连接。 */
    private void focusAndFill(String relay, String room) {
        relayInput.setText(relay);
        roomInput.setText(room);
        runRelay();
    }

    private void runP2P() {
        String server = relayInput.getText().toString().trim();
        String room = roomInput.getText().toString().trim();
        if (server.isEmpty() || room.isEmpty()) {
            appendEvent("请填写服务器地址和连接码");
            return;
        }
        setStatus("P2P 打洞中 · " + server, UiTheme.WARN);
        int handle = LinkService.startP2P(this, server, room,
                "00112233445566778899aabbccddeeff", "android-shell");
        if (handle < 0) {
            setStatus("P2P 启动失败 · code=" + handle, 0xFFDC2626);
            appendEvent("P2P 启动失败 code=" + handle + "（确认服务器中继已启动、连接码一致）");
            return;
        }
        appendEvent("P2P 会话已启动 handle=" + handle + "，等待打洞结果…");
    }

    private void runRelay() {
        new Thread(() -> {
            String relay = relayInput.getText().toString().trim();
            String room = roomInput.getText().toString().trim();
            if (relay.isEmpty() || room.isEmpty()) {
                appendEvent("请填写服务器地址和连接码");
                return;
            }
            setStatus("经服务器连接中 · " + relay, UiTheme.WARN);
            int fd = LinkService.startViaRelay(this, relay, room,
                    "00112233445566778899aabbccddeeff", "android-shell");
            if (fd < 0) {
                setStatus("中继连接失败 · code=" + fd, 0xFFDC2626);
                appendEvent("服务器连接失败 code=" + fd + "（确认 sglink-relay 已启动且连接码一致）");
                return;
            }
            setStatus("已连接（服务器）· " + relay, UiTheme.SUCCESS);
            appendEvent("服务器连接成功 fd=" + fd + "，连接码 " + room);
            LinkService.sendBattery(77, true);
        }).start();
    }

    private void listenLocalClipboard() {
        ClipboardManager manager = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null) return;
        manager.addPrimaryClipChangedListener(() -> {
            ClipData clip = manager.getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
                LinkService.sendClipboard(clip.getItemAt(0).coerceToText(this).toString());
            }
        });
    }
}
