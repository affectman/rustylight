package dev.rustylight.client

import java.nio.ByteBuffer

internal fun decoderConfig(au: ByteBuffer, codec: VideoCodec): DecoderConfig {
    val bytes = ByteArray(au.remaining())
    au.duplicate().get(bytes)
    return decoderConfig(bytes, codec)
}

internal data class DecoderConfig(
    val csd: List<ByteArray>,
    val keyframe: Boolean,
    val hasConfig: Boolean = csd.isNotEmpty(),
)

internal fun decoderConfig(au: ByteArray, codec: VideoCodec): DecoderConfig = when (codec) {
    VideoCodec.H264 -> decoderConfig(au, false)
    VideoCodec.HEVC -> decoderConfig(au, true)
    VideoCodec.AV1 -> av1DecoderConfig(au)
}

/** Extract parameter sets from the Annex-B access unit supplied by Rust. */
internal fun decoderConfig(au: ByteArray, hevc: Boolean): DecoderConfig {
    var i = 0
    val nals = mutableListOf<Pair<Int,Int>>()
    while (i + 3 < au.size) {
        if (au[i] == 0.toByte() && au[i+1] == 0.toByte()) {
            val offset = when {
                au[i+2] == 1.toByte() -> 3
                au[i+2] == 0.toByte() && au[i+3] == 1.toByte() -> 4
                else -> 0
            }
            if (offset != 0 && i + offset < au.size) {
                nals += i to (i + offset)
                i += offset
                continue
            }
        }
        i++
    }
    val sets = mutableMapOf<Int,ByteArray>()
    var key = false
    nals.forEachIndexed { index, (_, data) ->
        val kind = if (hevc) (au[data].toInt() ushr 1) and 63 else au[data].toInt() and 31
        val needed = if (hevc) kind in 32..34 else kind == 7 || kind == 8
        if (needed) sets[kind] = byteArrayOf(0,0,0,1) + au.copyOfRange(data, nals.getOrNull(index+1)?.first ?: au.size)
        key = key || (if (hevc) kind in 16..21 else kind == 5)
    }
    val csd = if (hevc) {
        if (sets.keys.containsAll(listOf(32,33,34))) listOf(sets.getValue(32) + sets.getValue(33) + sets.getValue(34)) else emptyList()
    } else listOfNotNull(sets[7], sets[8]).takeIf { it.size == 2 }.orEmpty()
    return DecoderConfig(csd, key)
}

/** Inspect a low-overhead AV1 temporal unit. MediaCodec consumes its sequence header in-band. */
private fun av1DecoderConfig(au: ByteArray): DecoderConfig {
    val invalid = DecoderConfig(emptyList(), false)
    var offset = 0
    var hasSequence = false
    var reducedStillPicture = false
    var keyframe = false
    var sawFrame = false
    while (offset < au.size) {
        val header = au[offset++].toInt() and 0xff
        if (header and 0x81 != 0 || header and 0x02 == 0) return invalid
        if (header and 0x04 != 0) {
            if (offset == au.size || au[offset++].toInt() and 0x07 != 0) return invalid
        }
        var size = 0L
        var shift = 0
        while (true) {
            if (offset == au.size || shift >= 56) return invalid
            val digit = au[offset++].toInt() and 0xff
            size = size or ((digit and 0x7f).toLong() shl shift)
            if (digit and 0x80 == 0) break
            shift += 7
        }
        if (size > au.size - offset) return invalid
        when (header ushr 3 and 0x0f) {
            1 -> {
                if (size == 0L || sawFrame) return invalid
                hasSequence = true
                reducedStillPicture = au[offset].toInt() and 0x08 != 0
            }
            3, 6 -> {
                if (size == 0L) return invalid
                if (!sawFrame) {
                    // show_existing_frame and frame_type precede the rest of the header.
                    keyframe = reducedStillPicture || au[offset].toInt() and 0xe0 == 0
                    sawFrame = true
                }
            }
        }
        offset += size.toInt()
    }
    return DecoderConfig(emptyList(), keyframe, hasSequence)
}
