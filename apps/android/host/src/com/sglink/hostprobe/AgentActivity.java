/*
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * SgLink Android 被控端（Host）HostAgent 透明 Activity。
 *
 * 为什么需要它：应用入口是 `android.app.NativeActivity`（android-activity 0.6 的 Java glue），
 * 该 crate 没有 `onActivityResult` 回调，Rust 侧拿了系统授权框的 resultCode/data 也没有入口。
 * 这里用系统自己的 Activity 机制承接结果：Rust 用 `startActivity(Intent(ctx, AgentActivity.class))`
 * 拉起本类，本类 `onCreate` 里 `startActivityForResult(createScreenCaptureIntent(), 1)`，
 * 系统把授权结果回给本类的 `onActivityResult`。
 *
 * 关键约束：系统用 **app 默认 ClassLoader** 实例化 Manifest 里声明的 Activity，看不到
 * `InMemoryDexClassLoader` 加载的类。因此 Gradle 把 `apps/android/host/src` 一起编进 APK 的
 * classes.dex（`hasCode=true`，见 apps/android/gradle/build.gradle.kts 的 `main.java.srcDirs`）。
 * 同一个源目录仍由 scripts/android-host-probe.sh 编出一份 DEX 供 Rust 侧
 * `InMemoryDexClassLoader` 做探针（HostProbe 只做探测/Intent 构造，不依赖 app ClassLoader）。
 *
 * 流程（task-53 / WP10e）：
 *   onCreate → 写状态 starting → startActivityForResult(MediaProjection consent)
 *   onActivityResult → RESULT_OK? → MediaProjectionManager.getMediaProjection(resultCode, data)
 *     → registerCallback（API 34+ 必需）→ ImageReader.newInstance(w, h, RGBA_8888, 2)
 *     → createVirtualDisplay("SgLinkHostAgent", w, h, dpi, reader.getSurface(), ...)
 *     → 轮询 acquireLatestImage 直到拿到第一帧（≤ 3 秒）→ 读 planes[0] 按 rowStride 拷行 → PNG
 *     → 写 filesDir/host_frame.png + host_capture.json → Log.i("SgLinkHostAgent", ...)
 *     → 停 display / projection / reader，finish()。
 *   只抓一帧：无编码、无网络、无输入注入。失败/取消都写状态文件与日志，不崩溃。
 */
package com.sglink.hostprobe;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.WindowManager;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

public final class AgentActivity extends Activity {
    /** 显式无参构造器（由系统用 app ClassLoader 实例化；同时确保构造器出现在 DEX 里）。 */
    public AgentActivity() {}

    public static final String TAG = "SgLinkHostAgent";
    private static final int REQ_CAPTURE = 0x5148;
    private static final String FRAME_NAME = "host_frame.png";
    private static final String STATE_NAME = "host_capture.json";
    private static final long FIRST_FRAME_TIMEOUT_MS = 3000;
    private static final long POLL_MS = 50;
    /** 非黑阈值：任一通道 > 16 记作「有内容」。 */
    private static final int NON_BLACK_LEVEL = 16;

    private int lastResultCode = RESULT_CANCELED;
    private Intent lastResultData;
    private MediaProjection projection;
    private VirtualDisplay display;
    private ImageReader reader;
    private HandlerThread thread;
    private Handler handler;
    private int width;
    private int height;
    private int density;
    private boolean done;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Log.i(TAG, "onCreate: AgentActivity (transparent) pid=" + android.os.Process.myPid());
        writeState("starting", "AgentActivity.onCreate");
        Thread t = new Thread(this::requestConsent, "sglink-host-agent-consent");
        t.start();
    }

    private void requestConsent() {
        try {
            MediaProjectionManager manager =
                    (MediaProjectionManager) getSystemService(Context.MEDIA_PROJECTION_SERVICE);
            if (manager == null) {
                fail("MediaProjectionManager 不可用");
                return;
            }
            Intent intent = manager.createScreenCaptureIntent();
            Log.i(TAG, "startActivityForResult(createScreenCaptureIntent, req=" + REQ_CAPTURE + ")");
            startActivityForResult(intent, REQ_CAPTURE);
        } catch (Throwable e) {
            fail("请求授权异常: " + e);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQ_CAPTURE) {
            return;
        }
        Log.i(TAG, "onActivityResult: resultCode=" + resultCode + " data=" + (data != null));
        lastResultCode = resultCode;
        lastResultData = data;
        if (resultCode != RESULT_OK || data == null) {
            String why = resultCode == RESULT_CANCELED ? "用户取消授权 (RESULT_CANCELED)" : ("授权失败 resultCode=" + resultCode);
            fail(why);
            return;
        }
        writeState("authorized", "onActivityResult RESULT_OK");
        // 不能在这里阻塞主线程等 CaptureService：startForegroundService 的启动/回调都在主线程消息队列里，
        // 阻塞会让服务 10s 内无法 startForeground（ForegroundServiceDidNotStartInTimeException，实测），
        // 也会卡死授权框返回流程。改为「先 startForegroundService，再 postDelayed 一小段后继续」：
        // 期间主线程回到消息循环，服务先 startForeground，随后才调用 getMediaProjection。
        // （即使服务真没起来，getMediaProjection 抛 SecurityException 会被下面 catch → fail() 清理，不崩。）
        startCaptureService();
        new Handler(getMainLooper()).postDelayed(this::acquireTokenAndCapture, 250);
    }

    /** 前台服务已启动（或等待窗口已过）后调用：拿 MediaProjection 令牌 → 采集。 */
    private void acquireTokenAndCapture() {
        if (done) return;
        int rc = lastResultCode;
        Intent data = lastResultData;
        try {
            MediaProjectionManager manager =
                    (MediaProjectionManager) getSystemService(Context.MEDIA_PROJECTION_SERVICE);
            projection = manager.getMediaProjection(rc, data);
            if (projection == null) {
                fail("getMediaProjection 返回 null");
                return;
            }
            Log.i(TAG, "MediaProjection token acquired (getMediaProjection ok)");
            thread = new HandlerThread("sglink-host-agent-capture");
            thread.start();
            handler = new Handler(thread.getLooper());
            projection.registerCallback(callback, handler);
            startCapture();
        } catch (Throwable e) {
            fail("采集启动异常: " + e);
        }
    }

    private final MediaProjection.Callback callback = new MediaProjection.Callback() {
        @Override
        public void onStop() {
            Log.i(TAG, "MediaProjection.Callback.onStop");
        }
    };

    private void startCapture() {
        DisplayMetrics dm = new DisplayMetrics();
        WindowManager wm = (WindowManager) getSystemService(Context.WINDOW_SERVICE);
        wm.getDefaultDisplay().getRealMetrics(dm);
        width = dm.widthPixels;
        height = dm.heightPixels;
        density = dm.densityDpi;
        if (width <= 0 || height <= 0) {
            fail("显示尺寸无效: " + width + "x" + height);
            return;
        }
        // ImageReader 的 RGBA_8888 就是内存中的 RGBA 字节序（API 26+ 的 PixelFormat.RGBA_8888 常量）。
        reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 2);
        display = projection.createVirtualDisplay(
                "SgLinkHostAgent", width, height, density,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                reader.getSurface(), null, handler);
        if (display == null) {
            fail("createVirtualDisplay 返回 null");
            return;
        }
        Log.i(TAG, "VirtualDisplay created: " + width + "x" + height + " dpi=" + density);
        writeState("capturing", "VirtualDisplay created, waiting first frame");
        handler.postDelayed(this::timeout, FIRST_FRAME_TIMEOUT_MS);
        pollFirstFrame();
    }

    private void timeout() {
        if (!done) {
            fail("VirtualDisplay 已创建但 " + FIRST_FRAME_TIMEOUT_MS + "ms 内未拿到帧（ImageReader 无图像）");
        }
    }

    private void pollFirstFrame() {
        if (done) return;
        Image image = null;
        try {
            image = reader.acquireLatestImage();
        } catch (Throwable e) {
            fail("acquireLatestImage 异常: " + e);
            return;
        }
        if (image == null) {
            handler.postDelayed(this::pollFirstFrame, POLL_MS);
            return;
        }
        try {
            saveFrame(image);
        } catch (Throwable e) {
            fail("抓帧/编码异常: " + e);
        } finally {
            image.close();
        }
    }

    private void saveFrame(Image image) throws Exception {
        Image.Plane plane = image.getPlanes()[0];
        ByteBuffer buf = plane.getBuffer();
        int pixelStride = plane.getPixelStride();
        int rowStride = plane.getRowStride();
        int w = image.getWidth();
        int h = image.getHeight();
        int[] pixels = new int[w * h];
        int nonBlack = 0;
        long checksum = 0;
        long channelSum = 0;
        byte[] row = new byte[rowStride];
        // ImageReader RGBA_8888 的 buffer 是 R,G,B,A 字节序；按 rowStride 逐行读，按 pixelStride 取像素。
        for (int y = 0; y < h; y++) {
            int off = y * rowStride;
            if (off >= buf.limit()) break; // 最后一行可能没有完整的 rowStride（无行尾填充）
            buf.position(off);
            int n = Math.min(rowStride, buf.limit() - off);
            buf.get(row, 0, n);
            for (int x = 0; x < w; x++) {
                int o = x * pixelStride;
                int r = row[o] & 0xFF;
                int g = row[o + 1] & 0xFF;
                int b = row[o + 2] & 0xFF;
                int a = row[o + 3] & 0xFF;
                pixels[y * w + x] = (a << 24) | (r << 16) | (g << 8) | b;
                if (r > NON_BLACK_LEVEL || g > NON_BLACK_LEVEL || b > NON_BLACK_LEVEL) nonBlack++;
                channelSum += r + g + b;
                if ((y % 64 == 0) && (x % 16 == 0)) checksum = checksum * 31 + (r * 3 + g * 5 + b * 7);
            }
        }
        Bitmap bmp = Bitmap.createBitmap(pixels, w, h, Bitmap.Config.ARGB_8888);
        ByteArrayOutputStream pngBytes = new ByteArrayOutputStream();
        boolean ok = bmp.compress(Bitmap.CompressFormat.PNG, 100, pngBytes);
        bmp.recycle();
        if (!ok) {
            fail("Bitmap.compress PNG 失败");
            return;
        }
        byte[] png = pngBytes.toByteArray();
        File out = new File(getFilesDir(), FRAME_NAME);
        try (FileOutputStream fos = new FileOutputStream(out)) {
            fos.write(png);
        }
        String detail = String.format(Locale.US,
                "png_bytes=%d rowStride=%d pixelStride=%d non_black=%d avg_rgb=%.1f sample_checksum=%d path=%s",
                png.length, rowStride, pixelStride, nonBlack,
                (double) channelSum / (3.0 * w * h), checksum, out.getAbsolutePath());
        Log.i(TAG, "frame captured: " + w + "x" + h + " " + detail);
        writeOk(w, h, png.length, nonBlack, rowStride, pixelStride, (double) channelSum / (3.0 * w * h), checksum, out.getAbsolutePath());
        finishWith("ok");
    }

    private void fail(String reason) {
        if (done) return;
        Log.e(TAG, "capture failed: " + reason);
        writeState("failed", reason);
        finishWith("failed");
    }

    private void finishWith(String status) {
        done = true;
        try {
            if (handler != null) handler.removeCallbacksAndMessages(null);
            if (display != null) display.release();
            if (projection != null) projection.stop();
            if (reader != null) reader.close();
            if (thread != null) thread.quitSafely();
        } catch (Throwable e) {
            Log.w(TAG, "cleanup: " + e);
        }
        display = null;
        projection = null;
        reader = null;
        stopCaptureService();
        Log.i(TAG, "finished: status=" + status);
        runOnUiThread(() -> {
            try {
                setResult(status.equals("ok") ? RESULT_OK : RESULT_CANCELED);
                finish();
            } catch (Throwable e) {
                Log.w(TAG, "finish: " + e);
            }
        });
    }

    /** 抓帧成功：状态文件带结构化字段（Rust 侧 read_host_capture 直接读字段）。 */
    private void writeOk(int w, int h, int pngBytes, int nonBlack, int rowStride, int pixelStride,
                         double avgRgb, long checksum, String path) {
        String json = "{"
                + "\"status\":\"ok\","
                + "\"width\":" + w + ","
                + "\"height\":" + h + ","
                + "\"png_bytes\":" + pngBytes + ","
                + "\"non_black\":" + nonBlack + ","
                + "\"row_stride\":" + rowStride + ","
                + "\"pixel_stride\":" + pixelStride + ","
                + "\"avg_rgb\":" + String.format(Locale.US, "%.1f", avgRgb) + ","
                + "\"checksum\":" + checksum + ","
                + "\"path\":\"" + escape(path) + "\","
                + "\"timestamp\":" + System.currentTimeMillis()
                + "}\n";
        writeRaw(json);
    }

    private void writeRaw(String json) {
        try (FileOutputStream fos = new FileOutputStream(new File(getFilesDir(), STATE_NAME))) {
            fos.write(json.getBytes(StandardCharsets.UTF_8));
        } catch (Throwable e) {
            Log.w(TAG, "writeState: " + e);
        }
    }

    /** 状态文件：filesDir/host_capture.json（每次抓帧覆盖），供 Rust/调试读取（status/detail/timestamp）。 */
    private void writeState(String status, String detail) {
        String json = "{"
                + "\"status\":\"" + escape(status) + "\","
                + "\"detail\":\"" + escape(detail) + "\","
                + "\"frame\":\"host_frame.png\","
                + "\"timestamp\":" + System.currentTimeMillis()
                + "}\n";
        writeRaw(json);
    }

    private static String escape(String s) {
        if (s == null) return "";
        return s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", " ");
    }

    /** 启动抓帧用前台服务（Android 14+ 的 getMediaProjection 前置条件）。 */
    private void startCaptureService() {
        try {
            Intent svc = new Intent(this, CaptureService.class);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(svc);
            } else {
                startService(svc);
            }
            Log.i(TAG, "startForegroundService(CaptureService) dispatched");
        } catch (Throwable e) {
            Log.e(TAG, "startForegroundService(CaptureService) failed: " + e);
        }
    }

    private void stopCaptureService() {
        try {
            stopService(new Intent(this, CaptureService.class));
        } catch (Throwable e) {
            Log.w(TAG, "stopService(CaptureService): " + e);
        }
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        // 用户按返回键/系统销毁时也要释放投影并停掉前台服务。
        stopCaptureService();
        if (!done) {
            done = true;
            try {
                if (display != null) display.release();
                if (projection != null) projection.stop();
                if (reader != null) reader.close();
                if (thread != null) thread.quitSafely();
            } catch (Throwable ignored) {
            }
        }
    }
}
