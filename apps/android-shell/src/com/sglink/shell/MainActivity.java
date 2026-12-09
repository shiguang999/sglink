// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.graphics.Color;
import android.os.Bundle;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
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
 * SgLink Android 界面（按 docs/design/mockups/04-android-home 重设计）。
 *
 * <p>P1 范围：设备卡片 + 链接填写 + 互联（剪贴板/通知/文件/电量）+ 日志面板。
 * 镜像画面与远控在 P2 接入 MediaProjection 后启用。
 */
public class MainActivity extends Activity {
    private static final String TAG = "SgLinkShell";
    private static final int LINK_PORT = 19222;

    private TextView statusView;
    private TextView eventOutput;
    private EditText hostInput;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(UiTheme.CANVAS);

        root.addView(buildHeader());
        root.addView(buildDeviceCard());
        root.addView(buildConnectRow());
        root.addView(buildActions());
        root.addView(buildLogPanel(), new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        LinkService.setSink(this::append);
        listenLocalClipboard();
        setContentView(root);

        append("SgLink Android 已就绪");
        runIdentity();
    }

    private View buildHeader() {
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.VERTICAL);
        int pad = UiTheme.dp(this, 20);
        header.setPadding(pad, pad, pad, UiTheme.dp(this, 8));
        TextView title = UiTheme.text(this, "SgLink", 26, UiTheme.TEXT, true);
        header.addView(title);
        statusView = UiTheme.text(this, "我的电脑 · 未连接", 13, UiTheme.MUTED, false);
        header.addView(statusView);
        return header;
    }

    private View buildDeviceCard() {
        LinearLayout card = UiTheme.card(this, UiTheme.CARD, 18, 18);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        int margin = UiTheme.dp(this, 16);
        params.setMargins(margin, margin, margin, UiTheme.dp(this, 8));
        card.setLayoutParams(params);

        TextView name = UiTheme.text(this, "我的电脑 · Windows / Linux", 16, UiTheme.TEXT, true);
        card.addView(name);
        TextView state = UiTheme.text(this, "● 未连接 · 局域网优先", 12, UiTheme.MUTED, false);
        state.setPadding(0, UiTheme.dp(this, 4), 0, UiTheme.dp(this, 10));
        card.addView(state);
        card.addView(UiTheme.primaryButton(this, "开始镜像（发送手机画面）", v -> startMirror()));
        TextView stopMirror = UiTheme.text(this, "停止镜像", 12, UiTheme.MUTED, false);
        stopMirror.setGravity(Gravity.CENTER);
        stopMirror.setPadding(0, UiTheme.dp(this, 8), 0, 0);
        stopMirror.setOnClickListener(v -> stopMirror());
        card.addView(stopMirror);
        return card;
    }

    private View buildConnectRow() {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.VERTICAL);
        int pad = UiTheme.dp(this, 16);
        row.setPadding(pad, 0, pad, UiTheme.dp(this, 8));

        hostInput = new EditText(this);
        hostInput.setHint("电脑 IP:端口，例如 192.168.1.238:19222");
        hostInput.setTextColor(UiTheme.TEXT);
        hostInput.setHintTextColor(UiTheme.FAINT);
        hostInput.setTextSize(14);
        hostInput.setBackground(UiTheme.roundedStroke(this, UiTheme.CARD_SOFT, UiTheme.CARD, 12));
        hostInput.setPadding(UiTheme.dp(this, 12), UiTheme.dp(this, 10),
                UiTheme.dp(this, 12), UiTheme.dp(this, 10));
        row.addView(hostInput);

        TextView connect = UiTheme.primaryButton(this, "连接电脑（互联）",
                v -> runLink(hostInput.getText().toString().trim()));
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.setMargins(0, UiTheme.dp(this, 10), 0, 0);
        connect.setLayoutParams(params);
        row.addView(connect);
        return row;
    }

    private View buildActions() {
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        int pad = UiTheme.dp(this, 16);
        column.setPadding(pad, 0, pad, 0);

        LinearLayout row1 = new LinearLayout(this);
        row1.setOrientation(LinearLayout.HORIZONTAL);
        row1.addView(action("发送剪贴板", "把手机剪贴板发给电脑", v -> sendClipboard()), weight());
        row1.addView(action("电量", "上报当前电量", v -> {
            LinkService.sendBattery(88, true);
            append("已发送电量 88%");
        }), weight());
        column.addView(row1);

        LinearLayout row2 = new LinearLayout(this);
        row2.setOrientation(LinearLayout.HORIZONTAL);
        row2.addView(action("测试文件", "发送内置测试文件", v ->
                append("sendFile rc=" + LinkService.sendTestFile(this))), weight());
        row2.addView(action("通知设置", "开启通知镜像权限", v -> openNotificationAccess()), weight());
        LinearLayout.LayoutParams row2Params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        row2Params.setMargins(0, UiTheme.dp(this, 10), 0, UiTheme.dp(this, 10));
        row2.setLayoutParams(row2Params);
        column.addView(row2);
        return column;
    }

    private View action(String title, String subtitle, View.OnClickListener listener) {
        LinearLayout tile = UiTheme.actionTile(this, title, subtitle, listener);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        params.setMargins(UiTheme.dp(this, 4), 0, UiTheme.dp(this, 4), 0);
        tile.setLayoutParams(params);
        return tile;
    }

    private LinearLayout.LayoutParams weight() {
        return new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
    }

    private View buildLogPanel() {
        LinearLayout panel = UiTheme.card(this, UiTheme.CARD_SOFT, 14, 18);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f);
        int margin = UiTheme.dp(this, 16);
        params.setMargins(margin, 0, margin, margin);
        panel.setLayoutParams(params);

        TextView header = UiTheme.text(this, "互联事件", 13, UiTheme.TEXT, true);
        header.setPadding(0, 0, 0, UiTheme.dp(this, 6));
        panel.addView(header);

        eventOutput = UiTheme.text(this, "", 11, UiTheme.MUTED, false);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(eventOutput);
        panel.addView(scroll, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        return panel;
    }

    private static final int REQUEST_MEDIA_PROJECTION = 9001;

    private void startMirror() {
        if (!LinkService.isConnected()) {
            append("请先点击「连接电脑（互联）」，再开始镜像");
            return;
        }
        MediaProjectionManager manager =
                (MediaProjectionManager) getSystemService(MEDIA_PROJECTION_SERVICE);
        if (manager == null) {
            append("当前设备不支持屏幕镜像");
            return;
        }
        try {
            startActivityForResult(manager.createScreenCaptureIntent(), REQUEST_MEDIA_PROJECTION);
        } catch (Throwable error) {
            append("无法请求录屏权限：" + error);
        }
    }

    private void stopMirror() {
        Intent intent = new Intent(this, ScreenCaptureService.class);
        intent.setAction(ScreenCaptureService.ACTION_STOP);
        startService(intent);
        append("已请求停止镜像");
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQUEST_MEDIA_PROJECTION) return;
        if (resultCode != RESULT_OK || data == null) {
            append("录屏权限被拒绝（镜像无法开始）");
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
        append("已开始镜像：正在把手机画面发送到电脑");
    }

    private void openNotificationAccess() {
        try {
            startActivity(new Intent("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS"));
        } catch (Throwable error) {
            append("无法打开通知使用权设置：" + error);
        }
    }

    private void setStatus(String text, int color) {
        new Handler(Looper.getMainLooper()).post(() -> {
            if (statusView != null) {
                statusView.setText(text);
                statusView.setTextColor(color);
            }
        });
    }

    private void append(String line) {
        new Handler(Looper.getMainLooper()).post(() -> {
            if (eventOutput == null) return;
            CharSequence current = eventOutput.getText();
            String prefix = current.length() == 0 ? "" : current + "\n";
            eventOutput.setText(prefix + line);
            Log.i(TAG, line);
        });
    }

    private void runIdentity() {
        try {
            String version = SgLinkNative.version();
            String device = SgLinkNative.createDevice();
            append("Rust 核心版本：" + version);
            append("本机设备 ID：" + device.substring(0, 16) + "…");
        } catch (Throwable error) {
            append("身份初始化失败：" + error);
        }
    }

    private void sendClipboard() {
        ClipboardManager manager = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null || manager.getPrimaryClip() == null
                || manager.getPrimaryClip().getItemCount() == 0) {
            append("剪贴板为空");
            return;
        }
        CharSequence text = manager.getPrimaryClip().getItemAt(0).coerceToText(this);
        LinkService.sendClipboard(text.toString());
        append("已发送剪贴板：" + text);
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
                // 无端口输入时走默认端口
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
                setStatus("连接失败 · " + target + ":" + port, Color.parseColor("#DC2626"));
                append("连接失败 code=" + fd + "（请确认电脑已启动互联监听、防火墙已放行）");
                return;
            }
            setStatus("已连接 · " + target + ":" + port, UiTheme.SUCCESS);
            append("连接成功 fd=" + fd);
            LinkService.sendBattery(77, true);
            LinkService.sendClipboard("hello from android shell");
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
