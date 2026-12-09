package dev.rustylight.client

import android.content.ContentResolver
import android.content.ContentValues
import android.provider.MediaStore
import java.io.OutputStream

/** Sending the session reports a device keeps to the computers they were recorded on. */
internal object ReportUpload {
    /**
     * What sending came to: how many reports the computers took, the reports left because their
     * computer does not take reports or is not known (newest first), and the first failure.
     */
    data class Result(val sent: Int, val unsupported: List<SessionReport.Pending>, val failure: String?)

    /**
     * Sends [reports] one by one and removes each one its computer took. [send] answers "sent" or
     * "unsupported" for the client [profile], a host id and the report, or throws. After a
     * failure the rest of that computer's reports wait: an unreachable computer would make every
     * one of them wait for the connection timeout.
     */
    fun send(
        reports: List<SessionReport.Pending>,
        profile: () -> ByteArray?,
        send: (ByteArray, String, ByteArray) -> String,
    ): Result {
        val client = try { profile() } catch (error: Exception) {
            return Result(0, emptyList(), error.message ?: error.javaClass.simpleName)
        }
        var sent = 0
        var failure: String? = null
        val unsupported = mutableListOf<SessionReport.Pending>()
        val refusing = mutableSetOf<String>()
        val failed = mutableSetOf<String>()
        for (report in reports) {
            val host = report.hostId
            when {
                host == null || client == null || host in refusing -> unsupported += report
                host in failed -> Unit
                else -> try {
                    if (send(client, host, report.file.readBytes()) == "sent") {
                        SessionReport.remove(report)
                        sent++
                    } else {
                        refusing += host
                        unsupported += report
                    }
                } catch (error: Exception) {
                    failed += host
                    if (failure == null) failure = error.message ?: error.javaClass.simpleName
                }
            }
        }
        return Result(sent, unsupported, failure)
    }

    /**
     * A new file named [name] in the shared Downloads folder, for a TV without the system file
     * picker, and what makes it visible once written. Needs no permission from Android 10 on.
     */
    fun openDownload(resolver: ContentResolver, name: String): Pair<OutputStream, () -> Unit> {
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, "application/octet-stream")
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = checkNotNull(resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)) { "Downloads is unavailable" }
        val output = try {
            checkNotNull(resolver.openOutputStream(uri, "w")) { "Downloads is unavailable" }
        } catch (error: Exception) {
            resolver.delete(uri, null, null)
            throw error
        }
        return output to {
            resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
        }
    }
}
