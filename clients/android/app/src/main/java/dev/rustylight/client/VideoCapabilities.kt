package dev.rustylight.client

import android.os.Build
import android.view.Display
import java.nio.ByteBuffer
import kotlin.math.abs

internal data class DecoderCandidate<T>(
    val codec: T,
    val name: String,
    val hardware: Boolean,
    val software: Boolean,
    val supportsFormat: Boolean,
    val lowLatency: Boolean,
)

internal fun <T> chooseDecoder(candidates: List<DecoderCandidate<T>>): T? = candidates
    .filter { it.hardware && !it.software && it.supportsFormat && !softwareDecoderName(it.name) }
    .minWithOrNull(compareBy({ !it.lowLatency }, { mediaTekPriority(it.name) }))
    ?.codec

private fun softwareDecoderName(name: String): Boolean =
    listOf("c2.android.", "omx.google.", "c2.mtk.sw.", "omx.mtk.video.decoder.sw").any { name.startsWith(it, true) }

private fun mediaTekPriority(name: String): Int = when {
    name.startsWith("c2.mtk.", true) -> 0
    name.startsWith("omx.mtk.", true) -> 1
    else -> 2
}

internal fun isMediaTekDecoder(name: String): Boolean = mediaTekPriority(name) < 2

internal fun mediaTekLowLatencyKey(name: String, supported: Set<String>): String? {
    if (!isMediaTekDecoder(name)) return null
    return listOf("vendor.mtk-codec2.low-latency-mode", "vendor.mtk.vdec.lowlatency").firstOrNull(supported::contains)
}

/**
 * Vendor switches for low-latency decoding, the same ones Moonlight uses. The index is shared
 * with the native media path (`jni/src/media.rs`, `VENDOR_LOW_LATENCY`), so keep the order.
 */
internal val VENDOR_LOW_LATENCY: List<List<Pair<String, Int>>> = listOf(
    emptyList(),
    listOf("vendor.qti-ext-dec-low-latency.enable" to 1),
    listOf("vendor.mtk-codec2.low-latency-mode" to 1),
    listOf("vendor.mtk.vdec.lowlatency" to 1),
    listOf("vendor.low-latency.enable" to 1),
    listOf("vendor.rtc-ext-dec-low-latency.enable" to 1),
    listOf(
        "vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req" to 1,
        "vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-rdy" to -1,
    ),
)

/** The vendor option set for a decoder; MediaTek only when the decoder lists the key. */
internal fun vendorLowLatency(name: String, supported: Set<String>): Int {
    fun prefixed(vararg prefixes: String) = prefixes.any { name.startsWith(it, ignoreCase = true) }
    return when {
        prefixed("c2.qti.", "omx.qcom.") -> 1
        isMediaTekDecoder(name) -> when (mediaTekLowLatencyKey(name, supported)) {
            "vendor.mtk-codec2.low-latency-mode" -> 2
            "vendor.mtk.vdec.lowlatency" -> 3
            else -> 0
        }
        prefixed("c2.amlogic.", "omx.amlogic.") -> 4
        prefixed("c2.exynos.", "omx.exynos.") -> 5
        prefixed("c2.hisi.", "omx.hisi.") -> 6
        else -> 0
    }
}

/**
 * Options for one configure attempt. A decoder that rejects a vendor key fails `configure`, so
 * attempt 0 has everything, attempt 1 only the standard keys, attempt 2 none.
 */
internal fun lowLatencyOptions(attempt: Int, vendor: Int, standardLowLatency: Boolean, qualcomm: Boolean): List<Pair<String, Int>> {
    // Snapdragon decoders clock up for a high operating rate, others get realtime priority.
    // Moonlight sets one or the other: some decoders fail with both.
    val rate = if (qualcomm) "operating-rate" to Short.MAX_VALUE.toInt() else "priority" to 0
    return when (attempt) {
        0 -> buildList {
            addAll(VENDOR_LOW_LATENCY.getOrElse(vendor) { emptyList() })
            if (standardLowLatency) add("low-latency" to 1)
            add(rate)
        }
        1 -> buildList {
            if (standardLowLatency) add("low-latency" to 1)
            if (!qualcomm) add(rate)
        }
        else -> emptyList()
    }
}

internal const val CONFIGURE_ATTEMPTS = 3

internal data class TvDisplayMode(val id: Int, val width: Int, val height: Int, val refresh: Float, val hdr10: Boolean? = null)

internal fun Display.Mode.tvMode() = TvDisplayMode(modeId, physicalWidth, physicalHeight, refreshRate,
    hdr10 = if (Build.VERSION.SDK_INT >= 34) supportedHdrTypes.contains(Display.HdrCapabilities.HDR_TYPE_HDR10) else null)

internal fun chooseTvDisplayMode(modes: List<TvDisplayMode>, width: Int, height: Int, fps: Int, hdr: Boolean = false): TvDisplayMode? =
    modes.asSequence()
        // 59.94 Hz and 119.88 Hz are the fractional versions of the nominal video rates.
        .filter { it.refresh >= fps * 0.999f - 0.001f && (!hdr || it.hdr10 != false) }
        .minWithOrNull(compareBy(
            { abs(it.width - width) + abs(it.height - height) },
            { abs(it.refresh - fps) },
        ))

internal fun nativeRefresh(mode: TvDisplayMode, modes: List<TvDisplayMode>): Float =
    modes.asSequence()
        .filter { it.width == mode.width && it.height == mode.height }
        .maxOfOrNull { it.refresh } ?: mode.refresh

internal fun supportedUhdAlternatives(profile: VideoProfile, supports: (VideoProfile) -> Boolean): List<String> {
    if (profile.width < 3840 || profile.height < 2160 || profile.fps <= 60) return emptyList()
    return listOf(
        "4K60" to profile.copy(width = 3840, height = 2160, fps = 60),
        "1440p120" to profile.copy(width = 2560, height = 1440, fps = 120),
    ).filter { (_, alternative) -> supports(alternative) }.map { (name, _) -> name }
}

internal fun videoInputBufferSize(width: Int, height: Int, firstFrameSize: Int): Int =
    maxOf(2 * 1024 * 1024, width * height * 3 / 2, firstFrameSize)

/** Queue an empty buffer on overflow to hand the dequeued slot back to MediaCodec. */
internal inline fun copyCodecInput(
    destination: ByteBuffer, size: Int, write: (ByteBuffer) -> Unit, queue: (Int) -> Unit,
): Boolean {
    if (size > destination.remaining()) {
        queue(0)
        return false
    }
    write(destination)
    queue(size)
    return true
}
