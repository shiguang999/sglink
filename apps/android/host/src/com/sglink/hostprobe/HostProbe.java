/*
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * SgLink Android 被控端（Host）JNI 探针。
 *
 * 编译方式（见 scripts/android-host-probe.sh）：
 *   javac -cp $ANDROID_HOME/platforms/android-36/android.jar -d classes HostProbe.java
 *   d8 --min-api 26 --output dex classes/com/sglink/hostprobe/HostProbe.class
 * 产物 classes.dex 在运行时由 Rust 侧用 InMemoryDexClassLoader（挂在
 * application ClassLoader 之下）加载 —— APK 的 hasCode 仍为 false。
 *
 * 这个类只做 SDK 级「能力探测」与 Intent 构造，不碰 MediaProjection 的授权结果：
 *   1) probe()        : 确认系统 android.media.* 类在 NativeActivity 线程能被 FindClass 找到；
 *   2) captureIntent(): 用 MediaProjectionManager.createScreenCaptureIntent() 拿到授权 Intent，
 *                      IPC 回传（Parcel 编解码）给 Rust 侧 startActivityForResult ——
 *                      这条路不把 Projection 对象带回 Rust，绕开「跨 ClassLoader 的类型转换」。
 *   3) requestedSetup(): 反射查当前应用在系统里「被需要」的无障碍服务的组件名，
 *                      只用于探测（本应用没有 AccessibilityService 声明 → 预期为空）。
 */
package com.sglink.hostprobe;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.media.projection.MediaProjectionManager;
import android.text.TextUtils;

public final class HostProbe {
    private HostProbe() {}

    /** 返回媒体投影管理器的类名；FindClass 失败会抛 NoClassDefFoundError，由 JNI 侧翻译成错误。 */
    public static String probe() {
        return MediaProjectionManager.class.getName();
    }

    /** 调 createScreenCaptureIntent()，把 Intent 经 Parcel 序列化成 byte[] 返回（Rust 侧再读回）。 */
    public static byte[] captureIntent(Context context) {
        MediaProjectionManager manager =
                (MediaProjectionManager) context.getSystemService(Context.MEDIA_PROJECTION_SERVICE);
        if (manager == null) {
            return null;
        }
        Intent intent = manager.createScreenCaptureIntent();
        if (intent == null) {
            return null;
        }
        android.os.Parcel parcel = android.os.Parcel.obtain();
        try {
            intent.writeToParcel(parcel, 0);
            return parcel.marshall();
        } finally {
            parcel.recycle();
        }
    }

    /** 反射查 Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES 里与本应用包名匹配的服务组件（只读探测）。 */
    public static String requestedSetup(Activity activity) {
        String enabled = android.provider.Settings.Secure.getString(
                activity.getContentResolver(),
                android.provider.Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
        if (TextUtils.isEmpty(enabled)) {
            return "";
        }
        String pkg = activity.getPackageName();
        StringBuilder out = new StringBuilder();
        for (String entry : enabled.split(":")) {
            ComponentName cn = ComponentName.unflattenFromString(entry);
            if (cn != null && pkg.equals(cn.getPackageName())) {
                if (out.length() > 0) out.append(',');
                out.append(cn.flattenToShortString());
            }
        }
        return out.toString();
    }
}
