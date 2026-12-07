package dev.rustylight.client

import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class VideoCapabilitiesTest {
    @Test fun lowLatencyOptionsDropTheRiskyKeysOnRetry() {
        val qualcomm = vendorLowLatency("c2.qti.avc.decoder", emptySet())
        assertEquals(listOf("vendor.qti-ext-dec-low-latency.enable" to 1, "low-latency" to 1, "operating-rate" to 32767),
            lowLatencyOptions(0, qualcomm, standardLowLatency = true, qualcomm = true))
        assertEquals(listOf("low-latency" to 1), lowLatencyOptions(1, qualcomm, standardLowLatency = true, qualcomm = true))
        assertEquals(emptyList<Pair<String, Int>>(), lowLatencyOptions(2, qualcomm, standardLowLatency = true, qualcomm = true))
        val amlogic = vendorLowLatency("OMX.amlogic.hevc.decoder.awesome", emptySet())
        assertEquals(listOf("vendor.low-latency.enable" to 1, "priority" to 0),
            lowLatencyOptions(0, amlogic, standardLowLatency = false, qualcomm = false))
        assertEquals(listOf("priority" to 0), lowLatencyOptions(1, amlogic, standardLowLatency = false, qualcomm = false))
    }

    @Test fun mediaTekVendorKeysAreUsedOnlyWhenTheDecoderListsThem() {
        assertEquals(0, vendorLowLatency("c2.mtk.avc.decoder", emptySet()))
        assertEquals(2, vendorLowLatency("c2.mtk.avc.decoder", setOf("vendor.mtk-codec2.low-latency-mode")))
        assertEquals(0, vendorLowLatency("c2.android.avc.decoder", setOf("vendor.mtk-codec2.low-latency-mode")))
        // The native path reads the same table by index.
        assertEquals(7, VENDOR_LOW_LATENCY.size)
    }

    private fun decoder(name: String, supportsFormat: Boolean = true, lowLatency: Boolean = false) =
        DecoderCandidate(name, name, hardware = true, software = false, supportsFormat = supportsFormat, lowLatency = lowLatency)

    @Test fun decoderSelectionPrefersCapableMediaTekAndExcludesSoftwarePrefixes() {
        val software = decoder("c2.android.hevc.decoder", lowLatency = true)
        val legacy = decoder("OMX.MTK.VIDEO.DECODER.HEVC")
        val mediaTek = decoder("c2.mtk.hevc.decoder")
        assertEquals(mediaTek.name, chooseDecoder(listOf(software, legacy, mediaTek)))
        assertEquals(legacy.name, chooseDecoder(listOf(software, legacy, mediaTek.copy(supportsFormat = false))))
        assertNull(chooseDecoder(listOf(software, decoder("c2.mtk.sw.hevc.decoder"))))
    }

    @Test fun vendorKeyRequiresExplicitDecoderSupport() {
        val supported = setOf("vendor.mtk-codec2.low-latency-mode")
        assertEquals(supported.single(), mediaTekLowLatencyKey("c2.mtk.hevc.decoder", supported))
        assertNull(mediaTekLowLatencyKey("c2.mtk.hevc.decoder", emptySet()))
        assertNull(mediaTekLowLatencyKey("c2.qti.hevc.decoder", supported))
    }

    @Test fun displayModeSatisfiesRateBeforeRankingByResolution() {
        val uhd60 = TvDisplayMode(1, 3840, 2160, 59.94f)
        val qhd120 = TvDisplayMode(2, 2560, 1440, 119.88f)
        val uhd120 = TvDisplayMode(3, 3840, 2160, 120f)
        assertEquals(qhd120, chooseTvDisplayMode(listOf(uhd60, qhd120), 3840, 2160, 120))
        assertEquals(uhd60, chooseTvDisplayMode(listOf(qhd120, uhd60, uhd120), 3840, 2160, 60))
        assertNull(chooseTvDisplayMode(listOf(uhd60), 3840, 2160, 120))
        assertEquals(120f, nativeRefresh(uhd60, listOf(uhd60, qhd120, uhd120)))
        assertEquals(59.94f, nativeRefresh(uhd60, listOf(uhd60, qhd120)))
    }

    @Test fun hdrRequestSkipsAnSdrOnlyDisplayMode() {
        val sdr = TvDisplayMode(1, 3840, 2160, 120f, hdr10 = false)
        val hdr = TvDisplayMode(2, 2560, 1440, 120f, hdr10 = true)
        assertEquals(hdr, chooseTvDisplayMode(listOf(sdr, hdr), 3840, 2160, 120, hdr = true))
        assertEquals(sdr, chooseTvDisplayMode(listOf(sdr, hdr), 3840, 2160, 120))
    }

    @Test fun inputOverflowReturnsBufferWithoutWritingAPartialFrame() {
        val buffer = ByteBuffer.allocate(4)
        var queued = -1
        assertFalse(copyCodecInput(buffer, 5, { it.put(ByteArray(5)) }) { queued = it })
        assertEquals(0, queued)
        assertEquals(0, buffer.position())
        assertEquals(2 * 1024 * 1024, videoInputBufferSize(1280, 720, 1))
        assertEquals(3840 * 2160 * 3 / 2, videoInputBufferSize(3840, 2160, 1))
    }

    @Test fun uhdAlternativesIncludeOnlyModesTheDecoderCouldOpen() {
        val requested = VideoProfile(3840, 2160, 120, 70_000, true)
        assertEquals(listOf("4K60"), supportedUhdAlternatives(requested) { it.fps <= 60 })
        assertEquals(listOf("1440p120"), supportedUhdAlternatives(requested) { it.width <= 2560 })
        assertEquals(emptyList<String>(), supportedUhdAlternatives(requested.copy(fps = 60)) { true })
    }
}
