package dev.rustylight.client

import org.junit.Assert.*
import org.junit.Test

class SessionLaunchTest {
    @Test fun hostAcceptedBeforeRtspFailureRemainsResumableAfterRestart() {
        var sharedLast: String? = null
        var onDisk: String? = null
        val transportFailure = IllegalStateException("RTSP SETUP refused")
        val result = runCatching {
            launchWithSnapshot(start = {
                sharedLast = "host:47989/Desktop"
                throw transportFailure
            }, persist = { onDisk = sharedLast })
        }
        assertSame(transportFailure, result.exceptionOrNull())
        assertEquals("host:47989/Desktop", onDisk)
    }
    @Test fun failureBeforeHostAcceptanceKeepsPreviousLastSession() {
        var onDisk: String? = null
        val result = runCatching {
            launchWithSnapshot({ error("busy") }, { onDisk = "previous-host/game" })
        }
        assertTrue(result.isFailure)
        assertEquals("previous-host/game", onDisk)
    }
    @Test fun failedLaunchEndsOnlyWhileConnecting() {
        assertEquals(SessionPhase.ENDED, SessionPhase.CONNECTING.launchFailed())
        // persist() may fail after the stream came up: the player stays open.
        assertEquals(SessionPhase.STREAMING, SessionPhase.STREAMING.launchFailed())
        assertEquals(SessionPhase.ENDED, SessionPhase.ENDED.launchFailed())
    }
}
