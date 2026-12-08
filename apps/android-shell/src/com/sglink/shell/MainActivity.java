// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Activity;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/** SgLink Android shell (M1): identity via Rust JNI + PC interconnect link test. */
public class MainActivity extends Activity {
    private static final String TAG = "SgLinkShell";
    private static final int LINK_PORT = 19222;
    private static final int QUIC_PORT = 19223;

    private TextView output;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(24, 24, 24, 24);

        Button identity = new Button(this);
        identity.setText("Rust 身份 (JNI)");
        identity.setOnClickListener(v -> runIdentity());

        EditText pcHost = new EditText(this);
        pcHost.setHint("PC IP（局域网，如 192.168.1.10）");
        pcHost.setText("10.0.2.2");

        Button link = new Button(this);
        link.setText("启动链路 (PC 19222)");
        link.setOnClickListener(v -> runLink(pcHost.getText().toString().trim()));

        Button quic = new Button(this);
        quic.setText("QUIC 连接 (UDP 19223)");
        quic.setOnClickListener(v -> runQuic(pcHost.getText().toString().trim()));

        Button clipboard = new Button(this);
        clipboard.setText("发送剪贴板");
        clipboard.setOnClickListener(v -> {
            android.content.ClipboardManager manager =
                    (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
            if (manager != null && manager.getPrimaryClip() != null
                    && manager.getPrimaryClip().getItemCount() > 0) {
                LinkService.sendClipboard(manager.getPrimaryClip().getItemAt(0).coerceToText(this).toString());
                append("sent clipboard");
            }
        });

        Button file = new Button(this);
        file.setText("发送测试文件");
        file.setOnClickListener(v -> append("sendFile rc=" + LinkService.sendTestFile(this)));

        output = new TextView(this);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(output);
        root.addView(identity);
        root.addView(pcHost);
        root.addView(link);
        root.addView(quic);
        root.addView(clipboard);
        root.addView(file);
        root.addView(scroll);
        LinkService.setSink(this::append);
        listenLocalClipboard();
        setContentView(root);

        append("SgLink Android shell ready");
    }

    private void append(String line) {
        new Handler(Looper.getMainLooper()).post(() -> {
            output.append(line + "\n");
            Log.i(TAG, line);
        });
    }

    private void runIdentity() {
        try {
            String version = SgLinkNative.version();
            String device = SgLinkNative.createDevice();
            append("ffi version: " + version);
            append("device: " + device);
            String seed = device.split(":")[2];
            append("sign: " + SgLinkNative.sign(seed, "73676c696e6b").substring(0, 32) + "...");
        } catch (Throwable err) {
            append("identity error: " + err);
        }
    }

    /** 解析 "192.168.1.10" 或 "192.168.1.10:19222"（默认 19222）。 */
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
                // 兼容无端口输入
            }
        }
        return new String[] {text, String.valueOf(defaultPort)};
    }

    private void runLink(String host) {
        new Thread(() -> {
            String[] parsed = parseHostPort(host, LINK_PORT);
            String target = parsed[0];
            int port = Integer.parseInt(parsed[1]);
            int fd = LinkService.start(this, target, port,
                    "00112233445566778899aabbccddeeff", "android-shell");
            append("link " + target + ":" + port + " fd=" + fd);
            if (fd < 0) return;
            LinkService.sendBattery(77, true);
            LinkService.sendClipboard("hello from android shell");
        }).start();
    }

    private void runQuic(String host) {
        new Thread(() -> {
            String[] parsed = parseHostPort(host, LINK_PORT);
            String target = parsed[0];
            int id = LinkService.startQuic(this, target, QUIC_PORT,
                    "00112233445566778899aabbccddeeff", "android-shell-quic");
            append("quic link " + target + ":" + QUIC_PORT + " id=" + id);
            if (id > 0) {
                LinkService.sendBattery(88, false);
                LinkService.sendClipboard("hello over QUIC from android");
            }
        }).start();
    }

    private void listenLocalClipboard() {
        android.content.ClipboardManager manager =
                (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (manager == null) return;
        manager.addPrimaryClipChangedListener(() -> {
            if (manager.getPrimaryClip() != null && manager.getPrimaryClip().getItemCount() > 0) {
                String text = manager.getPrimaryClip().getItemAt(0).coerceToText(this).toString();
                LinkService.sendClipboard(text);
            }
        });
    }
}
