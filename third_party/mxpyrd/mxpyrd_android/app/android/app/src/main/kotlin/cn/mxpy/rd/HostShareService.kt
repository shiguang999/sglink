package cn.mxpy.rd

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.Display
import android.view.WindowManager
import mxpyrdcore.HostListener
import mxpyrdcore.HostService
import mxpyrdcore.Mxpyrdcore

/**
 * v0.4.0: shares this phone's screen with a desktop viewer. MediaProjection
 * renders into an ImageReader; frames go to the Go core (HostService), which
 * runs the same host protocol as the Windows program. The viewer's mouse and
 * keys come back through HostListener and are replayed by [InputService].
 * H.264 is encoded by [H264Encoder] (MediaCodec) when the viewer can decode it.
 */
class HostShareService : Service() {
    companion object {
        const val ACTION_START = "cn.mxpy.rd.HOST_START"
        const val ACTION_STOP = "cn.mxpy.rd.HOST_STOP"
        const val EXTRA_RESULT = "result"
        const val EXTRA_DATA = "data"
        const val EXTRA_OPTS = "opts"
        private const val CHANNEL = "host_share"
        private const val NOTIFY_ID = 7301

        /** Events for Flutter (type, data); set by MainActivity. */
        @Volatile var emit: ((String, Map<String, Any?>) -> Unit)? = null

        @Volatile var instance: HostShareService? = null

        /** Last state for a page opened while sharing. */
        @Volatile var lastState: Map<String, Any?> = mapOf("state" to 0, "message" to "未共享")
        @Volatile var lastId: String = ""
        @Volatile var lastClient: String = ""

        fun send(type: String, data: Map<String, Any?>) { emit?.invoke(type, data) }
    }

    private var thread: HandlerThread? = null
    private var handler: Handler? = null
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var reader: ImageReader? = null
    private var core: HostService? = null
    private var encoder: H264Encoder? = null
    private var wake: PowerManager.WakeLock? = null
    private var capW = 0
    private var capH = 0
    private var realW = 0
    private var realH = 0
    private var dpi = 0
    private var frameBuf = ByteArray(0)
    private var lastPush = 0L
    private var pending = false
    private var displayListener: DisplayManager.DisplayListener? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> { shutdown("已停止共享"); return START_NOT_STICKY }
            ACTION_START -> {
                startForegroundCompat()
                try {
                    begin(intent)
                } catch (e: Exception) {
                    log("启动共享失败：${e.message}")
                    state(3, "启动共享失败：${e.message}")
                    shutdown(null)
                }
            }
        }
        return START_NOT_STICKY
    }

    private fun log(m: String) = send("log", mapOf("message" to "[被控] $m"))

    private fun state(s: Int, m: String) {
        lastState = mapOf("state" to s, "message" to m)
        send("host", lastState)
        if (s == 2) updateNotification(m)
    }

    private fun startForegroundCompat() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= 26 && nm.getNotificationChannel(CHANNEL) == null) {
            nm.createNotificationChannel(NotificationChannel(CHANNEL, "屏幕共享", NotificationManager.IMPORTANCE_LOW))
        }
        val n = notification("正在启动屏幕共享…")
        if (Build.VERSION.SDK_INT >= 29) startForeground(NOTIFY_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
        else startForeground(NOTIFY_ID, n)
    }

    private fun notification(text: String): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), flags)
        val stop = PendingIntent.getService(this, 1, Intent(this, HostShareService::class.java).setAction(ACTION_STOP), flags)
        val b = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(this, CHANNEL) else @Suppress("DEPRECATION") Notification.Builder(this)
        return b.setContentTitle("墨雪飘影远程 · 屏幕共享中")
            .setContentText(text)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setOngoing(true)
            .setContentIntent(open)
            .addAction(Notification.Action.Builder(null, "停止共享", stop).build())
            .build()
    }

    private fun updateNotification(text: String) {
        (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).notify(NOTIFY_ID, notification(text))
    }

    @Suppress("DEPRECATION")
    private fun realSize(): Pair<Int, Int> {
        val wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
        return if (Build.VERSION.SDK_INT >= 30) {
            val b = wm.maximumWindowMetrics.bounds
            Pair(b.width(), b.height())
        } else {
            val m = DisplayMetrics()
            wm.defaultDisplay.getRealMetrics(m)
            Pair(m.widthPixels, m.heightPixels)
        }
    }

    /**
     * Capture size: the real size scaled so the shorter side is at most 1080
     * and the longer at most 1920 (what phone H.264 encoders reliably take),
     * even.
     */
    private fun captureSize(w: Int, h: Int): Pair<Int, Int> {
        val short = minOf(w, h)
        val long = maxOf(w, h)
        val s = minOf(1.0, 1080.0 / short, 1920.0 / long)
        return Pair(((w * s).toInt()) and 1.inv(), ((h * s).toInt()) and 1.inv())
    }

    private fun begin(intent: Intent) {
        val result = intent.getIntExtra(EXTRA_RESULT, Activity.RESULT_CANCELED)
        val data: Intent? = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(EXTRA_DATA, Intent::class.java)
                            else @Suppress("DEPRECATION") intent.getParcelableExtra(EXTRA_DATA)
        @Suppress("UNCHECKED_CAST")
        val o = (intent.getSerializableExtra(EXTRA_OPTS) as? HashMap<String, Any?>) ?: hashMapOf()
        if (result != Activity.RESULT_OK || data == null) throw IllegalStateException("没有获得录屏授权")
        shutdownCapture()

        val t = HandlerThread("host-capture").also { it.start() }
        thread = t
        val h = Handler(t.looper)
        handler = h

        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        wake = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "mxpyrd:host").also { it.acquire() }

        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val p = mpm.getMediaProjection(result, data) ?: throw IllegalStateException("录屏授权无效")
        projection = p
        p.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() { h.post { shutdown("录屏已被系统或用户停止") } }
        }, h)

        val (rw, rh) = realSize()
        realW = rw; realH = rh
        dpi = resources.displayMetrics.densityDpi
        val (cw, ch) = captureSize(rw, rh)
        capW = cw; capH = ch
        val r = newReader(cw, ch, h)
        display = p.createVirtualDisplay("mxpyrd-host", cw, ch, dpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, r.surface, null, h)
        log("录屏开始：${Build.MANUFACTURER} ${Build.MODEL}，Android ${Build.VERSION.RELEASE}（API ${Build.VERSION.SDK_INT}），屏幕 ${rw}x${rh}，采集 ${cw}x${ch}")

        val dm = getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
        val dl = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(id: Int) {}
            override fun onDisplayRemoved(id: Int) {}
            override fun onDisplayChanged(id: Int) { if (id == Display.DEFAULT_DISPLAY) onRotate() }
        }
        dm.registerDisplayListener(dl, h)
        displayListener = dl

        val c = Mxpyrdcore.newHostService(listener)
        core = c
        c.setScreenSize(rw.toLong(), rh.toLong())
        val ho = Mxpyrdcore.newHostOptions()
        ho.setPassword(o["password"] as? String ?: "")
        ho.setLANPort((o["lanPort"] as? Number ?: 0).toLong())
        ho.setServer(o["server"] as? String ?: "")
        ho.setToken(o["token"] as? String ?: "")
        ho.setServerKey(o["serverKey"] as? String ?: "")
        ho.setMode(o["mode"] as? String ?: "auto")
        ho.setSTUN(o["stun"] as? String ?: "")
        ho.setDeviceKey(o["deviceKey"] as? String ?: "")
        ho.setID(o["id"] as? String ?: "")
        ho.setAllowControl(o["allowControl"] as? Boolean ?: true)
        ho.setCodec(o["codec"] as? String ?: "auto")
        instance = this
        c.start(ho)
    }

    private fun newReader(w: Int, h: Int, hd: Handler): ImageReader {
        val r = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)
        r.setOnImageAvailableListener({ schedule() }, hd)
        reader = r
        return r
    }

    /** At most ~30 pushes per second; the newest picture always goes out. */
    private fun schedule() {
        if (pending) return
        pending = true
        val wait = 33 - (SystemClock.uptimeMillis() - lastPush)
        handler?.postDelayed({ pending = false; pushLatest() }, if (wait > 0) wait else 0)
    }

    private fun pushLatest() {
        val r = reader ?: return
        val img = try { r.acquireLatestImage() } catch (e: Throwable) { null } ?: return
        try {
            val plane = img.planes[0]
            val buf = plane.buffer
            val n = buf.remaining()
            if (frameBuf.size != n) frameBuf = ByteArray(n)
            buf.get(frameBuf, 0, n)
            lastPush = SystemClock.uptimeMillis()
            core?.pushFrame(img.width.toLong(), img.height.toLong(), plane.rowStride.toLong(), frameBuf)
        } catch (e: Throwable) {
            log("抓屏出错：$e")
        } finally {
            img.close()
        }
    }

    private fun onRotate() {
        val (rw, rh) = realSize()
        if (rw == realW && rh == realH) return
        realW = rw; realH = rh
        val (cw, ch) = captureSize(rw, rh)
        capW = cw; capH = ch
        val h = handler ?: return
        val old = reader
        val r = newReader(cw, ch, h)
        display?.resize(cw, ch, dpi)
        display?.surface = r.surface
        old?.close()
        core?.setScreenSize(rw.toLong(), rh.toLong())
        log("屏幕方向改变：${rw}x${rh}，采集 ${cw}x${ch}")
    }

    private val listener = object : HostListener {
        override fun onHostState(state: Long, message: String) { state(state.toInt(), message) }
        override fun onHostID(id: String) { lastId = id; send("hostId", mapOf("id" to id)) }
        override fun onHostClient(name: String, connected: Boolean) {
            lastClient = if (connected) name else ""
            send("hostClient", mapOf("name" to name, "connected" to connected))
            updateNotification(if (connected) "$name 正在查看/控制本机" else "等待连接")
            if (!connected) InputService.instance?.releaseAll()
        }
        override fun onHostLog(message: String) = log(message)
        override fun onPointer(action: Long, button: Long, x: Long, y: Long) {
            val s = InputService.instance ?: return
            s.pointer(action.toInt(), button.toInt(), x * realW / 65535f, y * realH / 65535f)
        }
        override fun onWheel(delta: Long) { InputService.instance?.wheel(delta.toInt(), realH) }
        override fun onKey(vk: Long, down: Boolean) { InputService.instance?.key(vk.toInt(), down) }
        override fun onReleaseAll() { InputService.instance?.releaseAll() }

        override fun encoderOpen(width: Long, height: Long, fps: Long, kbps: Long): Boolean {
            encoder?.close()
            encoder = null
            return try {
                encoder = H264Encoder(width.toInt(), height.toInt(), fps.toInt(), kbps.toInt())
                log("MediaCodec H.264 编码器：${encoder?.name}，${width}x${height}，$kbps kbps")
                true
            } catch (e: Throwable) {
                log("MediaCodec H.264 编码器打开失败：$e，改用 JPEG")
                false
            }
        }
        override fun encodeFrame(i420: ByteArray, forceKey: Boolean): ByteArray =
            try { encoder?.encode(i420, forceKey) ?: ByteArray(0) } catch (e: Throwable) {
                log("H.264 编码出错：$e"); ByteArray(0)
            }
        override fun encoderBitrate(kbps: Long) { encoder?.setBitrate(kbps.toInt()) }
        override fun encoderClose() { encoder?.close(); encoder = null }
    }

    fun setAllowControl(v: Boolean) = core?.setAllowControl(v)
    fun kick() = core?.kick()
    fun lanAddr(): String = core?.lanAddr() ?: ""

    private fun shutdownCapture() {
        displayListener?.let { (getSystemService(Context.DISPLAY_SERVICE) as DisplayManager).unregisterDisplayListener(it) }
        displayListener = null
        display?.release(); display = null
        reader?.close(); reader = null
        projection?.stop(); projection = null
    }

    private fun shutdown(message: String?) {
        val c = core
        core = null
        c?.stop()
        InputService.instance?.releaseAll()
        shutdownCapture()
        encoder?.close(); encoder = null
        thread?.quitSafely(); thread = null; handler = null
        wake?.let { if (it.isHeld) it.release() }; wake = null
        instance = null
        lastClient = ""
        if (message != null) state(0, message)
        if (Build.VERSION.SDK_INT >= 24) stopForeground(STOP_FOREGROUND_REMOVE) else @Suppress("DEPRECATION") stopForeground(true)
        stopSelf()
    }

    override fun onDestroy() {
        if (core != null) shutdown("已停止共享")
        super.onDestroy()
    }
}
