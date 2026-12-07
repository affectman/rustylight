package dev.rustylight.client

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.FileNotFoundException

class SessionReportTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun completedReportExportsHeaderEventsSamplesAndSummary() {
        val profile = VideoProfile(1280, 720, 60, 8000, false)
        val report = SessionReport.open(folder.root, profile, startedUnixMs = 15)
        report.event(SessionReport.Event.STARTING, 0.0)
        report.event(SessionReport.Event.STREAM_STARTED, 0.75)
        val sample = SessionReport.Sample(2.0, 90, 80, 2, 0)
        report.sample(sample)
        report.event(SessionReport.Event.STOPPED, 2.0)
        report.finish(sample)
        val output = ByteArrayOutputStream()
        SessionReport.exportLatest(folder.root, requireNotNull(SessionReport.latestHeader(folder.root))) { output }
        assertArrayEquals(SessionReport.latest(folder.root).readBytes(), output.toByteArray())
        val lines = output.toString(Charsets.UTF_8.name()).lines().filter { it.isNotBlank() }
        assertEquals(6, lines.size)
        assertTrue(lines[0].contains("\"type\":\"header\""))
        assertTrue(lines[2].contains("\"event\":\"stream_started\""))
        assertTrue(lines[3].contains("\"video_rendered_callback_fps\":40.0"))
        assertTrue(lines[5].contains("\"type\":\"summary\""))
    }

    @Test fun incompleteReportDoesNotReplaceLastCompletedExport() {
        val profile = VideoProfile(1280, 720, 60, 8000, false)
        val current = SessionReport.open(folder.root, profile, startedUnixMs = 15)
        assertFalse(SessionReport.latest(folder.root).exists())
        current.finish(SessionReport.Sample(0.0, 0, 0, 0, 0))
        val completed = SessionReport.latest(folder.root).readBytes()
        val completedHeader = requireNotNull(SessionReport.latestHeader(folder.root))
        SessionReport.open(folder.root, profile, startedUnixMs = 42).use {
            it.event(SessionReport.Event.STARTING, 0.0)
            assertArrayEquals(completed, SessionReport.latest(folder.root).readBytes())
        }
        assertArrayEquals(completed, SessionReport.latest(folder.root).readBytes())
        assertEquals(listOf("rustylight-session.jsonl"), SessionReport.latest(folder.root).parentFile!!.list()!!.toList())

        SessionReport.open(folder.root, profile, startedUnixMs = 43).use {
            it.finish(SessionReport.Sample(1.0, 1, 1, 0, 0))
        }
        assertTrue(SessionReport.latest(folder.root).readText().contains("\"started_unix_ms\":43"))
        assertThrows(IllegalStateException::class.java) {
            SessionReport.exportLatest(folder.root, completedHeader) { error("Unexpected output open") }
        }
    }

    @Test fun exportWithoutCompletedReportDoesNotOpenDestination() {
        var destinationOpened = false
        assertThrows(FileNotFoundException::class.java) {
            SessionReport.exportLatest(folder.root, "expected header") {
                destinationOpened = true
                ByteArrayOutputStream()
            }
        }
        assertFalse(destinationOpened)
    }
}
