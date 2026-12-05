package cn.mxpy.rd

import android.content.Context
import java.io.File
import java.io.PrintWriter
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import mxpyrdcore.Mxpyrdcore

/**
 * Keeps crash reports for the log page (v0.4.0): Java / Kotlin exceptions
 * through the default handler, Go panics through debug.SetCrashOutput. The
 * next start shows them in the log and deletes the files.
 */
object CrashLog {
    @Volatile private var installed = false

    private fun javaFile(c: Context) = File(c.filesDir, "crash-java.txt")
    private fun goFile(c: Context) = File(c.filesDir, "crash-go.txt")

    @Synchronized
    fun install(c: Context) {
        if (installed) return
        installed = true
        val f = javaFile(c)
        val prev = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { t, e ->
            try {
                val sw = StringWriter()
                e.printStackTrace(PrintWriter(sw))
                val ts = SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date())
                f.appendText("$ts 线程 ${t.name}\n$sw\n")
            } catch (_: Throwable) {}
            prev?.uncaughtException(t, e)
        }
        try { Mxpyrdcore.setCrashFile(goFile(c).path) } catch (_: Throwable) {}
    }

    fun take(c: Context): String {
        val sb = StringBuilder()
        for (f in listOf(javaFile(c), goFile(c))) {
            try {
                if (f.exists() && f.length() > 0) {
                    val t = f.readText()
                    sb.append(if (t.length > 20000) t.substring(0, 20000) else t).append('\n')
                }
                f.delete()
            } catch (_: Throwable) {}
        }
        return sb.toString().trim()
    }
}
