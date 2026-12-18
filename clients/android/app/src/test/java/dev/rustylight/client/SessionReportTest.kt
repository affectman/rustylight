package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class SessionReportTest {
    @get:Rule val folder = TemporaryFolder()

    private val profile = VideoProfile(1280, 720, 60, 8000, false)

    private fun finished(started: Long, host: String?, modified: Long = started): File {
        val report = SessionReport.open(folder.root, profile, startedUnixMs = started, hostId = host)
        report.finish(SessionReport.Sample(1.0, 60, 60, 0, 0))
        val file = SessionReport.pending(folder.root).first { it.file.name == "rustylight-session-$started.jsonl" }.file
        file.setLastModified(modified)
        return file
    }

    @Test fun completedReportHoldsHeaderEventsSamplesAndSummary() {
        val report = SessionReport.open(folder.root, profile, startedUnixMs = 15, hostId = "9C1E5B0A-77D2-4C4E-9A1B-0F00D1E2A3B4")
        report.event(SessionReport.Event.STARTING, 0.0)
        report.event(SessionReport.Event.STREAM_STARTED, 0.75)
        val sample = SessionReport.Sample(2.0, 90, 80, 2, 0, controlRttMs = 4.5, latencyMs = 12.0, hostBitrateMbps = 39.0)
        report.sample(sample)
        report.event(SessionReport.Event.STOPPED, 2.0)
        report.finish(sample)
        val pending = SessionReport.pending(folder.root).single()
        assertEquals("9C1E5B0A-77D2-4C4E-9A1B-0F00D1E2A3B4", pending.hostId)
        assertEquals("rustylight-session-15.jsonl", pending.file.name)
        val lines = pending.file.readLines().filter { it.isNotBlank() }
        assertEquals(6, lines.size)
        assertTrue(lines[0].contains("\"type\":\"header\""))
        assertTrue(lines[0].contains("\"device\":{\"manufacturer\":"))
        assertFalse("the computer is never named in the report", lines[0].contains("9C1E5B0A"))
        assertTrue(lines[2].contains("\"event\":\"stream_started\""))
        assertTrue(lines[3].contains("\"video_rendered_callback_fps\":40.0"))
        assertTrue(lines[3].contains("\"latency_ms\":12.0"))
        assertTrue(lines[3].contains("\"host_bitrate_mbps\":39.0"))
        assertTrue(lines[5].contains("\"type\":\"summary\""))
    }

    @Test fun aSampleSaysHowThePlayerTookPausesOfTheNetwork() {
        val sample = SessionReport.Sample(2.0, 120, 118, 1, 0, inputWaits = 7, keyframeRequests = 2, skippedFrames = 5)
        val line = sample.json("sample")
        assertTrue(line.endsWith(",\"video_input_waits\":7,\"video_keyframe_requests\":2,\"video_skipped_frames\":5}"))
        val report = SessionReport.open(folder.root, profile, startedUnixMs = 21, hostId = "host-a")
        report.finish(sample)
        val header = SessionReport.pending(folder.root).single().file.readLines().first()
        for (metric in listOf("video_input_waits", "video_keyframe_requests", "video_skipped_frames")) {
            assertTrue("the header explains $metric", header.contains("\"$metric\":\""))
        }
    }

    @Test fun theHeaderSaysHowFramesAreHandedToTheScreen() {
        val paced = profile.copy(pacing = FramePacing.BALANCED, refreshRate = 59.94f)
        SessionReport.open(folder.root, paced, startedUnixMs = 33, hostId = "host-a").finish(SessionReport.Sample(2.0, 120, 118, 1, 0))
        val header = SessionReport.pending(folder.root).single().file.readLines().first()
        assertTrue(header, header.contains("\"hdr\":false,\"pacing\":\"balanced\",\"refresh_hz\":59.94}"))
    }

    @Test fun theReportNamesTheDecoderAndTheModeOfTheScreen() {
        // A television that decodes every frame and shows a quarter of them: what tells its
        // sessions apart is the decoder, the options it accepted and the mode of the screen.
        val report = SessionReport.open(folder.root, profile, startedUnixMs = 57, hostId = "host-a")
        report.display(SessionReport.Screen(SessionReport.Mode(3840, 2160, 119.88f), SessionReport.Mode(1920, 1080, 60f)), 0.0)
        report.decoder(SessionReport.Decoder("c2.mtk.avc.decoder", "native", 1, listOf("low-latency", "priority"),
            "{mime=video/raw, frame-rate=15, \"vendor\"=1}"), 0.5)
        report.decoder(SessionReport.Decoder("c2.mtk.avc.decoder", "java", 2, emptyList(), null), 9.25)
        report.display(SessionReport.Screen(SessionReport.Mode(1920, 1080, 60f), null), 9.5)
        report.finish(SessionReport.Sample(10.0, 600, 0, 0, 0))
        val lines = SessionReport.pending(folder.root).single().file.readLines()
        assertEquals("""{"type":"display","elapsed_s":0.0,"mode":{"width":3840,"height":2160,"refresh_hz":119.88},"requested":{"width":1920,"height":1080,"refresh_hz":60.0}}""", lines[1])
        assertEquals("""{"type":"decoder","elapsed_s":0.5,"name":"c2.mtk.avc.decoder","path":"native","configure_attempt":1,"options":["low-latency","priority"],"output_format":"{mime=video/raw, frame-rate=15, \"vendor\"=1}"}""", lines[2])
        assertEquals("""{"type":"decoder","elapsed_s":9.25,"name":"c2.mtk.avc.decoder","path":"java","configure_attempt":2,"options":[],"output_format":null}""", lines[3])
        assertEquals("""{"type":"display","elapsed_s":9.5,"mode":{"width":1920,"height":1080,"refresh_hz":60.0},"requested":null}""", lines[4])
        for (line in listOf("decoder", "display")) {
            assertTrue("the header explains the $line line", lines[0].contains("\"line_definitions\":{") && lines[0].contains("\"$line\":\"Written when"))
        }
        // A rate the system could not name is not a number in JSON either.
        assertEquals("""{"width":1,"height":1,"refresh_hz":null}""", SessionReport.Mode(1, 1, Float.NaN).json())
    }

    @Test fun unfinishedReportIsNotPending() {
        finished(10, "host-a")
        SessionReport.open(folder.root, profile, startedUnixMs = 42, hostId = "host-a").use {
            it.event(SessionReport.Event.STARTING, 0.0)
            assertEquals(1, SessionReport.pending(folder.root).size)
        }
        // A closed, unfinished report leaves no file behind.
        assertEquals(listOf("rustylight-session-10.jsonl"), File(folder.root, "session-reports/host-a").list()!!.toList())
    }

    @Test fun reportsWaitPerComputerNewestFirst() {
        finished(1, "host-a", modified = 1_000)
        finished(2, null, modified = 2_000)
        finished(3, "host-b", modified = 3_000)
        // A report of a version before 1.6, kept straight in the folder.
        File(folder.root, "session-reports/rustylight-session.jsonl").writeText("{\"type\":\"header\"}\n")
        File(folder.root, "session-reports/rustylight-session.jsonl").setLastModified(500)
        val pending = SessionReport.pending(folder.root)
        assertEquals(listOf("host-b", null, "host-a", null), pending.map { it.hostId })
        assertEquals("rustylight-session.jsonl", pending.last().file.name)
    }

    @Test fun onlyTheNewestReportsStay() {
        for (index in 1..SessionReport.MAX_REPORTS + 3) finished(index.toLong(), if (index % 2 == 0) "host-a" else "host-b", modified = index * 1_000L)
        // Pruning happens when the next report is published.
        finished(100, "host-a", modified = 100_000)
        val pending = SessionReport.pending(folder.root)
        assertEquals(SessionReport.MAX_REPORTS, pending.size)
        assertTrue(pending.none { it.file.name == "rustylight-session-1.jsonl" })
        assertEquals("rustylight-session-100.jsonl", pending.first().file.name)
    }

    @Test fun removingTheLastReportOfAComputerRemovesItsFolder() {
        finished(1, "host-a")
        val report = SessionReport.pending(folder.root).single()
        SessionReport.remove(report)
        assertTrue(SessionReport.pending(folder.root).isEmpty())
        assertFalse(File(folder.root, "session-reports/host-a").exists())
        assertTrue(SessionReport.folder(folder.root).isDirectory)
    }

    @Test fun samplesStopBeforeTheHostLimitButTheSummaryIsWritten() {
        val report = SessionReport.open(folder.root, profile, startedUnixMs = 7, hostId = "host-a")
        val sample = SessionReport.Sample(1.0, 60, 60, 0, 0)
        val size = sample.json("sample").length + 1
        repeat((SessionReport.SAMPLE_LIMIT / size + 10).toInt()) { report.sample(sample) }
        report.finish(sample)
        val file = SessionReport.pending(folder.root).single().file
        assertTrue(file.length() < SessionReport.SAMPLE_LIMIT + 4 * size)
        assertTrue(file.readLines().last().contains("\"type\":\"summary\""))
    }

    @Test fun hostFoldersAndDeviceTextsAreSafe() {
        assertEquals("_unknown", SessionReport.hostFolder(null))
        assertEquals("_unknown", SessionReport.hostFolder("../.."))
        assertEquals("abc-123", SessionReport.hostFolder("abc-123"))
        assertEquals("\"Mi \\\"Box\\\" \\\\ S\\u0009\"", SessionReport.quote("Mi \"Box\" \\ S\t"))
        assertEquals("null", SessionReport.quote(null))
        assertNull(SessionReport.pending(folder.root).firstOrNull())
    }
}
