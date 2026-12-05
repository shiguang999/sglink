package cn.mxpy.rd

import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import io.flutter.view.TextureRegistry
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * Hardware H.264 / HEVC decoder rendering into a Flutter SurfaceProducer.
 * Access units arrive from the Go core on its goroutines; a dedicated thread
 * feeds MediaCodec and releases each output buffer to the surface at once
 * (no frame pacing: lowest latency).
 */
class VideoDecoder(
    private val producer: TextureRegistry.SurfaceProducer,
    private val log: (String) -> Unit,
    private val needKey: () -> Unit,
) {
    private class AU(val data: ByteArray, val key: Boolean)

    private val queue = LinkedBlockingQueue<AU>()
    @Volatile private var codecType = 0
    @Volatile private var width = 0
    @Volatile private var height = 0
    @Volatile private var dirty = false // (re)configure before next key frame
    @Volatile private var running = true
    private var codec: MediaCodec? = null
    private var waitKey = true
    private var pts = 0L

    private val thread = Thread({ loop() }, "mxpyrd-decoder").apply { start() }

    fun configure(type: Int, w: Int, h: Int) {
        codecType = type; width = w; height = h
        producer.setSize(w, h)
        dirty = true
    }

    @Volatile private var surfaceGone = false

    /** The surface was recreated (app came back from background). */
    fun surfaceChanged() { surfaceGone = false; queue.clear(); dirty = true }

    /** The surface is going away (app went to background). */
    fun surfaceLost() { surfaceGone = true }

    /** Drop everything and wait for the next key frame. */
    fun reset() { queue.clear(); dirty = true }

    fun push(data: ByteArray, key: Boolean) {
        if (queue.size > 30) {
            // Decoder can't keep up (or was stalled): skip to a fresh key frame.
            queue.clear()
            dirty = true
            log("解码跟不上（积压 30 帧），丢弃并请求关键帧")
            needKey()
        }
        queue.offer(AU(data, key))
    }

    fun release() {
        running = false
        thread.interrupt()
        try { thread.join(500) } catch (_: InterruptedException) {}
        closeCodec()
    }

    private fun closeCodec() {
        try { codec?.stop() } catch (_: Exception) {}
        try { codec?.release() } catch (_: Exception) {}
        codec = null
    }

    private fun loop() {
        val info = MediaCodec.BufferInfo()
        while (running) {
            val au = try { queue.poll(5, TimeUnit.MILLISECONDS) } catch (_: InterruptedException) { break }
            if (surfaceGone) {
                if (codec != null) closeCodec()
                dirty = true
                continue
            }
            try {
                if (au != null) feed(au)
                drain(info)
            } catch (e: Exception) {
                Log.w(TAG, "decoder error: $e")
                log("视频解码出错：$e，重建解码器并请求关键帧")
                closeCodec()
                waitKey = true
                needKey()
            }
        }
    }

    private fun feed(au: AU) {
        if (dirty) {
            if (!au.key) { waitKey = true; return }
            dirty = false
            closeCodec()
            codec = create(au.data)
            waitKey = false
        }
        if (waitKey) {
            if (!au.key) return
            waitKey = false
        }
        val c = codec ?: run { if (au.key) { dirty = true; feed(au) }; return }
        val idx = c.dequeueInputBuffer(20_000)
        if (idx < 0) {
            // No input buffer: the decoder is stuck behind; resync.
            waitKey = true
            needKey()
            return
        }
        val buf: ByteBuffer = c.getInputBuffer(idx)!!
        buf.clear()
        if (au.data.size > buf.capacity()) {
            c.queueInputBuffer(idx, 0, 0, 0, 0)
            waitKey = true
            needKey()
            return
        }
        buf.put(au.data)
        pts += 16_666
        c.queueInputBuffer(idx, 0, au.data.size, pts, if (au.key) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0)
    }

    private fun drain(info: MediaCodec.BufferInfo) {
        val c = codec ?: return
        while (true) {
            val out = c.dequeueOutputBuffer(info, 0)
            if (out >= 0) {
                c.releaseOutputBuffer(out, true)
            } else if (out == MediaCodec.INFO_TRY_AGAIN_LATER) {
                return
            }
            // INFO_OUTPUT_FORMAT_CHANGED / buffers changed: keep draining.
        }
    }

    private fun create(keyAU: ByteArray): MediaCodec {
        val mime = if (codecType == 2) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        val f = MediaFormat.createVideoFormat(mime, width, height)
        val nals = splitNals(keyAU)
        if (codecType == 2) {
            // HEVC: VPS (32) + SPS (33) + PPS (34) together in csd-0.
            val ps = nals.filter { val t = (it[startLen(it)].toInt() shr 1) and 0x3f; t in 32..34 }
            if (ps.isNotEmpty()) f.setByteBuffer("csd-0", ByteBuffer.wrap(ps.reduce { a, b -> a + b }))
        } else {
            nals.firstOrNull { (it[startLen(it)].toInt() and 0x1f) == 7 }?.let { f.setByteBuffer("csd-0", ByteBuffer.wrap(it)) }
            nals.firstOrNull { (it[startLen(it)].toInt() and 0x1f) == 8 }?.let { f.setByteBuffer("csd-1", ByteBuffer.wrap(it)) }
        }
        f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, maxOf(width * height, 1 shl 20))
        if (Build.VERSION.SDK_INT >= 30) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        f.setInteger(MediaFormat.KEY_PRIORITY, 0)
        // Vendor low-latency switches (ignored where unknown).
        f.setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
        f.setInteger("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1)
        f.setInteger("vendor.rtc-ext-dec-low-latency.enable", 1)
        val c = MediaCodec.createDecoderByType(mime)
        c.configure(f, producer.surface, null, 0)
        c.start()
        Log.i(TAG, "decoder ${c.name} $mime ${width}x$height")
        log("视频解码器：${c.name}（${if (codecType == 2) "H.265" else "H.264"} ${width}x$height，系统硬件解码）")
        return c
    }

    companion object {
        private const val TAG = "mxpyrd"

        fun hasHevc(): Boolean = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
            !info.isEncoder && info.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, true) } &&
                (Build.VERSION.SDK_INT < 29 || info.isHardwareAccelerated)
        }

        private fun startLen(n: ByteArray) = if (n.size > 3 && n[2].toInt() == 1) 3 else 4

        /** Splits an Annex-B buffer into NAL units, each with its start code. */
        fun splitNals(b: ByteArray): List<ByteArray> {
            val starts = ArrayList<Int>()
            var i = 0
            while (i + 3 <= b.size) {
                if (b[i].toInt() == 0 && b[i + 1].toInt() == 0) {
                    if (b[i + 2].toInt() == 1) { starts.add(i); i += 3; continue }
                    if (i + 4 <= b.size && b[i + 2].toInt() == 0 && b[i + 3].toInt() == 1) { starts.add(i); i += 4; continue }
                }
                i++
            }
            return starts.mapIndexed { k, s -> b.copyOfRange(s, if (k + 1 < starts.size) starts[k + 1] else b.size) }
                .filter { it.size > startLen(it) }
        }
    }
}
