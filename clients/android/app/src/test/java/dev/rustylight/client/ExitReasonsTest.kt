package dev.rustylight.client

import android.app.ApplicationExitInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class ExitReasonsTest {
    @get:Rule val folder = TemporaryFolder()

    private val host = "9C1E5B0A-77D2-4C4E-9A1B-0F00D1E2A3B4"
    private val crash = ExitReasons.Exit(1_800_000_000_000, "crash_native", "Native crash", "dev.rustylight.client", 11, 2048, 4096)

    /** A report as a process that died left it: a temporary file with no summary. */
    private fun unfinished(text: String, modified: Long): File {
        val directory = File(SessionReport.folder(folder.root), SessionReport.hostFolder(host)).apply { mkdirs() }
        return File(directory, "session-12345.tmp").apply {
            writeText(text)
            setLastModified(modified)
        }
    }

    @Test fun onlyUnaskedEndsAreReported() {
        assertEquals("crash", ExitReasons.name(ApplicationExitInfo.REASON_CRASH))
        assertEquals("crash_native", ExitReasons.name(ApplicationExitInfo.REASON_CRASH_NATIVE))
        assertEquals("anr", ExitReasons.name(ApplicationExitInfo.REASON_ANR))
        assertEquals("low_memory", ExitReasons.name(ApplicationExitInfo.REASON_LOW_MEMORY))
        // The user closing the app, and a task killer that signals it.
        assertNull(ExitReasons.name(ApplicationExitInfo.REASON_USER_REQUESTED))
        assertNull(ExitReasons.name(ApplicationExitInfo.REASON_SIGNALED))
        assertNull(ExitReasons.name(ApplicationExitInfo.REASON_EXIT_SELF))
        assertTrue(crash.failure)
        assertFalse(crash.copy(reason = "low_memory").failure)
    }

    @Test fun anEndIsOneRecordWithItsTrace() {
        val line = crash.copy(description = "abort \"x\"", trace = byteArrayOf(1, 2, 3)).line()
        assertEquals(
            """{"type":"process_exit","unix_ms":1800000000000,"reason":"crash_native","description":"abort \"x\"","process":"dev.rustylight.client","status":11,"pss_kb":2048,"rss_kb":4096,"trace_base64":"AQID"}""",
            line,
        )
        assertTrue(crash.line().endsWith("\"trace_base64\":null}"))
        // A long trace is cut: its start names the thread and the fault.
        val long = ByteArray(ExitReasons.TRACE_LIMIT + 5000) { 7 }
        assertEquals(ExitReasons.TRACE_LIMIT, ExitReasons.head(long.inputStream()).size)
        assertEquals(3, ExitReasons.head(byteArrayOf(1, 2, 3).inputStream()).size)
    }

    @Test fun theReportOfASessionThatCrashedIsPublishedWithTheReason() {
        // The process ended in the middle of a line.
        val file = unfinished("{\"type\":\"header\"}\n{\"type\":\"sample\",\"elapsed_s\":1.0}\n{\"type\":\"sam", modified = 5_000)
        assertTrue("an unfinished report is not offered for sending", SessionReport.pending(folder.root).isEmpty())

        assertEquals(1, SessionReport.adoptUnfinished(folder.root, listOf(crash.line()), settledBeforeMs = 10_000))

        assertFalse(file.exists())
        val report = SessionReport.pending(folder.root).single()
        assertEquals(host, report.hostId)
        assertEquals("rustylight-session-5000.jsonl", report.file.name)
        val lines = report.file.readLines()
        assertEquals(4, lines.size)
        assertEquals("{\"type\":\"sample\",\"elapsed_s\":1.0}", lines[1])
        assertTrue(lines[2].contains("\"reason\":\"crash_native\""))
        assertEquals("{\"type\":\"event\",\"event\":\"interrupted\",\"elapsed_s\":null}", lines[3])
        // Nothing is left to publish a second time.
        assertEquals(0, SessionReport.adoptUnfinished(folder.root, emptyList(), settledBeforeMs = 10_000))
    }

    @Test fun aSessionThatStillRunsIsLeftAloneAndAnEndWithoutASessionIsAReportOfItsOwn() {
        val running = unfinished("{\"type\":\"header\"}\n", modified = 20_000)
        assertEquals(0, SessionReport.adoptUnfinished(folder.root, emptyList(), settledBeforeMs = 10_000))
        assertTrue(running.exists())

        // The launcher crashed, or reports were off: the end still reaches the owner.
        assertEquals(1, SessionReport.adoptUnfinished(folder.root, listOf(crash.line()), settledBeforeMs = 10_000))
        assertTrue(running.exists())
        val report = SessionReport.pending(folder.root).single()
        assertNull("no computer is known for it", report.hostId)
        assertEquals("rustylight-exit-10000.jsonl", report.file.name)
        val lines = report.file.readLines()
        assertEquals(2, lines.size)
        assertTrue(lines[0].contains("\"kind\":\"process_exit\""))
        assertEquals(crash.line(), lines[1])
    }

    @Test fun anEmptyLeftoverIsRemoved() {
        val empty = unfinished("", modified = 5_000)
        assertEquals(0, SessionReport.adoptUnfinished(folder.root, emptyList(), settledBeforeMs = 10_000))
        assertFalse(empty.exists())
    }
}
