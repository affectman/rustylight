package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class StreamRequestTest {
    @Test fun restoresDirectRequestIncludingModeAndOverrides() {
        val request = StreamRequest.Direct("192.0.2.2:47989", 123, "launch", """{"resolution":"NATIVE"}""")
        assertEquals(request, StreamRequest.restore(request.savedState()))
    }

    @Test fun aRestoredSwitchOrTakeoverOnlyResumes() {
        for (mode in listOf("switch:11", "takeover")) {
            val request = StreamRequest.Direct("192.0.2.2:47989", 123, mode, "{}")
            assertEquals(request.copy(mode = "resume"), StreamRequest.restore(request.savedState()))
        }
    }

    @Test fun restoresLauncherShortcutToken() {
        val request = StreamRequest.Shortcut("test-token")
        assertEquals(request, StreamRequest.restore(request.savedState()))
    }

    @Test fun missingOrInvalidStateFallsBackToTheLaunchIntent() {
        assertNull(StreamRequest.restore(null))
        assertNull(StreamRequest.restore(listOf("direct", "example.test", "no-id", "launch", "{}")))
        assertNull(StreamRequest.restore(listOf("shortcut")))
    }

    @Test fun onlyAnEstablishedSessionCanSuspendAfterActivityStop() {
        assertNull(SessionPhase.IDLE.backgroundDelayMillis())
        assertNull(SessionPhase.CONNECTING.backgroundDelayMillis())
        assertEquals(750L, SessionPhase.STREAMING.backgroundDelayMillis())
        assertNull(SessionPhase.ENDED.backgroundDelayMillis())
    }
}
