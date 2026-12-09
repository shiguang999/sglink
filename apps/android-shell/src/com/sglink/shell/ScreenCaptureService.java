// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.shell;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.IBinder;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Surface;
import android.view.WindowManager;

import java.nio.ByteBuffer;

/**
 * SgLink 屏幕镜像：MediaProjection 采集 → MediaCodec(H.264 硬编) → 通过互联链路发给 PC。
 *
 * <p>编码直接输出到 MediaCodec 的输入 Surface（GPU 路径，不经过 CPU 拷贝），
 * 输出 H.264 Annex-B 码流后调用 {@link LinkService#sendMedia}。
 */
public class ScreenCaptureService extends Service {
    public static final String ACTION_START = "com.sglink.shell.START_MIRROR";
    public static final String ACTION_STOP = "com.sglink.shell.STOP_MIRROR";
    public static final String EXTRA_RESULT_CODE = "result_code";
    public static final String EXTRA_RESULT_DATA = "result_data";

    private static final String TAG = "SgLinkShell";
    private static final String CHANNEL_ID = "sglink_mirror";
    private static final int FOREGROUND_ID = 42;
    private static final String MIME = MediaFormat.MIMETYPE_VIDEO_AVC;
    private static final int FRAME_RATE = 30;
    private static final int IFRAME_INTERVAL = 2;
    private static final int BIT_RATE = 4_000_000;

    private MediaProjection projection;
    private VirtualDisplay virtualDisplay;
    private MediaCodec encoder;
    private Thread drainThread;
    private volatile boolean running;
    private int width;
    private int height;
    private int densityDpi;

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) return START_NOT_STICKY;
        if (ACTION_STOP.equals(intent.getAction())) {
            stopMirror();
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_START.equals(intent.getAction())) {
            startForegroundNotification();
            final int resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, 0);
            final Intent resultData = intent.getParcelableExtra(EXTRA_RESULT_DATA);
            if (resultData == null) {
                Log.w(TAG, "屏幕录制授权数据缺失");
                stopSelf();
                return START_NOT_STICKY;
            }
            startMirror(resultCode, resultData);
        }
        return START_STICKY;
    }

    private void startForegroundNotification() {
        NotificationManager manager = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && manager != null) {
            NotificationChannel channel = new NotificationChannel(
                    CHANNEL_ID, "SgLink 屏幕镜像", NotificationManager.IMPORTANCE_LOW);
            manager.createNotificationChannel(channel);
        }
        Notification notification = new Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("SgLink 屏幕镜像")
                .setContentText("正在把手机画面发送到电脑")
                .setSmallIcon(android.R.drawable.ic_menu_camera)
                .setOngoing(true)
                .build();
        startForeground(FOREGROUND_ID, notification);
    }

    private void startMirror(int resultCode, Intent resultData) {
        if (running) return;
        WindowManager windowManager = (WindowManager) getSystemService(Context.WINDOW_SERVICE);
        DisplayMetrics metrics = new DisplayMetrics();
        windowManager.getDefaultDisplay().getRealMetrics(metrics);
        // 编码分辨率限制在 720p 以内，兼顾清晰度与带宽
        int longest = Math.max(metrics.widthPixels, metrics.heightPixels);
        double scale = longest > 1280 ? 1280.0 / longest : 1.0;
        width = (metrics.widthPixels * (int) (scale * 100)) / 100;
        height = (metrics.heightPixels * (int) (scale * 100)) / 100;
        width = (width / 2) * 2;
        height = (height / 2) * 2;
        densityDpi = metrics.densityDpi;

        try {
            MediaFormat format = MediaFormat.createVideoFormat(MIME, width, height);
            format.setInteger(MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            format.setInteger(MediaFormat.KEY_BIT_RATE, BIT_RATE);
            format.setInteger(MediaFormat.KEY_FRAME_RATE, FRAME_RATE);
            format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, IFRAME_INTERVAL);
            encoder = MediaCodec.createEncoderByType(MIME);
            encoder.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            Surface inputSurface = encoder.createInputSurface();
            encoder.start();

            MediaProjectionManager manager =
                    (MediaProjectionManager) getSystemService(Context.MEDIA_PROJECTION_SERVICE);
            projection = manager.getMediaProjection(resultCode, resultData);
            // Android 14+ 要求先注册回调，否则 createVirtualDisplay 会抛 IllegalStateException
            projection.registerCallback(new ProjectionStopCallback(this),
                    new android.os.Handler(getMainLooper()));
            virtualDisplay = projection.createVirtualDisplay(
                    "sglink-mirror", width, height, densityDpi,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    inputSurface, null, null);

            running = true;
            drainThread = new Thread(this::drainEncoder, "sglink-encoder-drain");
            drainThread.start();
            Log.i(TAG, "镜像开始：" + width + "x" + height + " @" + FRAME_RATE + "fps");
        } catch (Throwable error) {
            Log.e(TAG, "镜像启动失败: " + error, error);
            stopMirror();
            stopSelf();
        }
    }

    private void drainEncoder() {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        long frameIndex = 0;
        while (running) {
            try {
                int index = encoder.dequeueOutputBuffer(info, 10_000);
                if (index == MediaCodec.INFO_TRY_AGAIN_LATER) continue;
                if (index < 0) continue;
                ByteBuffer buffer = encoder.getOutputBuffer(index);
                if (buffer != null && info.size > 0) {
                    byte[] payload = new byte[info.size];
                    buffer.position(info.offset);
                    buffer.limit(info.offset + info.size);
                    buffer.get(payload);
                    int flags = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0 ? 1 : 0;
                    LinkService.sendMedia(1, flags, width, height,
                            info.presentationTimeUs / 1000, payload);
                    frameIndex++;
                    if (frameIndex % 60 == 0) {
                        Log.i(TAG, "已发送 " + frameIndex + " 帧镜像数据");
                    }
                }
                encoder.releaseOutputBuffer(index, false);
            } catch (Throwable error) {
                Log.w(TAG, "编码输出异常: " + error);
                break;
            }
        }
    }

    /** 供停止回调调用。 */
    void handleProjectionStop() {
        stopMirror();
    }

    private void stopMirror() {
        running = false;
        if (drainThread != null) {
            try {
                drainThread.join(500);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
            drainThread = null;
        }
        if (encoder != null) {
            try {
                encoder.stop();
            } catch (Throwable ignored) {
            }
            encoder.release();
            encoder = null;
        }
        if (virtualDisplay != null) {
            virtualDisplay.release();
            virtualDisplay = null;
        }
        if (projection != null) {
            projection.stop();
            projection = null;
        }
        Log.i(TAG, "镜像已停止");
    }

    @Override
    public void onDestroy() {
        stopMirror();
        super.onDestroy();
    }
}
