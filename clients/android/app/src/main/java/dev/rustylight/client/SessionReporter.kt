package dev.rustylight.client

import android.app.Application
import android.os.Handler
import android.os.SystemClock
import android.util.Log
import android.widget.Toast

/**
 * The optional metrics file of one session. A write that fails stops the recording and tells the
 * user once; the stream goes on. Called from the session's worker thread.
 */
internal class SessionReporter(private val application: Application, private val main: Handler) {
    private var report: SessionReport? = null
    private var start = 0L

    val active get() = report != null

    /** [hostId] names the computer the report is later sent to; null leaves it to the user. */
    fun start(enabled: Boolean, profile: VideoProfile, hostId: String?) {
        if (!enabled) return
        start = SystemClock.elapsedRealtime()
        try {
            report = SessionReport.open(application.filesDir, profile, System.currentTimeMillis(), hostId)
            event(SessionReport.Event.STARTING)
        } catch (e: Exception) {
            failed(e)
        }
    }

    /** Seconds since the report began. */
    fun elapsed(now: Long = SystemClock.elapsedRealtime()) = (now - start) / 1000.0

    fun event(event: SessionReport.Event) = write { it.event(event, elapsed()) }

    fun sample(sample: SessionReport.Sample) = write { it.sample(sample) }

    // These two lines go to the system log as well: a report is the app's private file, and a
    // television without root gives nobody else a way to it (the TV smoke test reads them there).
    fun decoder(decoder: SessionReport.Decoder) = write {
        val at = elapsed()
        Log.i("RustylightStats", decoder.json(at))
        it.decoder(decoder, at)
    }

    fun display(screen: SessionReport.Screen) = write {
        val at = elapsed()
        Log.i("RustylightStats", screen.json(at))
        it.display(screen, at)
    }

    /** The closing event and summary. `last` is asked for only while a report is being written. */
    fun finish(event: SessionReport.Event, last: () -> SessionReport.Sample) = write { report ->
        val sample = last()
        report.event(event, sample.elapsedSeconds)
        report.finish(sample)
        this.report = null
    }

    private fun write(write: (SessionReport) -> Unit) {
        val report = report ?: return
        try {
            write(report)
        } catch (e: Exception) {
            this.report = null
            try { report.close() } catch (closeError: Exception) { e.addSuppressed(closeError) }
            failed(e)
        }
    }

    private fun failed(error: Exception) {
        Log.w("RustylightStats", "Session report could not be saved", error)
        main.post {
            Toast.makeText(application, tr("Не удалось сохранить отчёт сеанса"), Toast.LENGTH_SHORT).show()
        }
    }
}
