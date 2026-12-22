package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class SessionModelTest {
    @Test fun outputFailureAfterStreamingReachesSessionResult() {
        val ended = Screen(streaming = true, phase = SessionPhase.STREAMING, inputEpoch = 7)
            .endSession("MediaCodec configure failed")
        assertEquals(SessionPhase.ENDED, ended.phase)
        assertFalse(ended.streaming)
        assertEquals(0L, ended.inputEpoch)
        assertEquals("MediaCodec configure failed", ended.sessionResult())
    }

    @Test fun theSleepIsOfferedOnlyWhileTheSessionRuns() {
        val ended = Screen(phase = SessionPhase.STREAMING, offersSleep = true).endSession("")
        assertFalse(ended.offersSleep)
    }

    @Test fun initializationFailureEndsPlayerWithError() {
        val ended = Screen().initializationFailed(IllegalStateException("Invalid profile"))
        assertEquals(SessionPhase.ENDED, ended.phase)
        assertFalse(ended.initialized)
        assertEquals("Invalid profile", ended.sessionResult())
    }

    @Test fun normalEndDiscardsPreviousRecoveryError() {
        val ended = Screen(phase = SessionPhase.STREAMING, error = "Recovering").endSession("")
        assertNull(ended.sessionResult())
    }
}
