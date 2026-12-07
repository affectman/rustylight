package dev.rustylight.client

import java.io.BufferedWriter
import java.io.File
import java.io.OutputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.Locale
import java.util.UUID

/** Records one stream on the session worker. The last completed report is published atomically. */
internal class SessionReport private constructor(
    private val temporary: File,
    private val destination: File,
    private val output: BufferedWriter,
) : AutoCloseable {
    enum class Event { STARTING, STREAM_STARTED, RECONNECTING, RESUMED, ERROR, STOPPED }

    data class Sample(
        val elapsedSeconds: Double,
        val received: Long,
        val renderedCallbacks: Long,
        val decoderDrops: Long,
        val reconnects: Long,
        val controlRttMs: Double? = null,
        val controlJitterMs: Double? = null,
        val videoQueueDrops: Long? = null,
        val submitted: Long = 0,
    ) {
        fun json(type: String): String {
            val seconds = elapsedSeconds.coerceAtLeast(0.001)
            return """{"type":"$type","elapsed_s":$elapsedSeconds,"video_received_fps":${received / seconds},"video_rendered_callback_fps":${renderedCallbacks / seconds},"video_submitted_fps":${submitted / seconds},"video_decoder_drops":$decoderDrops,"reconnect_count":$reconnects,"control_rtt_ms":$controlRttMs,"control_jitter_ms":$controlJitterMs,"video_queue_drops":$videoQueueDrops}"""
        }
    }

    fun event(event: Event, elapsedSeconds: Double) {
        line("""{"type":"event","event":"${event.name.lowercase(Locale.ROOT)}","elapsed_s":$elapsedSeconds}""")
    }

    fun sample(sample: Sample) = line(sample.json("sample"))

    fun finish(sample: Sample) {
        line(sample.json("summary"))
        output.close()
        Files.move(temporary.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE)
    }

    private fun line(json: String) {
        output.write(json)
        output.newLine()
    }

    override fun close() {
        try {
            output.close()
        } finally {
            Files.deleteIfExists(temporary.toPath())
        }
    }

    companion object {
        fun latest(filesDir: File) = File(filesDir, "session-reports/rustylight-session.jsonl")

        fun open(filesDir: File, profile: VideoProfile, startedUnixMs: Long): SessionReport {
            val destination = latest(filesDir)
            val directory = requireNotNull(destination.parentFile)
            Files.createDirectories(directory.toPath())
            val temporary = File.createTempFile("session-", ".tmp", directory)
            try {
                val report = SessionReport(temporary, destination, temporary.bufferedWriter())
                try {
                    val codec = profile.codec.name.lowercase(Locale.ROOT)
                    report.line("""{"type":"header","schema_version":1,"os":"android","report_id":"${UUID.randomUUID()}","started_unix_ms":$startedUnixMs,"profile":{"width":${profile.width},"height":${profile.height},"fps":${profile.fps},"bitrate_kbps":${profile.bitrate},"codec":"$codec","hdr":${profile.hdr}},"metric_definitions":{"video_received_fps":"Video frames received by the media pipeline per second since report start.","video_rendered_callback_fps":"MediaCodec frame-rendered callbacks per second since report start. Not a display presentation measurement.","video_submitted_fps":"Decoded video frames offered to the Surface per second since report start.","video_queue_drops":"Drops since the current transport connection started, reset on resume."}}""")
                    return report
                } catch (error: Exception) {
                    try { report.close() } catch (cleanup: Exception) { error.addSuppressed(cleanup) }
                    throw error
                }
            } catch (error: Exception) {
                try { Files.deleteIfExists(temporary.toPath()) } catch (cleanup: Exception) { error.addSuppressed(cleanup) }
                throw error
            }
        }

        fun latestHeader(filesDir: File): String? =
            latest(filesDir).takeIf { it.isFile }?.bufferedReader()?.use { it.readLine() }

        fun exportLatest(filesDir: File, expectedHeader: String, destination: () -> OutputStream) {
            latest(filesDir).bufferedReader().use { source ->
                check(source.readLine() == expectedHeader) { "The selected report was replaced" }
                destination().bufferedWriter().use {
                    it.write(expectedHeader)
                    it.newLine()
                    source.copyTo(it)
                }
            }
        }
    }
}
