package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ReportUploadTest {
    @get:Rule val folder = TemporaryFolder()

    private val profile = VideoProfile(1280, 720, 60, 8000, false)

    private fun report(started: Long, host: String?) {
        val report = SessionReport.open(folder.root, profile, startedUnixMs = started, hostId = host)
        report.finish(SessionReport.Sample(1.0, 60, 60, 0, 0))
        SessionReport.pending(folder.root).first { it.file.name == "rustylight-session-$started.jsonl" }.file.setLastModified(started * 1_000)
    }

    @Test fun reportsTheComputerTookAreRemovedAndTheRestStay() {
        report(1, "rustyshine")
        report(2, "sunshine")
        report(3, null)
        report(4, "rustyshine")
        val asked = mutableListOf<Pair<String, String>>()
        val result = ReportUpload.send(SessionReport.pending(folder.root), { byteArrayOf(1) }) { client, host, bytes ->
            assertEquals(1, client.single().toInt())
            asked += host to String(bytes).lineSequence().first()
            if (host == "rustyshine") "sent" else "unsupported"
        }
        assertEquals(2, result.sent)
        assertNull(result.failure)
        // Newest first: the report of no known computer, then Sunshine's.
        assertEquals(listOf(null, "sunshine"), result.unsupported.map { it.hostId })
        assertEquals(listOf("rustyshine", "sunshine", "rustyshine"), asked.map { it.first })
        assertTrue(asked.all { it.second.contains("\"type\":\"header\"") })
        assertEquals(listOf(null, "sunshine"), SessionReport.pending(folder.root).map { it.hostId })
    }

    @Test fun anUnreachableComputerIsAskedOnceAndItsReportsWait() {
        report(1, "offline")
        report(2, "offline")
        report(3, "online")
        var offlineAsks = 0
        val result = ReportUpload.send(SessionReport.pending(folder.root), { byteArrayOf() }) { _, host, _ ->
            if (host == "offline") {
                offlineAsks++
                error("Компьютер недоступен")
            }
            "sent"
        }
        assertEquals(1, offlineAsks)
        assertEquals(1, result.sent)
        assertEquals("Компьютер недоступен", result.failure)
        assertEquals(listOf("offline", "offline"), SessionReport.pending(folder.root).map { it.hostId })
    }

    @Test fun withoutAClientProfileNothingIsSent() {
        report(1, "rustyshine")
        val result = ReportUpload.send(SessionReport.pending(folder.root), { null }) { _, _, _ -> error("not asked") }
        assertEquals(0, result.sent)
        assertEquals(1, result.unsupported.size)
    }
}
