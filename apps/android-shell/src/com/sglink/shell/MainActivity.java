// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Activity;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.Button;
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

        Button link = new Button(this);
        link.setText("连接 PC (互联测试)");
        link.setOnClickListener(v -> runLink());

        output = new TextView(this);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(output);
        root.addView(identity);
        root.addView(link);
        root.addView(scroll);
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

    private void runLink() {
        new Thread(() -> {
            int fd = -1;
            try {
                fd = SgLinkNative.linkOpen("10.0.2.2", LINK_PORT);
                append("linkOpen fd=" + fd);
                if (fd < 0) return;
                int rc = SgLinkNative.linkHandshake(fd, 1, "00112233445566778899aabbccddeeff", "android-shell");
                append("handshake rc=" + rc);
                SgLinkNative.linkSendBattery(fd, 77, true);
                SgLinkNative.linkSendClipboard(fd, "hello from android shell");
                for (int i = 0; i < 20; ++i) {
                    String event = SgLinkNative.linkPoll(fd);
                    if (event != null) append("event " + event);
                    Thread.sleep(200);
                }
            } catch (Throwable err) {
                append("link error: " + err);
            } finally {
                if (fd >= 0) SgLinkNative.linkClose(fd);
            }
        }).start();
    }
}
