package dev.rustylight.client

import android.os.Build
import java.io.BufferedWriter
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.Locale
import java.util.UUID

/**
 * Records one stream on the session worker. Each finished report is published atomically as
 * its own file, in a folder named after the computer the session ran on, and waits there until
 * the launcher sends it to that computer. The computer's address is never written.
 */
internal class SessionReport private constructor(
    private val temporary: File,
    private val destination: File,
    private val output: BufferedWriter,
) : AutoCloseable {
    enum class Event { STARTING, STREAM_STARTED, RECONNECTING, RESUMED, ERROR, STOPPED }

    /** Characters written so far; the text is ASCII but for the device's name. */
    private var written = 0L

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
        val latencyMs: Double? = null,
        val hostBitrateMbps: Double? = null,
        val videoQueueMs: Double? = null,
        val audioDrops: Long? = null,
        val inputWaits: Long = 0,
        val keyframeRequests: Long = 0,
        val skippedFrames: Long = 0,
    ) {
        fun json(type: String): String {
            val seconds = elapsedSeconds.coerceAtLeast(0.001)
            return """{"type":"$type","elapsed_s":$elapsedSeconds,"video_received_fps":${received / seconds},"video_rendered_callback_fps":${renderedCallbacks / seconds},"video_submitted_fps":${submitted / seconds},"video_decoder_drops":$decoderDrops,"reconnect_count":$reconnects,"control_rtt_ms":$controlRttMs,"control_jitter_ms":$controlJitterMs,"video_queue_drops":$videoQueueDrops,"latency_ms":$latencyMs,"host_bitrate_mbps":$hostBitrateMbps,"video_queue_ms":$videoQueueMs,"audio_drops":$audioDrops,"video_input_waits":$inputWaits,"video_keyframe_requests":$keyframeRequests,"video_skipped_frames":$skippedFrames}"""
        }
    }

    /** A finished report waiting to be sent: [hostId] is null when the computer is not known. */
    data class Pending(val file: File, val hostId: String?)

    /**
     * The video decoder that runs: its name, the media path ("native" or "java"), the configure
     * attempt it accepted with the options of that attempt, and the output format it announced.
     * A decoder that accepts every frame and shows a part of them is told apart by these.
     */
    data class Decoder(val name: String, val path: String, val attempt: Int, val options: List<String>, val outputFormat: String?) {
        /** The line of the report. */
        fun json(elapsedSeconds: Double): String {
            val keys = options.joinToString(",") { quote(it) }
            return """{"type":"decoder","elapsed_s":$elapsedSeconds,"name":${quote(name)},"path":${quote(path)},"configure_attempt":$attempt,"options":[$keys],"output_format":${quote(outputFormat)}}"""
        }
    }

    data class Mode(val width: Int, val height: Int, val refreshHz: Float) {
        fun json() = """{"width":$width,"height":$height,"refresh_hz":${if (refreshHz.isFinite()) refreshHz.toString() else "null"}}"""
    }

    /** The mode the screen is in, and the one the player asked the system for, if it asked. */
    data class Screen(val mode: Mode, val requested: Mode?) {
        /** The line of the report. */
        fun json(elapsedSeconds: Double) =
            """{"type":"display","elapsed_s":$elapsedSeconds,"mode":${mode.json()},"requested":${requested?.json() ?: "null"}}"""
    }

    fun event(event: Event, elapsedSeconds: Double) {
        line("""{"type":"event","event":"${event.name.lowercase(Locale.ROOT)}","elapsed_s":$elapsedSeconds}""")
    }

    fun decoder(decoder: Decoder, elapsedSeconds: Double) = line(decoder.json(elapsedSeconds))

    fun display(screen: Screen, elapsedSeconds: Double) = line(screen.json(elapsedSeconds))

    /** Samples stop at [SAMPLE_LIMIT], so even a very long session stays one report the host takes. */
    fun sample(sample: Sample) {
        if (written < SAMPLE_LIMIT) line(sample.json("sample"))
    }

    fun finish(sample: Sample) {
        line(sample.json("summary"))
        output.close()
        Files.move(temporary.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE)
        // The reports folder is two levels up: session-reports/<computer>/<report>.
        destination.parentFile?.parentFile?.let(::prune)
    }

    private fun line(json: String) {
        // A plain line feed on every system, so the count is exact and every report reads the same.
        output.write(json)
        output.write("\n")
        written += json.length + 1
    }

    override fun close() {
        try {
            output.close()
        } finally {
            Files.deleteIfExists(temporary.toPath())
        }
    }

    companion object {
        /** Finished reports kept on the device; older ones go when a new one is published. */
        const val MAX_REPORTS = 20
        /** Rustyshine takes reports up to 8 MiB; summary and events still fit after this. */
        const val SAMPLE_LIMIT = 6L * 1024 * 1024
        private const val FOLDER = "session-reports"
        /** Reports of a session whose computer the client could not name. */
        private const val NO_HOST = "_unknown"
        /** The one report versions before 1.6 kept, straight in the reports folder. */
        private const val LEGACY = "rustylight-session.jsonl"

        fun folder(filesDir: File) = File(filesDir, FOLDER)

        /** The folder of a computer's reports. A host id is a UUID; anything else is reduced. */
        fun hostFolder(hostId: String?): String =
            hostId?.filter { it.isLetterOrDigit() || it == '-' }?.take(64)?.takeIf { it.isNotEmpty() && it != NO_HOST }
                ?: NO_HOST

        fun open(filesDir: File, profile: VideoProfile, startedUnixMs: Long, hostId: String? = null): SessionReport {
            val directory = File(folder(filesDir), hostFolder(hostId))
            Files.createDirectories(directory.toPath())
            var destination = File(directory, "rustylight-session-$startedUnixMs.jsonl")
            var again = 1
            while (destination.exists()) destination = File(directory, "rustylight-session-$startedUnixMs-${again++}.jsonl")
            val temporary = File.createTempFile("session-", ".tmp", directory)
            try {
                val report = SessionReport(temporary, destination, temporary.bufferedWriter())
                try {
                    val codec = profile.codec.name.lowercase(Locale.ROOT)
                    // How decoded frames are handed to the screen decides how many of them it shows.
                    val pacing = profile.pacing.name.lowercase(Locale.ROOT)
                    // org.json is a stub in unit tests, so the header is written by hand.
                    report.line("""{"type":"header","schema_version":1,"os":"android","report_id":"${UUID.randomUUID()}","started_unix_ms":$startedUnixMs,"device":${device()},"profile":{"width":${profile.width},"height":${profile.height},"fps":${profile.fps},"bitrate_kbps":${profile.bitrate},"codec":"$codec","hdr":${profile.hdr},"pacing":"$pacing","refresh_hz":${profile.refreshRate}},"metric_definitions":{"video_received_fps":"Video frames received by the media pipeline per second since report start.","video_rendered_callback_fps":"MediaCodec frame-rendered callbacks per second since report start. Not a display presentation measurement.","video_submitted_fps":"Decoded video frames offered to the Surface per second since report start.","video_queue_drops":"Drops since the current transport connection started, reset on resume.","control_rtt_ms":"Round trip over the control channel, as the stream measures it at the sample.","latency_ms":"The latency probe of the last changed frame, when the host answers probes.","host_bitrate_mbps":"The video bitrate the host encodes at, after its adaptive bitrate.","video_queue_ms":"Average time a video frame waited in the client queue during the last second.","audio_drops":"Audio packets dropped since the stream started.","video_input_waits":"Video frames that waited for a free decoder input since report start: a pause of the network delivers its frames together.","video_keyframe_requests":"Keyframes the player asked the host for since report start.","video_skipped_frames":"Video frames discarded while a keyframe was on its way, since report start."},"line_definitions":{"decoder":"Written when the video decoder starts and when it announces an output format: its name, the media path (native or java), the configure attempt it accepted (0 has every low-latency option, 2 has none) with the options of that attempt, and the output format as the system prints it.","display":"Written when the stream starts and when the screen changes its mode: the mode the screen is in, and the mode the player asked the system for, if it asked."}}""")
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

        /** A JSON string of a text the device reports about itself; null when it has none. */
        internal fun quote(text: String?): String {
            if (text == null) return "null"
            val out = StringBuilder("\"")
            for (char in text) {
                when {
                    char == '"' -> out.append("\\\"")
                    char == '\\' -> out.append("\\\\")
                    char < ' ' -> out.append(String.format(Locale.ROOT, "\\u%04x", char.code))
                    else -> out.append(char)
                }
            }
            return out.append('"').toString()
        }

        /** Every finished report on the device, newest first. */
        fun pending(filesDir: File): List<Pending> = pendingIn(folder(filesDir))

        private fun pendingIn(root: File): List<Pending> {
            val found = mutableListOf<Pending>()
            File(root, LEGACY).takeIf { it.isFile }?.let { found += Pending(it, null) }
            for (directory in root.listFiles { file -> file.isDirectory }.orEmpty()) {
                val hostId = directory.name.takeIf { it != NO_HOST }
                for (file in directory.listFiles { file -> file.isFile && file.name.endsWith(".jsonl") }.orEmpty()) {
                    found += Pending(file, hostId)
                }
            }
            return found.sortedWith(compareByDescending<Pending> { it.file.lastModified() }.thenByDescending { it.file.name })
        }

        /** Keep the newest [MAX_REPORTS] reports, and drop computer folders left empty. */
        private fun prune(root: File) {
            pendingIn(root).drop(MAX_REPORTS).forEach { it.file.delete() }
            root.listFiles { file -> file.isDirectory }.orEmpty().forEach { directory ->
                if (directory.list().isNullOrEmpty()) directory.delete()
            }
        }

        /**
         * Publish the reports of sessions whose process ended before they finished: a crash
         * leaves the report of the very session that crashed as a temporary file. Each gets
         * [exitLines], the records of how processes of the app ended since the last look, and
         * an `interrupted` event. A file written after [settledBeforeMs] may belong to a
         * session that still runs and is left alone. With ends to report and no unfinished
         * session, they become a report of their own. Returns how many reports were published.
         */
        fun adoptUnfinished(filesDir: File, exitLines: List<String>, settledBeforeMs: Long): Int {
            val root = folder(filesDir)
            var published = 0
            for (directory in root.listFiles { file -> file.isDirectory }.orEmpty()) {
                val unfinished = directory.listFiles { file ->
                    file.isFile && file.name.startsWith("session-") && file.name.endsWith(".tmp")
                }.orEmpty()
                for (temporary in unfinished) {
                    val written = temporary.lastModified()
                    if (written >= settledBeforeMs) continue
                    // The process may have ended in the middle of a line: only whole lines stay.
                    val bytes = temporary.readBytes()
                    val whole = bytes.lastIndexOf('\n'.code.toByte()) + 1
                    if (whole == 0) {
                        temporary.delete()
                        continue
                    }
                    val tail = (exitLines + """{"type":"event","event":"interrupted","elapsed_s":null}""")
                        .joinToString("") { it + "\n" }
                    temporary.writeBytes(bytes.copyOf(whole) + tail.toByteArray())
                    var destination = File(directory, "rustylight-session-$written.jsonl")
                    var again = 1
                    while (destination.exists()) destination = File(directory, "rustylight-session-$written-${again++}.jsonl")
                    Files.move(temporary.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE)
                    published++
                }
            }
            if (published == 0 && exitLines.isNotEmpty()) {
                val directory = File(root, NO_HOST)
                Files.createDirectories(directory.toPath())
                val header = """{"type":"header","schema_version":1,"os":"android","kind":"process_exit","report_id":"${UUID.randomUUID()}","device":${device()}}"""
                var destination = File(directory, "rustylight-exit-$settledBeforeMs.jsonl")
                var again = 1
                while (destination.exists()) destination = File(directory, "rustylight-exit-$settledBeforeMs-${again++}.jsonl")
                destination.writeText((listOf(header) + exitLines).joinToString("") { it + "\n" })
                published++
            }
            if (published > 0) prune(root)
            return published
        }

        /** The device a report comes from. */
        private fun device() =
            """{"manufacturer":${quote(Build.MANUFACTURER)},"model":${quote(Build.MODEL)},"android":${quote(Build.VERSION.RELEASE)},"sdk":${Build.VERSION.SDK_INT}}"""

        /** Remove a report once its computer has it, and its folder when it was the last one. */
        fun remove(report: Pending) {
            report.file.delete()
            report.file.parentFile?.takeIf { it.name != FOLDER && it.list().isNullOrEmpty() }?.delete()
        }
    }
}
