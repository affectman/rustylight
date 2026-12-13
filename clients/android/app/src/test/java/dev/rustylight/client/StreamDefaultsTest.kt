package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Test

class StreamDefaultsTest {
    @Test fun aTelevisionShowsEveryFrameByDefaultAndAPhoneKeepsTheLowerLatency() {
        assertEquals(FramePacing.BALANCED, StreamDefaults.pacing(tv = true))
        assertEquals(FramePacing.LOW_LATENCY, StreamDefaults.pacing(tv = false))
    }

    @Test fun onlyANewInstallationOnATelevisionStreamsAtTheSizeOfItsScreen() {
        val fresh = StreamDefaults.generation(firstInstallTime = 1000, lastUpdateTime = 1000)
        val updated = StreamDefaults.generation(firstInstallTime = 1000, lastUpdateTime = 5000)
        assertEquals(2, fresh)
        assertEquals(1, updated)
        assertEquals(AndroidResolution.NATIVE_SAFE, StreamDefaults.resolution(tv = true, generation = fresh))
        // What an installation with a past showed by default stays under its owner.
        assertEquals(AndroidResolution.P1080, StreamDefaults.resolution(tv = true, generation = updated))
        assertEquals(AndroidResolution.P1080, StreamDefaults.resolution(tv = false, generation = fresh))
    }
}
