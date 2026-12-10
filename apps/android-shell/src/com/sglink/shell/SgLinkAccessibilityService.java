// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.accessibilityservice.AccessibilityService;
import android.util.Log;
import android.view.accessibility.AccessibilityEvent;

/** 提供反向控制所需的无障碍服务（仅用于 PC 端手势注入）。 */
public class SgLinkAccessibilityService extends AccessibilityService {
    private static final String TAG = "SgLinkShell";

    @Override
    protected void onServiceConnected() {
        super.onServiceConnected();
        InputInjector.attach(this);
        Log.i(TAG, "无障碍服务已连接：可接收电脑端控制");
        LinkService.sendEvent("无障碍服务已连接：可接收电脑端控制");
    }

    @Override
    public void onDestroy() {
        InputInjector.detach();
        super.onDestroy();
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        // 不读取内容，只作为手势注入的执行环境
    }

    @Override
    public void onInterrupt() {}
}
