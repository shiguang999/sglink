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
 * 流程（task-53 / WP10e 抓一帧 → task-58 / WP10g 多帧 + MediaCodec 探针）：
 *   onCreate → 读 Intent extras（见下）→ 写状态 starting → startActivityForResult(MediaProjection consent)
 *   onActivityResult → RESULT_OK? → MediaProjectionManager.getMediaProjection(resultCode, data)
 *     → registerCallback（API 34+ 必需）→ ImageReader.newInstance(w, h, RGBA_8888, 2)
 *     → createVirtualDisplay("SgLinkHostAgent", w, h, dpi, reader.getSurface(), ...)
 *     → 轮询 acquireLatestImage：
 *         · 每帧记 到达时刻（相对 t0）/ acquire 时刻 / 像素统计 / PNG 压缩 / 写盘耗时；
 *         · 单帧模式（frames=1）像素统计 + PNG 全量保留（与 WP10e 字段兼容）；
 *         · 多帧模式（frames=N>1）只对首帧做像素统计+全量 PNG，其余帧只算 checksum + PNG（默认只存首帧，
 *           save_all=1 时全部写 host_frames/frame_XX.png）；
 *         · 相邻帧字节完全相同的记入 duplicate_frames，并提供 fps_moving（只计画面变化的帧）；
 *         · 相邻两帧间隔 ≥ interval_ms 才收下一帧（interval_ms=0 → 尽快：每 ~1ms 看一次）；
 *     → 写 filesDir/host_frame.png（首帧）+ filesDir/host_frames/frame_XX.png（save_all=1）+
 *       filesDir/host_capture.json → Log.i("SgLinkHostAgent", ...) → 停 display / projection / reader，finish()。
 *   encoder=avc 例外（MediaCodec 探针，WP10g）：VirtualDisplay 直接输出到
 *     MediaCodec.createInputSurface()（video/avc）→ drain 输出缓冲统计 SPS/PPS、关键帧、码率；不写 PNG。
 *   无网络、无输入注入。失败/取消都写状态文件与日志，不崩溃。
 *
 * Intent extras（都由 Rust 侧 start_host_capture 放入；全部可选）：
 *   frames       抓取帧数，1..=120，默认 1
 *   interval_ms  相邻帧最小间隔（毫秒），0..=5000，默认 80（frames=1 时无效）
 *   save_all     1 = 每一帧都写 PNG 到 files/host_frames/frame_XX.png（默认只写首帧 host_frame.png）
 *   encoder      "avc" = 走 MediaCodec H.264 探针（默认空 = ImageReader 抓帧）
 *   bitrate      编码码率（bps，默认 4_000_000）
 *   fps          编码目标帧率（默认 30）
 *   duration_ms  编码探针最长运行时间（默认 3000）
 *   save_stream  1 = 把编码输出落成 Annex-B 文件 files/host_encoded.h264（默认 0 = 只统计）
 *   width/height 编码分辨率（默认 1280 长边等比缩放、偶数对齐；0/缺省 = 自动）
 */
package com.sglink.hostprobe;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Surface;
import android.view.WindowManager;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

public final class AgentActivity extends Activity {
    /** 显式无参构造器（由系统用 app ClassLoader 实例化；同时确保构造器出现在 DEX 里）。 */
    public AgentActivity() {}

    public static final String TAG = "SgLinkHostAgent";
    public static final String EXTRA_FRAMES = "frames";
    public static final String EXTRA_INTERVAL_MS = "interval_ms";
    public static final String EXTRA_SAVE_ALL = "save_all";
    public static final String EXTRA_ENCODER = "encoder";
    public static final String EXTRA_BITRATE = "bitrate";
    public static final String EXTRA_FPS = "fps";
    public static final String EXTRA_DURATION_MS = "duration_ms";
    public static final String EXTRA_WIDTH = "width";
    public static final String EXTRA_HEIGHT = "height";
    public static final String EXTRA_SAVE_STREAM = "save_stream";

    private static final int REQ_CAPTURE = 0x5148;
    private static final String FRAME_NAME = "host_frame.png";
    private static final String FRAMES_DIR = "host_frames";
    private static final String STATE_NAME = "host_capture.json";
    /** WP10h（task-59）：MediaCodec 编码输出落盘的 Annex-B 文件（4 字节起始码 + NAL）。 */
    private static final String ENCODED_NAME = "host_encoded.h264";
    private static final long FIRST_FRAME_TIMEOUT_MS = 3000;
    private static final long NEXT_FRAME_TIMEOUT_MS = 1500;
    private static final long POLL_MS = 50;
    /** 非黑阈值：任一通道 > 16 记作「有内容」。 */
    private static final int NON_BLACK_LEVEL = 16;
    private static final int MAX_FRAMES = 120;
    /** ImageReader 缓冲深度：排队最新帧 + 上次被消费的一帧 + 至少一张在写的帧；用于估算 dropped。 */
    private static final int READER_MAX_IMAGES = 8;

    private int requestedFrames = 1;
    private int intervalMs = 80;
    private boolean saveAll;
    private String encoderMode = "";
    private int bitrate = 4_000_000;
    private int targetFps = 30;
    private long durationMs = 3000;
    private int requestedWidth;
    private int requestedHeight;
    private boolean saveStream;
    private int lastResultCode = RESULT_CANCELED;
    private Intent lastResultData;
    private MediaProjection projection;
    private VirtualDisplay display;
    private ImageReader reader;
    private MediaCodec codec;
    private Surface codecSurface;
    private HandlerThread thread;
    private Handler handler;
    private HandlerThread codecThread;
    private Handler codecHandler;
    private int width;
    private int height;
    private int density;
    private volatile boolean done;
    private boolean codecMode;
    /** 本次抓取起点（SystemClock.elapsedRealtime）：第一帧到达时刻相对它计。 */
    private long sessionStartMs;
    /** 上次接受帧的到达时刻（-1 = 还没有）。 */
    private long lastAcceptedArrivalMs = -1;
    private long lastAcceptedCompletedMs = -1;
    /** 下一帧的目标时刻（上一帧处理完成时刻 + intervalMs；绝对 elapsedRealtime 毫秒）。 */
    private long nextFrameAtMs = -1;
    private int frameIndex;
    private long captureTimeoutToken;
    private final List<FrameStat> frameStats = new ArrayList<>();
    private final List<Long> frameArrivalMs = new ArrayList<>();
    // MediaCodec 探针统计
    private String codecMime = "";
    private String codecName = "";
    private int codecOutputCount;
    private int codecKeyCount;
    private int codecConfigCount;
    private long codecBytes;
    private long codecKeyBytes;
    private long codecFirstOutputMs = -1;
    private long codecFirstKeyMs = -1;
    private long codecElapsedMs = -1;
    // WP10h（task-59）：编码码流落盘（Annex-B）统计
    private File streamFile;
    private FileOutputStream streamOut;
    private long streamBytes;
    private int streamNalCount;
    private boolean streamHasSps;
    private boolean streamHasPps;
    private MediaFormat codecOutputFormat;

    /** 单帧统计（所有 Java 线程里的图像处理都跑在 capture HandlerThread 上，仍保守同步）。 */
    private static final class FrameStat {
        long arrivalUs;
        long acquireUs;
        long pixelsUs;
        long compressUs;
        long fileUs;
        /** 帧处理完成时刻（含 PNG 压缩/写盘），相对 sessionStartMs，毫秒。 */
        long completedUs;
        int pngBytes;
        int nonBlack;
        double avgRgb;
        int rowStride;
        int pixelStride;
        long checksum;
        boolean fullStats;
        String path;
        /** FIFO（acquireNextImage）不丢队列：恒为 0（保留字段兼容 JSON 结构）。 */
        int dropped;
        /** 异步模式下这帧的序号（finish 时按它排序）。 */
        int asyncIndex = -1;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Intent launch = getIntent();
        if (launch != null) {
            requestedFrames = clamp(launch.getIntExtra(EXTRA_FRAMES, 1), 1, MAX_FRAMES);
            intervalMs = clamp(launch.getIntExtra(EXTRA_INTERVAL_MS, 80), 0, 5000);
            saveAll = launch.getIntExtra(EXTRA_SAVE_ALL, 0) == 1;
            String enc = launch.getStringExtra(EXTRA_ENCODER);
            encoderMode = enc == null ? "" : enc.trim();
            bitrate = clamp(launch.getIntExtra(EXTRA_BITRATE, 4_000_000), 100_000, 100_000_000);
            targetFps = clamp(launch.getIntExtra(EXTRA_FPS, 30), 1, 120);
            durationMs = clamp(launch.getIntExtra(EXTRA_DURATION_MS, 3000), 100, 60_000);
            requestedWidth = clamp(launch.getIntExtra(EXTRA_WIDTH, 0), 0, 4096);
            requestedHeight = clamp(launch.getIntExtra(EXTRA_HEIGHT, 0), 0, 4096);
            saveStream = launch.getIntExtra(EXTRA_SAVE_STREAM, 0) == 1;
        }
        codecMode = "avc".equalsIgnoreCase(encoderMode);
        Log.i(TAG, "onCreate: AgentActivity (transparent) pid=" + android.os.Process.myPid()
                + " frames=" + requestedFrames + " interval_ms=" + intervalMs + " save_all=" + saveAll
                + " encoder=" + (encoderMode.isEmpty() ? "none(ImageReader)" : encoderMode)
                + " save_stream=" + saveStream);
        writeState("starting", codecMode ? "AgentActivity.onCreate (MediaCodec probe)" : "AgentActivity.onCreate");
        Thread t = new Thread(this::requestConsent, "sglink-host-agent-consent");
        t.start();
    }

    private static int clamp(int v, int lo, int hi) {
        return Math.max(lo, Math.min(hi, v));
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
            Log.i(TAG, "MediaProjection token acquired (getMediaProjection ok), encoder_mode=" + codecMode);
            thread = new HandlerThread("sglink-host-agent-capture");
            thread.start();
            handler = new Handler(thread.getLooper());
            projection.registerCallback(callback, handler);
            if (codecMode) {
                startCodecCapture();
            } else {
                startCapture();
            }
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

    // ------------------------------------------------------------------
    // ImageReader 抓帧（1 帧 / N 帧）
    // ------------------------------------------------------------------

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
        if (saveAll) {
            File dir = new File(getFilesDir(), FRAMES_DIR);
            dir.mkdirs();
            String[] stale = dir.list();
            if (stale != null) {
                for (String name : stale) {
                    if (name.startsWith("frame_") && name.endsWith(".png")) {
                        //noinspection ResultOfMethodCallIgnored
                        new File(dir, name).delete();
                    }
                }
            }
        }
        // ImageReader 的 RGBA_8888 就是内存中的 RGBA 字节序（API 26+ 的 PixelFormat.RGBA_8888 常量）。
        reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, READER_MAX_IMAGES);
        display = projection.createVirtualDisplay(
                "SgLinkHostAgent", width, height, density,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                reader.getSurface(), null, handler);
        if (display == null) {
            fail("createVirtualDisplay 返回 null");
            return;
        }
        Log.i(TAG, "VirtualDisplay created: " + width + "x" + height + " dpi=" + density
                + " reader=RGBA_8888 maxImages=" + READER_MAX_IMAGES + " target_frames=" + requestedFrames);
        writeState("capturing", "VirtualDisplay created, waiting frames");
        sessionStartMs = SystemClock.elapsedRealtime();
        // 两种收帧策略（看门狗 deadline 都用绝对 elapsedRealtime 毫秒）：
        //  · 单帧 / 默认：逐帧处理（像素统计 + PNG 压缩 + 写盘，~400ms/帧）；帧率=1/单帧处理时间（本机 ~2.3 fps）。
        //  · 交替/帧率探测（intervalMs==0 且 frames>1）：主线程只做「count 张到齐」的收尾判定；每帧在独立
        //    HandlerThread 上异步处理（像素统计+PNG）。acquire 轮询在 capture HandlerThread（每 2ms 一轮，绝不
        //    被 PNG 压缩卡住），count 到点看门狗 = 最晚 accept 时刻 + FIRST_FRAME_TIMEOUT_MS。
        //    这样还能测到「间隔=0、尽快」时的真实帧到达率（acquire 间隔 / Image.timestamp 间隔），不被 PNG 拖慢。
        if (intervalMs == 0 && requestedFrames > 1) {
            asyncAcquire = true;
            processExecutor = java.util.concurrent.Executors.newFixedThreadPool(3, r -> {
                Thread t = new Thread(r, "sglink-host-agent-png");
                t.setDaemon(true);
                return t;
            });
            acquireEndMs = sessionStartMs + FIRST_FRAME_TIMEOUT_MS + Math.max(requestedFrames, 2) * 250L;
            handler.postDelayed(() -> timeout(captureTimeoutToken), Math.max(0, acquireEndMs - sessionStartMs));
            handler.postDelayed(this::acquireLoop, 1);
        } else {
            armFrameTimeout(sessionStartMs + FIRST_FRAME_TIMEOUT_MS);
            pollNextFrame();
        }
    }

    // ---------- 交替/帧率探测模式（interval=0 & frames>1） ----------
    private boolean asyncAcquire;
    private long acquireEndMs;
    private final List<Long> arrivalUsList = new ArrayList<>();
    private int asyncDoneCount;
    private boolean asyncFinishPosted;

    private void acquireLoop() {
        if (done || asyncFinishPosted) return;
        long now = SystemClock.elapsedRealtime();
        if (now >= acquireEndMs) {
            Log.w(TAG, "acquire end: got " + frameIndex + "/" + requestedFrames
                    + " frames within " + (acquireEndMs - sessionStartMs) + "ms");
            finishAsyncAcquisition();
            return;
        }
        Image image = null;
        try {
            image = reader.acquireLatestImage();
        } catch (Throwable e) {
            fail("acquireLatestImage 异常: " + e);
            return;
        }
        if (image == null) {
            handler.postDelayed(this::acquireLoop, 2);
            return;
        }
        long acquireAt = SystemClock.elapsedRealtime();
        final Image handed = image;
        final int idx = frameIndex;
        frameIndex++;
        arrivalUsList.add(acquireAt * 1000L - sessionStartMs * 1000L);
        handler.postDelayed(this::acquireLoop, 0); // 不 delay：尽快取下一张
        try {
            processExecutor.execute(() -> {
                try {
                    FrameStat stat = processFrame(handed, acquireAt, acquireAt, 0);
                    stat.asyncIndex = idx;
                    synchronized (frameStats) {
                        frameStats.add(stat);
                    }
                    Log.i(TAG, "frame " + (idx + 1) + "/" + requestedFrames + " (async): " + describeStat(stat));
                } catch (Throwable e) {
                    Log.w(TAG, "async process: " + e);
                } finally {
                    try {
                        handed.close();
                    } catch (Throwable ignored) {
                    }
                    synchronized (frameStats) {
                        asyncDoneCount++;
                    }
                }
            });
        } catch (Throwable e) {
            // 线程池已关闭（不应发生）：直接释放本帧
            try {
                handed.close();
            } catch (Throwable ignored) {
            }
        }
        if (frameIndex >= requestedFrames) {
            Log.i(TAG, "acquire complete: " + frameIndex + "/" + requestedFrames + " frames in "
                    + (acquireAt - sessionStartMs) + "ms");
            finishAsyncAcquisition();
        }
    }

    /** 收齐 N 张（或到 acquire 截止）：释放投影（不再产帧），等异步 PNG 处理完再汇总写 JSON。 */
    private void finishAsyncAcquisition() {
        if (done || asyncFinishPosted) return;
        asyncFinishPosted = true;
        acquireEndMs = SystemClock.elapsedRealtime();
        // 停止产帧/释放资源（避免 ImageReader 继续占 buffer），等 PNG 线程把手头的帧处理完。
        try {
            if (display != null) {
                display.release();
                display = null;
            }
            if (projection != null) {
                projection.stop(); // onStop 回调会再置 nil；此处同步引用已持有，幂等
                projection = null;
            }
            if (reader != null) {
                reader.close();
                reader = null;
            }
        } catch (Throwable e) {
            Log.w(TAG, "async finish resources: " + e);
        }
        Thread join = new Thread(() -> {
            long until = SystemClock.elapsedRealtime() + 8000;
            while (SystemClock.elapsedRealtime() < until) {
                synchronized (frameStats) {
                    if (asyncDoneCount >= frameIndex) break;
                }
                try {
                    Thread.sleep(20);
                } catch (InterruptedException ignored) {
                }
            }
            try {
                processExecutor.shutdown();
            } catch (Throwable ignored) {
            }
            handler.post(this::finishImageSession);
        }, "sglink-host-agent-async-join");
        join.start();
    }


    /** 异步 PNG 处理线程池（仅交替/尽快模式创建；acquire 收齐后 shutdown）。 */
    private java.util.concurrent.ExecutorService processExecutor;

    /** 单帧看门狗：每次「收到一帧」或「开始」时重新武装（绝对时刻 deadlineMs）；只有「下一帧迟迟没来」才触发。 */
    private void armFrameTimeout(long deadlineMs) {
        if (handler == null || done) return;
        long token = ++captureTimeoutToken;
        long delay = Math.max(0, deadlineMs - SystemClock.elapsedRealtime());
        handler.removeCallbacksAndMessages(null);
        handler.postDelayed(() -> timeout(token), delay);
    }

    /**
     * 看门狗：首帧 3s 内没出来 → 失败；后续帧在「目标时刻 + NEXT_FRAME_TIMEOUT_MS」内还没来 → 按已收到的帧收尾
     * （partial）。注意处理一帧（像素统计+PNG ~400ms）期间 handler 线程忙，看门狗不会在帧处理中触发。
     */
    private void timeout(long token) {
        if (done || token != captureTimeoutToken) return;
        if (frameIndex == 0) {
            fail("VirtualDisplay 已创建但 " + FIRST_FRAME_TIMEOUT_MS + "ms 内未拿到帧（ImageReader 无图像）");
            return;
        }
        Log.w(TAG, "frame wait timeout after " + frameIndex + "/" + requestedFrames + " frames; finishing with received frames");
        if (asyncAcquire) {
            finishAsyncAcquisition();
        } else {
            finishImageSession();
        }
    }

    private void pollNextFrame() {
        if (done) return;
        // 节流：距上次「接受帧（arrival）结束」不足 intervalMs 就等剩余时间（interval=0 → 尽快）。
        // 注意：排队在 ImageReader 里的帧可能是旧的（我们处理上一帧时 display 已经又画了新帧），
        // 所以这里不做按时间戳的「丢弃旧帧」；所有帧都是屏幕帧，消耗后自然拿到下一张。
        long now = SystemClock.elapsedRealtime();
        // 关键：节流基准是「上一帧处理完成（含 PNG 压缩 ~300ms）」而不是 acquire 时刻——否则处理期间
        // 时间已经流逝，下一张 ImageReader 帧立刻可拿，间隔就变成 0.8ms（实测），且被记为「重复」。
        // 节流只看「距上一帧处理完成是否已过 intervalMs」；不能按绝对目标日期直接 postDelayed（实测模拟器
        // 上 Handler 长延迟会被倍率拉长：80ms 目标 → 实际 ~800ms 才醒）。所以这里改成 10ms 粒度短轮询：
        // wait<=10 → postDelayed(wait)，否则 postDelayed(10) 下一轮再判（实测短延迟准）。
        if (nextFrameAtMs > 0 && now < nextFrameAtMs) {
            handler.postDelayed(this::pollNextFrame, Math.min(nextFrameAtMs - now, 10));
            return;
        }
        Image image = null;
        long acquireAt;
        try {
            // 用 acquireLatestImage（取最新、丢旧）：模拟器 VirtualDisplay 的帧节奏不规律（~850ms 一帧，且
            // 缓冲小时 2 张后停更 ~1.7s → 3/10）；8 张缓冲 + 10ms 轮询下实测可连续取到 ≥5 帧。
            int dropped = frameIndex > 0 ? Math.max(0, reader.getMaxImages() - 2) : 0;
            image = reader.acquireLatestImage();
            acquireAt = SystemClock.elapsedRealtime();
            if (image == null) {
                dropped = 0;
                // 注意：这里只空转（等帧），不自行收尾——收尾由「看门狗」armFrameTimeout 负责：
                // 看门狗 deadline = 上一帧完成时刻 + intervalMs + NEXT_FRAME_TIMEOUT_MS；本分支的 remaining 是
                // 早些时刻算的（实测会提前 ~80ms 收尾）；统一交给看门狗后不会双触发/提前。
                if (dropped > 0) {
                    Log.w(TAG, "no more frames within " + NEXT_FRAME_TIMEOUT_MS
                            + "ms; received " + frameIndex + "/" + requestedFrames);
                    finishImageSession();
                    return;
                }
                handler.postDelayed(this::pollNextFrame, 2);
                return;
            }
            try {
                // Image.getTimestamp() 是显示子系统的单调时间戳（≠ elapsedRealtime 的基准，实测 arrival_ms
                // 会落到负值）；这里统一用 elapsedRealtime（单调毫秒）：到达时刻≈ acquire 时刻 - 本次 acquire 等待。
                long arrivalMs = acquireAt;
                FrameStat stat = processFrame(image, arrivalMs, acquireAt, dropped);
                lastAcceptedArrivalMs = acquireAt;
                lastAcceptedCompletedMs = acquireAt + (stat.completedUs - stat.acquireUs) / 1000L;
                nextFrameAtMs = lastAcceptedCompletedMs + intervalMs;
                armFrameTimeout(nextFrameAtMs + NEXT_FRAME_TIMEOUT_MS);
                frameIndex++;
                frameStats.add(stat);
                frameArrivalMs.add(arrivalMs);
                Log.i(TAG, "frame " + frameIndex + "/" + requestedFrames + ": " + describeStat(stat));
            } catch (Throwable e) {
                fail("抓帧/编码异常: " + e);
            } finally {
                image.close();
            }
        } catch (Throwable e) {
            fail("acquireLatestImage 异常: " + e);
            return;
        }
        if (done) return;
        if (frameIndex >= requestedFrames) {
            finishImageSession();
            return;
        }
        // 下一帧：到点再取（pollNextFrame 顶部的 wait 判断）；interval=0 → 1ms 后尽快。
        // 取空时也要继续轮询（acquireNextImage 返回 null 的那个分支已 postDelayed(2ms)）。
        // 「尽快模式」（intervalMs==0）：循环取帧直到 count 帧——一帧处理完（~350-700ms）下一帧应该已在队列里。
        handler.postDelayed(this::pollNextFrame, intervalMs <= 0 ? 0 : Math.max(1, Math.min(10, nextFrameAtMs - SystemClock.elapsedRealtime())));
    }

    /** 每帧处理：拷行 → 像素统计/checksum（首帧或单帧全量，其余只 checksum）→ PNG → 落盘。 */
    private FrameStat processFrame(Image image, long arrivalMs, long acquireMs, int dropped) throws Exception {
        return processFrame(image, arrivalMs, acquireMs, dropped, frameIndex - 1);
    }

    /** `ordinal`：这帧的序号（0 起，用于判断首帧/写盘选择；异步模式下 frameIndex 已提前自增，故显式传入）。 */
    private FrameStat processFrame(Image image, long arrivalMs, long acquireMs, int dropped, int ordinal) throws Exception {
        FrameStat st = new FrameStat();
        st.dropped = dropped;
        st.arrivalUs = (arrivalMs - sessionStartMs) * 1000L;
        st.acquireUs = (acquireMs - sessionStartMs) * 1000L;
        Image.Plane plane = image.getPlanes()[0];
        ByteBuffer buf = plane.getBuffer();
        int pixelStride = plane.getPixelStride();
        int rowStride = plane.getRowStride();
        int w = image.getWidth();
        int h = image.getHeight();
        boolean full = requestedFrames == 1 || ordinal == 0;
        st.fullStats = full;
        long tPix = SystemClock.elapsedRealtime();
        int[] pixels = new int[w * h];
        int nonBlack = 0;
        long checksum = 0;
        long channelSum = 0;
        byte[] row = new byte[rowStride];
        // ImageReader RGBA_8888 的 buffer 是 R,G,B,A 字节序；按 rowStride 逐行读，按 pixelStride 取像素。
        int rowsRead = 0;
        for (int y = 0; y < h; y++) {
            int off = y * rowStride;
            if (off >= buf.limit()) break; // 最后一行可能没有完整的 rowStride（无行尾填充）
            buf.position(off);
            int n = Math.min(rowStride, buf.limit() - off);
            buf.get(row, 0, n);
            rowsRead = y + 1;
            for (int x = 0; x < w; x++) {
                int o = x * pixelStride;
                int r = row[o] & 0xFF;
                int g = row[o + 1] & 0xFF;
                int b = row[o + 2] & 0xFF;
                int a = row[o + 3] & 0xFF;
                pixels[y * w + x] = (a << 24) | (r << 16) | (g << 8) | b;
                if (full && (r > NON_BLACK_LEVEL || g > NON_BLACK_LEVEL || b > NON_BLACK_LEVEL)) nonBlack++;
                if (full) channelSum += r + g + b;
                if ((y % 64 == 0) && (x % 16 == 0)) checksum = checksum * 31 + (r * 3 + g * 5 + b * 7);
            }
        }
        long tPixEnd = SystemClock.elapsedRealtime();
        st.pixelsUs = (tPixEnd - tPix) * 1000L;
        st.checksum = checksum;
        if (full) {
            st.nonBlack = nonBlack;
            st.avgRgb = (double) channelSum / (3.0 * w * h);
            st.rowStride = rowStride;
            st.pixelStride = pixelStride;
        }
        Bitmap bmp = Bitmap.createBitmap(pixels, w, h, Bitmap.Config.ARGB_8888);
        ByteArrayOutputStream pngBytes = new ByteArrayOutputStream();
        boolean ok = bmp.compress(Bitmap.CompressFormat.PNG, 100, pngBytes);
        bmp.recycle();
        if (!ok) {
            throw new IllegalStateException("Bitmap.compress PNG 失败");
        }
        byte[] png = pngBytes.toByteArray();
        long tPng = SystemClock.elapsedRealtime();
        st.compressUs = (tPng - tPixEnd) * 1000L;
        st.pngBytes = png.length;
        boolean writeFull = requestedFrames == 1 || ordinal == 0 || saveAll;
        if (writeFull) {
            File out;
            if (requestedFrames == 1) {
                out = new File(getFilesDir(), FRAME_NAME);
            } else if (saveAll) {
                File dir = new File(getFilesDir(), FRAMES_DIR);
                dir.mkdirs();
                out = new File(dir, String.format(Locale.US, "frame_%02d.png", ordinal));
                if (ordinal == 0) {
                    // 首帧同时写 host_frame.png（兼容 WP10e 读取约定）。
                    writeBytes(new File(getFilesDir(), FRAME_NAME), png);
                }
            } else {
                out = new File(getFilesDir(), FRAME_NAME);
            }
            writeBytes(out, png);
            st.path = out.getAbsolutePath();
        }
        st.fileUs = (SystemClock.elapsedRealtime() - tPng) * 1000L;
        st.completedUs = (SystemClock.elapsedRealtime() - sessionStartMs) * 1000L;
        return st;
    }

    private static void writeBytes(File out, byte[] bytes) throws Exception {
        try (FileOutputStream fos = new FileOutputStream(out)) {
            fos.write(bytes);
        }
    }


    private String describeStat(FrameStat st) {
        return String.format(Locale.US,
                "arrival_ms=%.1f acquire_ms=%.1f pixels_ms=%.1f png=%dB compress_ms=%.1f write_ms=%.1f checksum=%d dropped>=%d %s path=%s",
                st.arrivalUs / 1000.0, st.acquireUs / 1000.0, st.pixelsUs / 1000.0, st.pngBytes,
                st.compressUs / 1000.0, st.fileUs / 1000.0, st.checksum, st.dropped,
                st.fullStats
                        ? String.format(Locale.US, "non_black=%d avg_rgb=%.1f rowStride=%d pixelStride=%d", st.nonBlack, st.avgRgb, st.rowStride, st.pixelStride)
                        : "(stats=checksum-only)",
                st.path == null ? "(not written)" : st.path);
    }

    /** 多帧收尾：计算耗时/帧率/去重，写 JSON，清理并结束。 */
    private void finishImageSession() {
        if (done) return;
        if (asyncAcquire) {
            synchronized (frameStats) {
                frameStats.sort((a, b) -> Integer.compare(a.asyncIndex, b.asyncIndex));
            }
            // 异步模式下 frameArrivalMs 按 acquire 顺序记录（idx = frameIndex 自增），已完成帧可能少于 frameIndex。
            while (frameArrivalMs.size() > frameStats.size()) frameArrivalMs.remove(frameArrivalMs.size() - 1);
        }
        int n = frameStats.size();
        if (n == 0) {
            fail("没有收到任何帧");
            return;
        }
        List<String> duplicates = new ArrayList<>();
        List<Integer> duplicateIndexes = new ArrayList<>();
        List<Long> movingInterArrivalUs = new ArrayList<>();
        long prevMove = -1;
        int moving = 0;
        // 异步模式：frameStats 已按 asyncIndex 排好，时间用 arrivalUsList（每张 acquire 时 push，顺序=idx）。
        List<Long> sortedArrivalMs = new ArrayList<>();
        if (asyncAcquire) {
            for (int i = 0; i < n && i < arrivalUsList.size(); i++) sortedArrivalMs.add(arrivalUsList.get(i) / 1000L);
        } else {
            sortedArrivalMs.addAll(frameArrivalMs);
        }
        frameArrivalMs.clear();
        frameArrivalMs.addAll(sortedArrivalMs);
        for (int i = 0; i < n; i++) {
            long a = frameArrivalMs.get(i);
            // 重复帧：相邻两帧 checksum 相同 **且** 间隔 ≥ 10ms（<10ms 的成簇帧是 ImageReader 队列积压，
            // 不是「画面没变」；burst 帧数单独统计 burst_frames）。
            long gapMs = i > 0 ? a - frameArrivalMs.get(i - 1) : Long.MAX_VALUE;
            boolean dup = i > 0 && frameStats.get(i).checksum == frameStats.get(i - 1).checksum && gapMs >= 10;
            if (dup) {
                duplicates.add(String.valueOf(i));
                duplicateIndexes.add(i);
            } else {
                moving++;
                if (prevMove >= 0) movingInterArrivalUs.add(a - prevMove);
                prevMove = a;
            }
        }
        long totalUs = n > 1 ? (frameArrivalMs.get(n - 1) - frameArrivalMs.get(0)) * 1000L : 0L;
        double fps = totalUs > 0 ? (n - 1) * 1_000_000.0 / totalUs : 0.0;
        double fpsMoving = moving > 1 && sum(movingInterArrivalUs) > 0
                ? (moving - 1) * 1_000_000.0 / (double) sum(movingInterArrivalUs)
                : fps;
        FrameStat first = frameStats.get(0);
        StringBuilder json = new StringBuilder();
        json.append("{");
        json.append("\"status\":\"ok\",");
        json.append("\"mode\":\"image\",");
        json.append("\"async\":").append(asyncAcquire).append(',');
        json.append("\"width\":").append(width).append(',');
        json.append("\"height\":").append(height).append(',');
        // 与 WP10e 兼容的字段（首帧）
        json.append("\"png_bytes\":").append(first.pngBytes).append(',');
        json.append("\"non_black\":").append(first.nonBlack).append(',');
        json.append("\"row_stride\":").append(first.rowStride).append(',');
        json.append("\"pixel_stride\":").append(first.pixelStride).append(',');
        json.append("\"avg_rgb\":").append(String.format(Locale.US, "%.1f", first.avgRgb)).append(',');
        json.append("\"checksum\":").append(first.checksum).append(',');
        json.append("\"path\":\"").append(escape(first.path == null ? "" : first.path)).append("\",");
        // WP10g 多帧字段
        json.append("\"frames\":").append(n).append(',');
        json.append("\"requested_frames\":").append(requestedFrames).append(',');
        json.append("\"interval_ms\":").append(intervalMs).append(',');
        json.append("\"save_all\":").append(saveAll ? 1 : 0).append(',');
        json.append("\"completion\":\"").append(n >= requestedFrames ? "complete" : "partial").append("\",");
        json.append("\"fps\":").append(String.format(Locale.US, "%.2f", fps)).append(',');
        json.append("\"fps_moving\":").append(String.format(Locale.US, "%.2f", fpsMoving)).append(',');
        json.append("\"moving_frames\":").append(moving).append(',');
        json.append("\"span_ms\":").append(String.format(Locale.US, "%.1f", totalUs / 1000.0)).append(',');
        appendDoubles(json, "frame_times_ms", frameStats, 0);
        appendDoubles(json, "frame_arrival_ms", frameStats, 1);
        json.append("\"inter_arrival_ms\":[");
        for (int i = 1; i < n; i++) {
            if (i > 1) json.append(',');
            json.append(String.format(Locale.US, "%.3f", (frameArrivalMs.get(i) - frameArrivalMs.get(i - 1)) / 1000.0));
        }
        json.append("],");
        // appendDoubles 自带结尾逗号；这里去掉它多出来的那一个，避免 `],,"pixels_ms"` 非法 JSON。
        appendDoubles(json, "pixels_ms", frameStats, 2);
        appendDoubles(json, "compress_ms", frameStats, 3);
        appendDoubles(json, "write_ms", frameStats, 4);
        appendDoubles(json, "completed_ms", frameStats, 5);
        json.append("\"png_bytes_per_frame\":[");
        for (int i = 0; i < n; i++) {
            if (i > 0) json.append(',');
            json.append(frameStats.get(i).pngBytes);
        }
        json.append("],");
        json.append("\"checksums\":[");
        for (int i = 0; i < n; i++) {
            if (i > 0) json.append(',');
            json.append(frameStats.get(i).checksum);
        }
        json.append("],");
        json.append("\"duplicate_frames\":[").append(joinInts(duplicateIndexes)).append("],");
        int burstCount = 0;
        for (int i = 1; i < n; i++) {
            if ((frameArrivalMs.get(i) - frameArrivalMs.get(i - 1)) < 10) burstCount++;
        }
        json.append("\"burst_frames\":").append(burstCount).append(',');
        json.append("\"dropped_before\":[");
        for (int i = 0; i < n; i++) {
            if (i > 0) json.append(',');
            json.append(frameStats.get(i).dropped);
        }
        json.append("],");
        json.append("\"frames_dir\":\"").append(escape(new File(getFilesDir(), FRAMES_DIR).getAbsolutePath())).append("\",");
        json.append("\"timestamp\":").append(System.currentTimeMillis());
        json.append("}\n");
        writeRaw(json.toString());
        Log.i(TAG, String.format(Locale.US,
                "frames finished: frames=%d/%d fps=%.2f fps_moving=%.2f span_ms=%.1f duplicates=%d png_first=%dB size=%dx%d",
                n, requestedFrames, fps, fpsMoving, totalUs / 1000.0, duplicateIndexes.size(), first.pngBytes, width, height));
        finishWith("ok");
    }

    /** kind: 0=acquire 时刻、1=到达时刻、2=pixels、3=compress、4=write，单位 ms。 */
    private static void appendDoubles(StringBuilder json, String name, List<FrameStat> stats, int kind) {
        json.append('"').append(name).append("\":[");
        for (int i = 0; i < stats.size(); i++) {
            if (i > 0) json.append(',');
            FrameStat st = stats.get(i);
            long us = kind == 0
                    ? st.acquireUs
                    : kind == 1
                            ? st.arrivalUs
                            : kind == 2
                                    ? st.pixelsUs
                                    : kind == 3 ? st.compressUs : kind == 4 ? st.fileUs : st.completedUs;
            json.append(String.format(Locale.US, "%.3f", us / 1000.0));
        }
        json.append("],");
    }

    private static String joinInts(List<Integer> xs) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < xs.size(); i++) {
            if (i > 0) sb.append(',');
            sb.append(xs.get(i));
        }
        return sb.toString();
    }

    private static long sum(List<Long> xs) {
        long s = 0;
        for (long x : xs) s += x;
        return s;
    }

    // ------------------------------------------------------------------
    // MediaCodec H.264 探针（VirtualDisplay → encoder input surface → drain）
    // ------------------------------------------------------------------

    private void startCodecCapture() {
        DisplayMetrics dm = new DisplayMetrics();
        WindowManager wm = (WindowManager) getSystemService(Context.WINDOW_SERVICE);
        wm.getDefaultDisplay().getRealMetrics(dm);
        int srcW = dm.widthPixels;
        int srcH = dm.heightPixels;
        density = dm.densityDpi;
        if (srcW <= 0 || srcH <= 0) {
            fail("显示尺寸无效: " + srcW + "x" + srcH);
            return;
        }
        int encW = requestedWidth;
        int encH = requestedHeight;
        if (encW <= 0 || encH <= 0) {
            // 默认 1280 长边等比缩放（与 legacy ScreenCaptureService 同策略），宽高向下取偶数。
            int longest = Math.max(srcW, srcH);
            double scale = longest > 1280 ? 1280.0 / longest : 1.0;
            encW = ((int) Math.floor(srcW * scale) / 2) * 2;
            encH = ((int) Math.floor(srcH * scale) / 2) * 2;
        }
        width = Math.max(2, (encW / 2) * 2);
        height = Math.max(2, (encH / 2) * 2);
        try {
            String[] candidates = {MediaFormat.MIMETYPE_VIDEO_AVC, "video/hevc"};
            for (String mime : candidates) {
                try {
                    MediaFormat format = MediaFormat.createVideoFormat(mime, width, height);
                    format.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
                    format.setInteger(MediaFormat.KEY_BIT_RATE, bitrate);
                    format.setInteger(MediaFormat.KEY_FRAME_RATE, targetFps);
                    format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1);
                    format.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 1_000_000L / targetFps);
                    MediaCodec c = MediaCodec.createEncoderByType(mime);
                    try {
                        c.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                    } catch (Throwable e) {
                        c.release();
                        throw e;
                    }
                    codec = c;
                    codecMime = mime;
                    break;
                } catch (Throwable e) {
                    Log.w(TAG, "codec " + mime + " unavailable at " + width + "x" + height + ": " + e);
                }
            }
            if (codec == null) {
                fail("MediaCodec 编码器不可用（video/avc @ " + width + "x" + height + "）");
                return;
            }
            codecName = describeCodec(codec);
            codecSurface = codec.createInputSurface();
            if (saveStream) {
                try {
                    File outFile = new File(getFilesDir(), ENCODED_NAME);
                    if (outFile.exists()) {
                        //noinspection ResultOfMethodCallIgnored
                        outFile.delete();
                    }
                    streamOut = new FileOutputStream(outFile);
                    streamFile = outFile;
                    Log.i(TAG, "码流保存已开启: " + streamFile.getAbsolutePath());
                } catch (Throwable e) {
                    Log.w(TAG, "打开码流文件失败（本次只统计不落盘）: " + e);
                    streamOut = null;
                }
            }
            codec.start();
            display = projection.createVirtualDisplay(
                    "SgLinkHostAgentAVC", width, height, density,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    codecSurface, null, handler);
            if (display == null) {
                fail("createVirtualDisplay(codec surface) 返回 null");
                return;
            }
            Log.i(TAG, "VirtualDisplay created (MediaCodec input surface): " + width + "x" + height + " dpi=" + density
                    + " mime=" + codecMime + " codec=" + codecName + " color=COLOR_FormatSurface bitrate=" + bitrate
                    + " fps=" + targetFps + " duration_ms=" + durationMs);
            writeState("capturing", "VirtualDisplay → MediaCodec input surface created (" + width + "x" + height + ")");
            sessionStartMs = SystemClock.elapsedRealtime();
            codecThread = new HandlerThread("sglink-host-agent-drain");
            codecThread.start();
            codecHandler = new Handler(codecThread.getLooper());
            codecHandler.post(this::drainCodec);
            handler.postDelayed(this::finishCodecSession, durationMs);
        } catch (Throwable e) {
            Log.e(TAG, "MediaCodec start failed: " + e, e);
            fail("MediaCodec 启动失败: " + e);
        }
    }

    private static String describeCodec(MediaCodec c) {
        try {
            MediaCodecInfo info = c.getCodecInfo();
            return info.getName() + " hw=" + (Build.VERSION.SDK_INT >= 29 && info.isHardwareAccelerated());
        } catch (Throwable e) {
            return "unknown";
        }
    }

    private void drainCodec() {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        MediaCodec c = codec;
        if (c == null) return;
        while (!done) {
            try {
                int idx = c.dequeueOutputBuffer(info, 10_000);
                if (idx == MediaCodec.INFO_TRY_AGAIN_LATER) continue;
                if (idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    codecOutputFormat = c.getOutputFormat();
                    Log.i(TAG, "codec output format changed: " + codecOutputFormat);
                    // 先把 csd-0/csd-1（SPS/PPS）写进码流开头：OpenH264 等解码器要求参数集先于 IDR。
                    writeCsdFromFormat(codecOutputFormat);
                    continue;
                }
                if (idx < 0) continue;
                ByteBuffer out = c.getOutputBuffer(idx);
                boolean config = (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0;
                boolean key = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0;
                if (out != null && info.size > 0) {
                    if (streamOut != null) {
                        appendEncodedPacket(out, info);
                    }
                    long nowMs = SystemClock.elapsedRealtime() - sessionStartMs;
                    codecBytes += info.size;
                    if (codecFirstOutputMs < 0) codecFirstOutputMs = nowMs;
                    if (key) {
                        codecKeyCount++;
                        codecKeyBytes += info.size;
                        if (codecFirstKeyMs < 0) codecFirstKeyMs = nowMs;
                    }
                    if (config) codecConfigCount++;
                    else codecOutputCount++;
                    int seq = codecOutputCount + codecConfigCount;
                    if (seq <= 10) {
                        Log.i(TAG, String.format(Locale.US,
                                "codec sample #%d: mime=%s bytes=%d pts_us=%d flags(key=%s,config=%s) at_ms=%d",
                                seq, codecMime, info.size, info.presentationTimeUs, key, config, nowMs));
                    }
                }
                c.releaseOutputBuffer(idx, false);
                if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) break;
            } catch (Throwable e) {
                if (!done) Log.w(TAG, "codec drain error: " + e);
                break;
            }
        }
    }

    // ---------- WP10h（task-59）：编码输出 → Annex-B 码流文件 ----------

    /** 文件路径（未开启保存/文件不存在时为空串，便于 JSON 里始终有该字段）。 */
    private String encodedPath() {
        return streamFile != null && streamFile.exists() ? streamFile.getAbsolutePath() : "";
    }

    /**
     * 把一包 MediaCodec 输出写进 `host_encoded.h264`。
     *
     * 编码器输出格式在不同实现上不一致：多数 AVC 编码器给 Annex-B（`00 00 00 01` 起始码），
     * 也有给 AVCC（4 字节大端长度前缀）的。这里两种都接受：以起始码开头的原样写入，否则按
     * 长度前缀逐 NAL 转成起始码（`BUFFER_FLAG_CODEC_CONFIG` 的 SPS/PPS 同样处理）。
     */
    private void appendEncodedPacket(ByteBuffer buffer, MediaCodec.BufferInfo info) {
        try {
            int len = info.size;
            if (len <= 0 || info.offset < 0 || info.offset + len > buffer.capacity()) return;
            ByteBuffer dup = buffer.duplicate();
            dup.position(info.offset);
            dup.limit(info.offset + len);
            byte[] raw = new byte[len];
            dup.get(raw);
            appendAnnexB(raw);
        } catch (Throwable e) {
            Log.w(TAG, "appendEncodedPacket: " + e);
        }
    }

    /** `output format` 里的 csd-0/csd-1（SPS/PPS）：在首个样本前写入，保证参数集位于码流开头。 */
    private void writeCsdFromFormat(MediaFormat format) {
        if (streamOut == null || format == null || streamHasSps) return;
        for (String key : new String[]{"csd-0", "csd-1"}) {
            try {
                ByteBuffer csd = format.getByteBuffer(key);
                if (csd == null) continue;
                ByteBuffer dup = csd.duplicate();
                byte[] raw = new byte[dup.remaining()];
                dup.get(raw);
                appendAnnexB(raw);
            } catch (Throwable e) {
                Log.w(TAG, "writeCsdFromFormat(" + key + "): " + e);
            }
        }
    }

    /** 规范化成 Annex-B（必要时 AVCC → 起始码）、计数 NAL/SPS/PPS、追加写入文件。 */
    private void appendAnnexB(byte[] data) {
        if (data == null || data.length == 0) return;
        byte[] annexb = toAnnexB(data);
        if (annexb == null || annexb.length == 0) {
            Log.w(TAG, "无法识别的编码包（既非 Annex-B 也不是合法 AVCC），跳过 " + data.length + " 字节");
            return;
        }
        countNals(annexb);
        try {
            streamOut.write(annexb);
            streamBytes += annexb.length;
        } catch (Throwable e) {
            Log.w(TAG, "写码流失败: " + e);
            closeStream();
        }
    }

    /** 已经是起始码的码流原样返回；否则按 4 字节长度前缀逐 NAL 加起始码。非法包返回 null。 */
    private static byte[] toAnnexB(byte[] data) {
        int len = data.length;
        if (len < 4) return null;
        if (data[0] == 0 && data[1] == 0 && (data[2] == 1 || (data[2] == 0 && data[3] == 1))) {
            return data;
        }
        ByteArrayOutputStream out = new ByteArrayOutputStream(len + 32);
        int off = 0;
        while (off + 4 <= len) {
            long n = ((data[off] & 0xFFL) << 24) | ((data[off + 1] & 0xFFL) << 16)
                    | ((data[off + 2] & 0xFFL) << 8) | (data[off + 3] & 0xFFL);
            off += 4;
            if (n <= 0 || off + n > len) return null;
            out.write(0);
            out.write(0);
            out.write(0);
            out.write(1);
            out.write(data, off, (int) n);
            off += (int) n;
        }
        if (off != len) return null;
        return out.toByteArray();
    }

    /** 扫描起始码统计 NAL 数与 SPS(7)/PPS(8) 是否存在（有效载荷里的 00 00 01 概率极低，足够用于探针）。 */
    private void countNals(byte[] annexb) {
        int i = 0;
        while (i + 3 < annexb.length) {
            if (annexb[i] == 0 && annexb[i + 1] == 0 && annexb[i + 2] == 1) {
                int header = i + 3;
                if (header < annexb.length) {
                    int type = annexb[header] & 0x1F;
                    streamNalCount++;
                    if (type == 7) streamHasSps = true;
                    else if (type == 8) streamHasPps = true;
                }
                i = header + 1;
            } else {
                i++;
            }
        }
    }

    /** 压盘并关闭码流文件（重复调用安全）。 */
    private void closeStream() {
        FileOutputStream out = streamOut;
        streamOut = null;
        if (out == null) return;
        try {
            out.flush();
            out.close();
        } catch (Throwable e) {
            Log.w(TAG, "closeStream: " + e);
        }
    }

    private void finishCodecSession() {
        if (done) return;
        codecElapsedMs = SystemClock.elapsedRealtime() - sessionStartMs;
        closeStream();
        if (codecOutputCount == 0) {
            fail("MediaCodec 已启动但 " + codecElapsedMs + "ms 内没有编码输出（config_packets=" + codecConfigCount + " total_bytes=" + codecBytes + "）");
            return;
        }
        double kbps = codecElapsedMs > 0 ? codecBytes * 8.0 / (codecElapsedMs / 1000.0) / 1000.0 : 0.0;
        double framesPerSec = codecElapsedMs > 0 ? codecOutputCount * 1000.0 / codecElapsedMs : 0.0;
        String json = "{\"status\":\"ok\",\"mode\":\"avc\",\"encoder\":\"" + escape(codecMime) + "\",\"codec\":\"" + escape(codecName)
                + "\",\"width\":" + width + ",\"height\":" + height
                + ",\"target_bitrate\":" + bitrate + ",\"target_fps\":" + targetFps + ",\"duration_ms\":" + durationMs
                + ",\"elapsed_ms\":" + codecElapsedMs + ",\"encoded_frames\":" + codecOutputCount
                + ",\"key_frames\":" + codecKeyCount + ",\"config_packets\":" + codecConfigCount
                + ",\"total_bytes\":" + codecBytes + ",\"key_bytes\":" + codecKeyBytes
                + ",\"kbps\":" + String.format(Locale.US, "%.1f", kbps)
                + ",\"first_output_ms\":" + codecFirstOutputMs + ",\"first_key_ms\":" + codecFirstKeyMs
                + ",\"frames_per_sec\":" + String.format(Locale.US, "%.2f", framesPerSec)
                // WP10h（task-59）：Annex-B 码流落盘结果（未开启 save_stream 时 path 为空、字节/NAL 为 0）
                + ",\"encoded_path\":\"" + escape(encodedPath()) + "\",\"encoded_bytes\":" + streamBytes
                + ",\"nal_count\":" + streamNalCount + ",\"has_sps_pps\":" + (streamHasSps && streamHasPps ? 1 : 0)
                + ",\"timestamp\":" + System.currentTimeMillis() + "}\n";
        writeRaw(json);
        Log.i(TAG, json.trim());
        finishWith("ok");
    }

    // ------------------------------------------------------------------
    // 收尾
    // ------------------------------------------------------------------

    private void fail(String reason) {
        if (done) return;
        Log.e(TAG, "capture failed: " + reason);
        writeState("failed", reason);
        finishWith("failed");
    }

    private void finishWith(String status) {
        done = true;
        captureTimeoutToken++;
        closeStream();
        try {
            if (handler != null) handler.removeCallbacksAndMessages(null);
            if (codecHandler != null) codecHandler.removeCallbacksAndMessages(null);
            if (display != null) display.release();
            if (projection != null) projection.stop();
            if (reader != null) reader.close();
            if (codec != null) {
                try {
                    codec.stop();
                } catch (Throwable ignored) {
                }
                codec.release();
            }
            if (codecSurface != null) codecSurface.release();
            if (thread != null) thread.quitSafely();
            if (codecThread != null) codecThread.quitSafely();
        } catch (Throwable e) {
            Log.w(TAG, "cleanup: " + e);
        }
        display = null;
        projection = null;
        reader = null;
        codec = null;
        codecSurface = null;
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

    private void writeRaw(String json) {
        try (FileOutputStream fos = new FileOutputStream(new File(getFilesDir(), STATE_NAME))) {
            fos.write(json.getBytes(StandardCharsets.UTF_8));
        } catch (Throwable e) {
            Log.w(TAG, "writeState: " + e);
        }
    }

    /** 状态文件：filesDir/host_capture.json（每次抓取覆盖），供 Rust/调试读取（status/detail/timestamp）。 */
    private void writeState(String status, String detail) {
        String json = "{"
                + "\"status\":\"" + escape(status) + "\","
                + "\"detail\":\"" + escape(detail) + "\","
                + "\"requested_frames\":" + requestedFrames + ","
                + "\"frame\":\"host_frame.png\","
                + "\"timestamp\":" + System.currentTimeMillis()
                + "}\n";
        writeRaw(json);
    }

    private static String escape(String s) {
        if (s == null) return "";
        return s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", " ");
    }

    /** 启动抓取用前台服务（Android 14+ 的 getMediaProjection 前置条件）。 */
    private void startCaptureService() {
        try {
            Intent svc = new Intent(this, CaptureService.class);
            svc.putExtra(EXTRA_FRAMES, requestedFrames);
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
                if (codec != null) {
                    codec.stop();
                    codec.release();
                }
                if (codecSurface != null) codecSurface.release();
                if (thread != null) thread.quitSafely();
                if (codecThread != null) codecThread.quitSafely();
            } catch (Throwable ignored) {
            }
        }
    }
}
