package cn.mxpy.rd

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import java.io.ByteArrayOutputStream

/**
 * MediaCodec H.264 encoder fed with I420 frames from the Go core (v0.4.0).
 * Synchronous: each [encode] queues one frame and returns whatever output is
 * ready; SPS / PPS are put in front of every keyframe.
 */
class H264Encoder(private val w: Int, private val h: Int, fps: Int, kbps: Int) {
    private val codec: MediaCodec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    private val info = MediaCodec.BufferInfo()
    private val frameUs = 1_000_000L / maxOf(fps, 1)
    private var pts = 0L
    private var config: ByteArray? = null
    val name: String = codec.name

    init {
        val f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
        f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
        f.setInteger(MediaFormat.KEY_BIT_RATE, maxOf(kbps, 200) * 1000)
        f.setInteger(MediaFormat.KEY_FRAME_RATE, maxOf(fps, 1))
        f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10)
        f.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
        if (Build.VERSION.SDK_INT >= 29) f.setInteger(MediaFormat.KEY_PREPEND_HEADER_TO_SYNC_FRAMES, 1)
        if (Build.VERSION.SDK_INT >= 30) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        f.setInteger(MediaFormat.KEY_PRIORITY, 0)
        try {
            codec.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (e: Exception) {
            // Some encoders reject the profile / level / latency hints.
            val g = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
            g.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
            g.setInteger(MediaFormat.KEY_BIT_RATE, maxOf(kbps, 200) * 1000)
            g.setInteger(MediaFormat.KEY_FRAME_RATE, maxOf(fps, 1))
            g.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10)
            codec.reset()
            codec.configure(g, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        }
        codec.start()
    }

    fun setBitrate(kbps: Int) {
        try {
            codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, maxOf(kbps, 200) * 1000) })
        } catch (_: Exception) {}
    }

    fun encode(i420: ByteArray, forceKey: Boolean): ByteArray {
        if (forceKey) {
            try { codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) } catch (_: Exception) {}
        }
        val idx = codec.dequeueInputBuffer(20_000)
        if (idx >= 0) {
            val size = w * h * 3 / 2
            val img = try { codec.getInputImage(idx) } catch (e: Exception) { null }
            if (img != null) {
                writePlane(img.planes[0], i420, 0, w, h)
                writePlane(img.planes[1], i420, w * h, w / 2, h / 2)
                writePlane(img.planes[2], i420, w * h + w * h / 4, w / 2, h / 2)
            } else {
                // No Image API: assume planar I420 in a flat buffer.
                codec.getInputBuffer(idx)?.apply { clear(); put(i420, 0, minOf(size, remaining())) }
            }
            codec.queueInputBuffer(idx, 0, size, pts, 0)
            pts += frameUs
        }
        val out = ByteArrayOutputStream()
        var timeout = 15_000L
        while (true) {
            val o = codec.dequeueOutputBuffer(info, timeout)
            timeout = 0
            when {
                o >= 0 -> {
                    val b = codec.getOutputBuffer(o)
                    if (b != null && info.size > 0) {
                        b.position(info.offset); b.limit(info.offset + info.size)
                        val bytes = ByteArray(info.size)
                        b.get(bytes)
                        if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                            config = bytes
                        } else {
                            if (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0 && !hasSps(bytes)) config?.let { out.write(it) }
                            out.write(bytes)
                        }
                    }
                    codec.releaseOutputBuffer(o, false)
                }
                o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val f = codec.outputFormat
                    val a = f.getByteBuffer("csd-0"); val c = f.getByteBuffer("csd-1")
                    if (a != null) {
                        val s = ByteArrayOutputStream()
                        a.rewind(); s.write(ByteArray(a.remaining()).also { a.get(it) })
                        c?.let { it.rewind(); s.write(ByteArray(it.remaining()).also { x -> it.get(x) }) }
                        config = s.toByteArray()
                    }
                }
                else -> break
            }
        }
        return out.toByteArray()
    }

    private fun writePlane(p: android.media.Image.Plane, src: ByteArray, off: Int, pw: Int, ph: Int) {
        val buf = p.buffer
        val rs = p.rowStride
        val ps = p.pixelStride
        for (y in 0 until ph) {
            val s = off + y * pw
            if (ps == 1) {
                buf.position(y * rs)
                buf.put(src, s, pw)
            } else {
                var i = y * rs
                val lim = buf.limit()
                for (x in 0 until pw) {
                    if (i >= lim) break
                    buf.put(i, src[s + x])
                    i += ps
                }
            }
        }
    }

    private fun hasSps(b: ByteArray): Boolean {
        var i = 0
        while (i + 3 < b.size && i < 64) {
            if (b[i].toInt() == 0 && b[i + 1].toInt() == 0 && b[i + 2].toInt() == 1) return (b[i + 3].toInt() and 0x1f) == 7
            i++
        }
        return false
    }

    fun close() {
        try { codec.stop() } catch (_: Exception) {}
        try { codec.release() } catch (_: Exception) {}
    }
}
