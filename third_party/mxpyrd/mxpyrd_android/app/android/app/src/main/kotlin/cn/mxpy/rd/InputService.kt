package cn.mxpy.rd

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Intent
import android.graphics.Path
import android.os.Bundle
import android.os.SystemClock
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import kotlin.math.abs
import kotlin.math.hypot

/**
 * Replays the desktop viewer's mouse and keys on this phone (v0.4.0). Android
 * only lets apps inject input through an accessibility service, as whole
 * gestures: a press is collected until the button goes up and then played
 * back as a tap, a long press or a swipe along the recorded path.
 *
 * Mapping: left button = finger, right button = Back, middle button = Home,
 * wheel = swipe, Esc = Back, Home = Home, the Menu / Windows key = Recents,
 * letters / digits / space / Backspace / Enter go into the focused text field.
 */
class InputService : AccessibilityService() {
    companion object {
        @Volatile var instance: InputService? = null
        private const val TAP_SLOP = 12f
        private const val MAX_POINTS = 200
    }

    private var lastX = 0f
    private var lastY = 0f
    private var down = false
    private var downAt = 0L
    private val points = ArrayList<FloatArray>()
    private var shift = false
    private var ctrl = false

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
    }

    override fun onUnbind(intent: Intent?): Boolean {
        instance = null
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        instance = null
        super.onDestroy()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}
    override fun onInterrupt() {}

    @Synchronized
    fun pointer(action: Int, button: Int, x: Float, y: Float) {
        lastX = x; lastY = y
        when (action) {
            0 -> if (down) addPoint(x, y)
            1 -> when (button) {
                0 -> { down = true; downAt = SystemClock.uptimeMillis(); points.clear(); addPoint(x, y) }
                1 -> performGlobalAction(GLOBAL_ACTION_BACK)
                2 -> performGlobalAction(GLOBAL_ACTION_HOME)
            }
            2 -> if (button == 0 && down) {
                addPoint(x, y)
                down = false
                playStroke()
            }
        }
    }

    private fun addPoint(x: Float, y: Float) {
        val p = points.lastOrNull()
        if (p != null && abs(p[0] - x) < 2 && abs(p[1] - y) < 2) return
        if (points.size >= MAX_POINTS) points.removeAt(points.size / 2)
        points.add(floatArrayOf(x, y, (SystemClock.uptimeMillis() - downAt).toFloat()))
    }

    private fun playStroke() {
        if (points.isEmpty()) return
        val first = points.first()
        val held = SystemClock.uptimeMillis() - downAt
        val far = points.any { hypot(it[0] - first[0], it[1] - first[1]) > TAP_SLOP }
        val path = Path().apply { moveTo(first[0], first[1]) }
        val dur: Long
        if (!far) {
            // Tap or long press at one spot.
            path.lineTo(first[0] + 1, first[1] + 1)
            dur = if (held < 300) 40 else minOf(held, 5000)
        } else {
            for (i in 1 until points.size) path.lineTo(points[i][0], points[i][1])
            dur = held.coerceIn(60, 5000)
        }
        dispatch(path, dur)
        points.clear()
    }

    private fun dispatch(path: Path, dur: Long) {
        try {
            val g = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, dur)).build()
            dispatchGesture(g, null, null)
        } catch (_: Exception) {}
    }

    /** delta 120 = one notch; positive scrolls the content up (finger moves down). */
    fun wheel(delta: Int, screenH: Int) {
        if (delta == 0) return
        val dist = (abs(delta) / 120f * screenH / 8f).coerceIn(screenH / 12f, screenH / 2.5f)
        val y0 = lastY.coerceIn(dist / 2 + 1, screenH - dist / 2 - 1)
        val from = if (delta > 0) y0 - dist / 2 else y0 + dist / 2
        val to = if (delta > 0) y0 + dist / 2 else y0 - dist / 2
        dispatch(Path().apply { moveTo(lastX, from); lineTo(lastX, to) }, 150)
    }

    @Synchronized
    fun key(vk: Int, isDown: Boolean) {
        when (vk) {
            0x10, 0xA0, 0xA1 -> { shift = isDown; return }
            0x11, 0xA2, 0xA3 -> { ctrl = isDown; return }
        }
        if (!isDown) return
        when (vk) {
            0x1B -> performGlobalAction(GLOBAL_ACTION_BACK)          // Esc
            0x24 -> performGlobalAction(GLOBAL_ACTION_HOME)          // Home
            0x5B, 0x5C, 0x5D -> performGlobalAction(GLOBAL_ACTION_RECENTS) // Win / Menu
            0x08 -> editText { t, s, e -> if (s != e) Triple(t.removeRange(s, e), s, s) else if (s > 0) Triple(t.removeRange(s - 1, s), s - 1, s - 1) else null }
            0x2E -> editText { t, s, e -> if (s != e) Triple(t.removeRange(s, e), s, s) else if (s < t.length) Triple(t.removeRange(s, s + 1), s, s) else null }
            0x0D -> enter()
            else -> {
                if (ctrl) {
                    when (vk) {
                        0x41 -> focused()?.let { n -> n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, Bundle().apply {
                            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, 0)
                            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, n.text?.length ?: 0) }) }
                        0x43 -> focused()?.performAction(AccessibilityNodeInfo.ACTION_COPY)
                        0x56 -> focused()?.performAction(AccessibilityNodeInfo.ACTION_PASTE)
                        0x58 -> focused()?.performAction(AccessibilityNodeInfo.ACTION_CUT)
                    }
                    return
                }
                val c = charOf(vk) ?: return
                editText { t, s, e -> Triple(t.replaceRange(s, e, c.toString()), s + 1, s + 1) }
            }
        }
    }

    private fun charOf(vk: Int): Char? = when (vk) {
        in 0x41..0x5A -> if (shift) vk.toChar() else (vk + 32).toChar()
        in 0x30..0x39 -> if (shift) ")!@#$%^&*("[vk - 0x30] else vk.toChar()
        in 0x60..0x69 -> (vk - 0x60 + 0x30).toChar()
        0x20 -> ' '
        0xBA -> if (shift) ':' else ';'
        0xBB -> if (shift) '+' else '='
        0xBC -> if (shift) '<' else ','
        0xBD -> if (shift) '_' else '-'
        0xBE -> if (shift) '>' else '.'
        0xBF -> if (shift) '?' else '/'
        0xC0 -> if (shift) '~' else '`'
        0xDB -> if (shift) '{' else '['
        0xDC -> if (shift) '|' else '\\'
        0xDD -> if (shift) '}' else ']'
        0xDE -> if (shift) '"' else '\''
        0x6A -> '*'; 0x6B -> '+'; 0x6D -> '-'; 0x6E -> '.'; 0x6F -> '/'
        else -> null
    }

    private fun focused(): AccessibilityNodeInfo? =
        try { rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT) } catch (_: Exception) { null }

    private fun editText(f: (String, Int, Int) -> Triple<String, Int, Int>?) {
        val n = focused() ?: return
        if (!n.isEditable) return
        // A hint is reported as the text of an empty field.
        val t = if (android.os.Build.VERSION.SDK_INT >= 26 && n.isShowingHintText) "" else (n.text?.toString() ?: "")
        var s = n.textSelectionStart
        var e = n.textSelectionEnd
        if (s < 0 || s > t.length) s = t.length
        if (e < s || e > t.length) e = s
        val r = f(t, s, e) ?: return
        n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, r.first)
        })
        n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, r.second)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, r.third)
        })
    }

    private fun enter() {
        val n = focused() ?: return
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            n.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
        } else {
            editText { t, s, e -> Triple(t.replaceRange(s, e, "\n"), s + 1, s + 1) }
        }
    }

    @Synchronized
    fun releaseAll() {
        down = false
        points.clear()
        shift = false
        ctrl = false
    }
}
