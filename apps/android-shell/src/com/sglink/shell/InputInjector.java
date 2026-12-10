// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.GestureDescription;
import android.graphics.Path;
import android.util.Log;

/** 通过无障碍手势把 PC 端的控制事件注入到本机屏幕。 */
final class InputInjector {
    private static final String TAG = "SgLinkShell";
    private static volatile AccessibilityService service;

    private InputInjector() {}

    static void attach(AccessibilityService instance) {
        service = instance;
    }

    static void detach() {
        service = null;
    }

    static boolean ready() {
        return service != null;
    }

    /** 点击（像素坐标）。 */
    static boolean tap(float x, float y) {
        AccessibilityService target = service;
        if (target == null) return false;
        Path path = new Path();
        path.moveTo(x, y);
        GestureDescription gesture = new GestureDescription.Builder()
                .addStroke(new GestureDescription.StrokeDescription(path, 0, 50))
                .build();
        boolean ok = target.dispatchGesture(gesture, null, null);
        Log.i(TAG, "tap(" + x + ", " + y + ") => " + ok);
        return ok;
    }

    /** 滑动（像素坐标 + 时长）。 */
    static boolean swipe(float fromX, float fromY, float toX, float toY, long durationMs) {
        AccessibilityService target = service;
        if (target == null) return false;
        Path path = new Path();
        path.moveTo(fromX, fromY);
        path.lineTo(toX, toY);
        long duration = Math.max(20, Math.min(durationMs, 3000));
        GestureDescription gesture = new GestureDescription.Builder()
                .addStroke(new GestureDescription.StrokeDescription(path, 0, duration))
                .build();
        return target.dispatchGesture(gesture, null, null);
    }

    /** 返回键等系统按键（通过无障碍全局动作）。 */
    static boolean globalAction(int action) {
        AccessibilityService target = service;
        if (target == null) return false;
        boolean ok = target.performGlobalAction(action);
        Log.i(TAG, "global action " + action + " => " + ok);
        return ok;
    }
}
