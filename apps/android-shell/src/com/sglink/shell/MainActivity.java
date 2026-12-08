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

    private void runLink(String host) {
        new Thread(() -> {
            String target = host == null || host.isEmpty() ? "10.0.2.2" : host;
            int fd = LinkService.start(this, target, LINK_PORT,
                    "00112233445566778899aabbccddeeff", "android-shell");
            append("link " + target + ":" + LINK_PORT + " fd=" + fd);
            if (fd < 0) return;
            LinkService.sendBattery(77, true);
            LinkService.sendClipboard("hello from android shell");
        }).start();
    }

    private void runQuic(String host) {
        new Thread(() -> {
            String target = host == null || host.isEmpty() ? "10.0.2.2" : host;
            int id = LinkService.startQuic(this, target, 19223,
                    "00112233445566778899aabbccddeeff", "android-shell-quic");
            append("quic link " + target + ":19223 id=" + id);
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
