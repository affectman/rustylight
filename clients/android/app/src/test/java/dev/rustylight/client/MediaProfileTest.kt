package dev.rustylight.client

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class MediaProfileTest {
    @Test
    fun directVideoConfigReadsOnlyTheFrameAndPreservesItsPosition() {
        val idr = byteArrayOf(0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3)
        val buffer = java.nio.ByteBuffer.allocateDirect(idr.size + 2)
        buffer.put(0x7f.toByte()).put(idr).put(0x7f.toByte())
        buffer.position(1).limit(1 + idr.size)
        val config = decoderConfig(buffer, VideoCodec.H264)
        assertTrue(config.keyframe)
        assertTrue(config.hasConfig)
        assertEquals(1, buffer.position())
        assertEquals(idr.size, buffer.remaining())
    }
    @Test fun hdrStartupWaitsForControlMetadataWithATimeLimit() {
        val withMetadata = HdrStartup()
        assertTrue(withMetadata.shouldWait(1_000L))
        withMetadata.ready()
        assertFalse(withMetadata.shouldWait(2_000L))
        val inBand = HdrStartup()
        assertTrue(inBand.shouldWait(1_000L))
        assertFalse(inBand.shouldWait(250_001_000L))
    }
    @Test fun legacyProfilesKeepTheirCodecAndLowLatency() {
        val avc = VideoProfile(1920, 1080, 60, 18000, false)
        assertEquals(VideoCodec.H264, avc.codec)
        assertEquals(VideoCodec.HEVC, VideoProfile(2560, 1600, 120, 62000, true).codec)
        assertEquals(FramePacing.LOW_LATENCY, avc.pacing)
        assertEquals(2, avc.audioChannels)
    }

    @Test fun rejectsHdrH264AndUnknownAudioLayoutBeforeQueryingAndroid() {
        assertNull(hardwareDecoder(VideoProfile(1920, 1080, 60, 18000, false, hdr = true)))
        assertFalse(supportsAudioChannels(3))
    }

    @Test fun cappedPacingKeepsAFrameOfHeadroomOnlyNearTheDisplayRate() {
        val profile = VideoProfile(1920, 1080, 60, 18000, false, pacing = FramePacing.LIMITED)
        val close = profile.withDisplayRefresh(59.94f)
        assertEquals(59, close.fps)
        assertEquals(FramePacing.LIMITED, close.pacing)
        assertEquals(60, profile.withDisplayRefresh(120f).fps)
        assertEquals(FramePacing.BALANCED, profile.withDisplayRefresh(30f).pacing)
        assertEquals(FramePacing.BALANCED, profile.withDisplayRefresh(Float.NaN).pacing)
    }

    @Test fun balancedPacingFollowsDisplayTicksWithoutDoubleSubmitting() {
        val clock = BalancedFrameClock(60)
        assertFalse(clock.isDue(0))
        assertTrue(clock.isDue(100_000_000))
        assertFalse(clock.isDue(108_333_333))
        assertTrue(clock.isDue(116_666_666))
        assertFalse(clock.isDue(116_666_666))
        assertTrue(clock.isDue(200_000_000))
        assertFalse(clock.isDue(208_333_333))
    }

    @Test fun av1RecognizesInBandSequenceAndKeyframe() {
        val delimiter = byteArrayOf(0x12, 0x00)
        val sequence = byteArrayOf(0x0a, 0x01, 0x00)
        val keyframe = byteArrayOf(0x32, 0x01, 0x10)
        val config = decoderConfig(delimiter + sequence + keyframe, VideoCodec.AV1)
        assertTrue(config.hasConfig)
        assertTrue(config.keyframe)
        assertTrue(config.csd.isEmpty())
        assertFalse(decoderConfig(keyframe, VideoCodec.AV1).hasConfig)
        assertTrue(decoderConfig(keyframe, VideoCodec.AV1).keyframe)
        assertFalse(decoderConfig(sequence + byteArrayOf(0x32, 1, 0x30), VideoCodec.AV1).keyframe)
        assertFalse(decoderConfig(sequence + byteArrayOf(0x32, 1, 0x80.toByte()), VideoCodec.AV1).keyframe)
    }

    @Test fun av1RejectsTruncatedOrOverflowingObusBeforeDecoderSetup() {
        val sequence = byteArrayOf(0x0a, 0x01, 0x00)
        val truncated = decoderConfig(sequence + byteArrayOf(0x32, 5, 0x10), VideoCodec.AV1)
        assertFalse(truncated.hasConfig)
        assertFalse(truncated.keyframe)
        assertFalse(decoderConfig(byteArrayOf(0x0a) + ByteArray(8) { 0xff.toByte() }, VideoCodec.AV1).hasConfig)
    }

    @Test fun av1AcceptsAnEncodedLowOverheadTemporalUnit() {
        // AV1 payload of a solid-color 16x16 AVIF generated with Pillow.
        val unit = "12000a06180cffd8108032111580051451440000789d5f78d4f0aebfc0"
            .chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        val config = decoderConfig(unit, VideoCodec.AV1)
        assertTrue(config.hasConfig)
        assertTrue(config.keyframe)
    }

    @Test fun opusCsdCarriesTheNegotiatedSpeakerOrder() {
        val mapping = listOf(0, 1, 2, 5, 3, 4)
        val header = OpusLayout(4, 2, mapping).header()
        assertEquals("OpusHead", header.copyOfRange(0, 8).toString(Charsets.US_ASCII))
        assertEquals(6, header[9].toInt())
        assertArrayEquals(byteArrayOf(1, 4, 2, 0, 1, 2, 5, 3, 4), header.copyOfRange(18, header.size))
        val surround = OpusLayout(5, 3, (0..7).toList()).header()
        assertEquals(8, surround[9].toInt())
        assertArrayEquals(byteArrayOf(1, 5, 3, 0, 1, 2, 3, 4, 5, 6, 7), surround.copyOfRange(18, surround.size))
        val stereo = OpusLayout.STEREO.header()
        assertEquals(19, stereo.size)
        assertEquals(0, stereo[18].toInt())
    }

    @Test(expected = IllegalArgumentException::class)
    fun opusRejectsMappingOutsideNegotiatedStreams() {
        OpusLayout(4, 2, listOf(0, 1, 2, 3, 4, 6))
    }
}
