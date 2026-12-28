/*
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * SgLink Android 被控端（Host）抓帧用的前台服务。
 *
 * Android 14（API 34）起，`MediaProjectionManager.getMediaProjection(resultCode, data)` 要求调用进程
 * 正有一个 `foregroundServiceType="mediaProjection"` 的前台服务在运行，否则抛
 *   java.lang.SecurityException: Media projections require a foreground service of type
 *   ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
 * （实测见 docs/ai/调研-Android被控端.md §8）。
 *
 * 本服务只存活于一次抓取期间（WP10g 起：Intent extra `frames=N`，默认 1）：`AgentActivity.onActivityResult(RESULT_OK)`
 * 里 `startForegroundService`，拿到令牌/抓完/失败/超时后 `stopSelf()`。`startForeground` 必须在 5 秒内被调用 ——
 * AgentActivity 在 startService 之前就在同一进程主线程 `new Handler(Looper.getMainLooper())` 上
 * `startForeground`（Service 与 Activity 同进程同主线程，onStartCommand 会先于前台通知检查执行）。
 */
package com.sglink.hostprobe;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

public final class CaptureService extends Service {
    private static final String CHANNEL_ID = "sglink_host_capture";
    private static final int NOTIFICATION_ID = 0x5148;
    /** 先把 FGS 在 5 秒内拉成前台（用不依赖通知渠道的最小通知），再把文案更新为「抓 N 帧」。 */
    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        try {
            int frames = 1;
            if (intent != null) {
                frames = Math.max(1, intent.getIntExtra(AgentActivity.EXTRA_FRAMES, 1));
            }
            Notification fallback = new Notification.Builder(this, CHANNEL_ID)
                    .setSmallIcon(android.R.drawable.ic_menu_camera)
                    .setContentTitle("SgLink 屏幕捕获")
                    .setContentText("被控端 HostAgent 屏幕捕获")
                    .setOngoing(true)
                    .build();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIFICATION_ID, fallback,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION);
            } else {
                startForeground(NOTIFICATION_ID, fallback);
            }
            Log.i(AgentActivity.TAG, "CaptureService started in foreground (mediaProjection), frames=" + frames);
            NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (nm != null && nm.getNotificationChannel(CHANNEL_ID) == null) {
                nm.createNotificationChannel(new NotificationChannel(
                        CHANNEL_ID, "SgLink 被控抓帧", NotificationManager.IMPORTANCE_LOW));
            }
            Notification notification = new Notification.Builder(this, CHANNEL_ID)
                    .setSmallIcon(android.R.drawable.ic_menu_camera)
                    .setContentTitle(frames > 1 ? "SgLink 正在抓取 " + frames + " 帧" : "SgLink 正在抓取一帧")
                    .setContentText("被控端 HostAgent 屏幕捕获")
                    .setOngoing(true)
                    .build();
            // 同一 NOTIFICATION_ID 更新前台通知（不再走 startForeground）。
            if (nm != null) nm.notify(NOTIFICATION_ID, notification);
        } catch (Throwable e) {
            Log.e(AgentActivity.TAG, "CaptureService.startForeground failed: " + e);
            stopSelf();
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        Log.i(AgentActivity.TAG, "CaptureService stopped");
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                stopForeground(Service.STOP_FOREGROUND_REMOVE);
            } else {
                stopForeground(true);
            }
        } catch (Throwable ignored) {
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
