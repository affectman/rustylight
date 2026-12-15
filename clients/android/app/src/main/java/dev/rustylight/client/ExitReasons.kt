package dev.rustylight.client

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.core.content.edit
import java.util.Base64

/**
 * How earlier processes of the app ended, as Android recorded it (Android 11 and later), and
 * the session reports those processes left unfinished. A crash on a TV used to reach nobody:
 * the report of the very session that crashed stayed a temporary file, and the reason stayed
 * in a system log no user can read. At the next start both become a report the launcher
 * sends to the computer like any other.
 */
internal object ExitReasons {
    /** An end of a process nobody asked for. [trace] is what Android kept of it. */
    data class Exit(
        val unixMs: Long,
        val reason: String,
        val description: String?,
        val process: String?,
        val status: Int,
        val pssKb: Long,
        val rssKb: Long,
        val trace: ByteArray? = null,
    ) {
        /** Whether the app itself failed, as opposed to the system taking its memory back. */
        val failure get() = reason != "low_memory"

        /** A record for a session report. The trace is a tombstone or the stacks of an ANR. */
        fun line(): String {
            val trace = trace?.let { "\"${Base64.getEncoder().encodeToString(it)}\"" } ?: "null"
            return """{"type":"process_exit","unix_ms":$unixMs,"reason":"$reason","description":${SessionReport.quote(description)},"process":${SessionReport.quote(process)},"status":$status,"pss_kb":$pssKb,"rss_kb":$rssKb,"trace_base64":$trace}"""
        }
    }

    /** As much of a trace as a report carries: the start names the thread and the fault. */
    const val TRACE_LIMIT = 256 * 1024
    private const val PREFERENCES = "rustylight-exits"
    private const val CHECKED = "checked_unix_ms"
    /** A report nobody wrote to for this long belongs to a process that is gone. */
    private const val SETTLED_MS = 30_000L
    @Volatile private var collected = false

    /**
     * The ends worth a report. The others are the user or the system closing the app in the
     * ordinary way; a process killed by a signal is one of those too on many devices.
     */
    fun name(reason: Int): String? = when (reason) {
        ApplicationExitInfo.REASON_CRASH -> "crash"
        ApplicationExitInfo.REASON_CRASH_NATIVE -> "crash_native"
        ApplicationExitInfo.REASON_ANR -> "anr"
        ApplicationExitInfo.REASON_INITIALIZATION_FAILURE -> "initialization_failure"
        ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE -> "excessive_resource_usage"
        ApplicationExitInfo.REASON_LOW_MEMORY -> "low_memory"
        else -> null
    }

    /** The first [TRACE_LIMIT] bytes of a trace. */
    internal fun head(input: java.io.InputStream): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        while (out.size() < TRACE_LIMIT) {
            val read = input.read(buffer, 0, minOf(buffer.size, TRACE_LIMIT - out.size()))
            if (read < 0) break
            out.write(buffer, 0, read)
        }
        return out.toByteArray()
    }

    /** The unasked ends after [sinceUnixMs], oldest first. None before Android 11. */
    fun since(context: Context, sinceUnixMs: Long): List<Exit> {
        if (Build.VERSION.SDK_INT < 30) return emptyList()
        val manager = context.getSystemService(ActivityManager::class.java) ?: return emptyList()
        return try {
            manager.getHistoricalProcessExitReasons(context.packageName, 0, 16)
                .filter { it.timestamp > sinceUnixMs }
                .mapNotNull { info ->
                    val reason = name(info.reason) ?: return@mapNotNull null
                    val trace = runCatching {
                        info.traceInputStream?.use(::head)?.takeIf(ByteArray::isNotEmpty)
                    }.getOrNull()
                    Exit(info.timestamp, reason, info.description, info.processName, info.status, info.pss, info.rss, trace)
                }
                .sortedBy { it.unixMs }
        } catch (error: RuntimeException) {
            Log.w("RustylightStats", "Android did not say how the app ended", error)
            emptyList()
        }
    }

    /**
     * Once for a process, before it starts a stream: publish the reports earlier processes left
     * unfinished, with what Android says about how those processes ended. Returns whether the
     * app itself failed since the last look, so that the launcher can say that a report waits.
     */
    fun collect(context: Context, nowUnixMs: Long = System.currentTimeMillis()): Boolean {
        if (collected) return false
        collected = true
        return try {
            val preferences = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            // The first look reports nothing older than itself: what ended before this version
            // was installed is not news.
            val checked = preferences.getLong(CHECKED, nowUnixMs)
            val exits = since(context, checked)
            preferences.edit { putLong(CHECKED, nowUnixMs) }
            SessionReport.adoptUnfinished(context.filesDir, exits.map(Exit::line), nowUnixMs - SETTLED_MS)
            exits.any(Exit::failure)
        } catch (error: Exception) {
            Log.w("RustylightStats", "Unfinished session reports were not published", error)
            false
        }
    }
}
