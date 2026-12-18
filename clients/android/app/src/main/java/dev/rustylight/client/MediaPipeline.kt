package dev.rustylight.client

import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.audiofx.AudioEffect
import android.os.Build
import android.util.Log
import android.os.Handler
import android.os.Looper
import android.view.Choreographer
import android.view.Display
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.roundToInt

internal enum class VideoCodec(val mime: String) {
    H264(MediaFormat.MIMETYPE_VIDEO_AVC),
    HEVC(MediaFormat.MIMETYPE_VIDEO_HEVC),
    AV1(MediaFormat.MIMETYPE_VIDEO_AV1),
}

internal enum class FramePacing {
    LOW_LATENCY,
    BALANCED,
    LIMITED,
    SMOOTH,
}

internal data class VideoProfile(
    val width: Int,
    val height: Int,
    val fps: Int,
    val bitrate: Int,
    val hevc: Boolean,
    val codec: VideoCodec = if (hevc) VideoCodec.HEVC else VideoCodec.H264,
    val hdr: Boolean = false,
    val fullRange: Boolean = false,
    val audioChannels: Int = 2,
    val audioEffects: Boolean = false,
    val pacing: FramePacing = FramePacing.LOW_LATENCY,
    val refreshRate: Float = fps.toFloat(),
    val stretch: Boolean = false,
    val ignoreDisplayCutout: Boolean = false,
    val matchDisplayRefresh: Boolean = true,
    val localAudio: Boolean = false,
    val opus: OpusLayout? = null,
    /** Rustyshine extensions requested for this stream. */
    val extensions: Int = 0,
) {
    fun withDisplayRefresh(rate: Float): VideoProfile {
        if (!rate.isFinite() || rate <= 0f) {
            return if (pacing == FramePacing.LIMITED) copy(pacing = FramePacing.BALANCED) else this
        }
        if (pacing != FramePacing.LIMITED) return copy(refreshRate = rate)

        val displayFps = rate.roundToInt()
        return when {
            fps < displayFps -> copy(refreshRate = rate)
            displayFps < 50 || fps > displayFps + 3 -> copy(refreshRate = rate, pacing = FramePacing.BALANCED)
            else -> copy(refreshRate = rate, fps = displayFps - 1)
        }
    }
}

internal class BalancedFrameClock(fps: Int) {
    private val minimumInterval = 800_000_000L / fps.also { require(it > 0) }
    private var lastFrame = 0L

    fun isDue(vsync: Long): Boolean {
        if (vsync <= 0 || (lastFrame != 0L && vsync - lastFrame < minimumInterval)) return false
        lastFrame = vsync
        return true
    }
}

internal class OpusLayout(val streams: Int, val coupledStreams: Int, mapping: List<Int>) {
    private val mapping = mapping.toList()
    val channels = mapping.size

    init {
        require(channels in setOf(2, 6, 8) && streams in 1..channels &&
            coupledStreams in 0..streams && streams + coupledStreams <= channels)
        require(this.mapping.all { it in 0 until streams + coupledStreams || it == 255 })
        require(channels != 2 || (streams == 1 && coupledStreams == 1 && this.mapping == listOf(0, 1)))
    }

    fun header(): ByteArray {
        val surround = channels > 2
        val head = ByteBuffer.allocate(if (surround) 21 + channels else 19).order(ByteOrder.LITTLE_ENDIAN)
            .put("OpusHead".toByteArray(Charsets.US_ASCII)).put(1).put(channels.toByte())
            .putShort(0).putInt(48_000).putShort(0).put(if (surround) 1 else 0)
        if (surround) {
            head.put(streams.toByte()).put(coupledStreams.toByte())
            mapping.forEach { head.put(it.toByte()) }
        }
        return head.array()
    }

    companion object {
        val STEREO = OpusLayout(1, 1, listOf(0, 1))
    }
}

private fun audioChannelMask(channels: Int): Int? = when (channels) {
    2 -> AudioFormat.CHANNEL_OUT_STEREO
    6 -> AudioFormat.CHANNEL_OUT_5POINT1
    8 -> AudioFormat.CHANNEL_OUT_7POINT1_SURROUND
    else -> null
}

internal fun supportsAudioChannels(channels: Int): Boolean {
    val mask = audioChannelMask(channels) ?: return false
    return AudioTrack.getMinBufferSize(48_000, mask, AudioFormat.ENCODING_PCM_16BIT) > 0
}

@Suppress("DEPRECATION") // Display.Mode exposes HDR types starting with Android 14.
internal fun supportsHdr10(display: Display?): Boolean {
    if (display == null) return false
    val types = if (Build.VERSION.SDK_INT >= 34) display.mode.supportedHdrTypes
        else display.hdrCapabilities?.supportedHdrTypes
    return types?.contains(Display.HdrCapabilities.HDR_TYPE_HDR10) == true
}

internal fun hardwareDecoder(profile: VideoProfile): MediaCodecInfo? {
    val mime = profile.codec.mime
    // HDR10 is 10-bit video with PQ metadata: any Main10 decoder plays it. Many TV decoders list
    // only Main10 and not the HDR10 variant, so requiring it (as before) refused HDR (as Moonlight).
    val hdrProfiles = if (profile.hdr) {
        when (profile.codec) {
            VideoCodec.H264 -> return null
            VideoCodec.HEVC -> setOf(MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10,
                MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10)
            VideoCodec.AV1 -> setOf(MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10,
                MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10)
        }
    } else null
    val candidates = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.mapNotNull { codec ->
        if (codec.isEncoder || !codec.isHardwareAccelerated || codec.isSoftwareOnly ||
            codec.supportedTypes.none { it.equals(mime, ignoreCase = true) }) return@mapNotNull null
        try {
            val capabilities = codec.getCapabilitiesForType(mime)
            val supportsMode = (hdrProfiles == null || capabilities.profileLevels.any { it.profile in hdrProfiles }) &&
                capabilities.videoCapabilities?.areSizeAndRateSupported(
                    profile.width, profile.height, profile.fps.toDouble(),
                ) == true
            DecoderCandidate(codec, codec.name, codec.isHardwareAccelerated, codec.isSoftwareOnly, supportsMode,
                capabilities.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency))
        } catch (e: IllegalArgumentException) {
            Log.w("Rustylight", "Could not query ${codec.name} for $mime", e)
            null
        }
    }
    return chooseDecoder(candidates)
}

/** Which [VENDOR_LOW_LATENCY] set this decoder takes, for both media paths. */
private fun vendorLowLatencyFor(info: MediaCodecInfo, mime: String): Int {
    val features = info.getCapabilitiesForType(mime)
    val advertised = if (Build.VERSION.SDK_INT >= 31 && isMediaTekDecoder(info.name)) {
        try {
            MediaCodec.createByCodecName(info.name).run {
                try { supportedVendorParameters.toSet() } finally { release() }
            }
        } catch (e: Exception) {
            Log.w("Rustylight", "Could not query vendor parameters for ${info.name}", e)
            emptySet()
        }
    } else emptySet()
    return vendorLowLatency(info.name, advertised + features.defaultFormat.keys)
}

private fun standardLowLatency(info: MediaCodecInfo, mime: String) = Build.VERSION.SDK_INT >= 30 &&
    info.getCapabilitiesForType(mime).isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)

private fun isQualcommDecoder(name: String) = name.startsWith("c2.qti.", true) || name.startsWith("omx.qcom.", true)

internal class MediaPipeline(
    private val surface: Surface,
    private val profile: VideoProfile,
    private val context: Context? = null,
    private val onRumble: (Int, Int, Int) -> Unit = { _, _, _ -> },
    private val onTriggerRumble: (Int, Int, Int) -> Unit = { _, _, _ -> },
    private val onClipboard: (String) -> Unit = {},
    private val onDisplays: (String) -> Unit = {},
    private val onSessionMoved: () -> Unit = {},
    private val wake: Runnable,
    private val requestKeyframe: () -> Unit,
) : AutoCloseable {
    private val decoderInfo = requireNotNull(hardwareDecoder(profile)) { "Аппаратный декодер не поддерживает этот профиль" }
    // What the decoder is asked for, the same on both media paths. Asked once: the MediaTek
    // answer opens a codec. Set before the native path opens, which reads them.
    private val vendorKeys = vendorLowLatencyFor(decoderInfo, profile.codec.mime)
    private val lowLatencyFeature = standardLowLatency(decoderInfo, profile.codec.mime)
    // Native state is exclusively used under this instance's monitor, including the call
    // that starts Choreographer on the UI thread and the detach path releasing the Surface.
    private var nativeHandle = if (BuildConfig.NDK_MEDIA &&
        (profile.audioChannels == 2 || Build.VERSION.SDK_INT >= 32)
    ) openNative() else 0L


    private fun openNative(): Long = try {
        val flags = (if (profile.hdr) 1 else 0) or (if (profile.fullRange) 2 else 0) or
            (if (lowLatencyFeature) 4 else 0) or (if (profile.audioEffects) 8 else 0) or
            (if (isQualcommDecoder(decoderInfo.name)) 16 else 0)
        Native.createMedia(surface, decoderInfo.name, profile.codec.mime,
            intArrayOf(profile.width, profile.height, profile.fps, flags, profile.pacing.ordinal, vendorKeys), wake).also {
            check(it != 0L) { "Не удалось открыть нативный медиатракт" }
        }
    } catch (error: NativeMediaFailure) {
        Log.w("Rustylight", "Native media start failed; using Java media", error)
        0L
    }
    private var videoCodec: MediaCodec? = null
    private var audioCodec: MediaCodec? = null
    private var track: AudioTrack? = null
    // Set from the stream's audio thread when the native speaker opens.
    @Volatile private var effectsSession: Int? = null
    private var pendingPcm: ByteBuffer? = null
    private var pendingPcmIndex = -1
    private var waitingForKey = true
    private var nextRequest = 0L
    private val audioInfo = MediaCodec.BufferInfo()
    private val videoInfo = MediaCodec.BufferInfo()
    private val main = Handler(Looper.getMainLooper())
    private val closed = AtomicBoolean()
    private val frameClock = BalancedFrameClock(profile.fps)
    private val lastVsync = AtomicLong()
    @Volatile private var pendingVideo = -1
    private val vsyncCallback = object : Choreographer.FrameCallback {
        override fun doFrame(frameTimeNanos: Long) {
            if (closed.get()) return
            lastVsync.set(frameTimeNanos)
            if (pendingVideo >= 0) wake.run()
            Choreographer.getInstance().postFrameCallback(this)
        }
    }
    private val javaRendered = AtomicLong()
    private var javaReceived = 0L
    private var javaDecodeDrops = 0L
    private var javaAudioDrops = 0L
    private var javaSubmitted = 0L
    private var javaWaited = 0L
    private var javaKeyframes = 0L
    private var javaSkipped = 0L
    /** The configure attempt the Java decoder accepted; -1 until it runs. */
    private var javaAttempt = -1
    private var javaOutputFormat: String? = null
    private var javaDecoderChanges = 0L
    private var fallbackNeedsIdr = false
    private val javaDrainBudget = CodecDrainBudget()
    private var nativeAudioTail: Long? = null
    private val retryQueued = AtomicBoolean()
    private val retryDrain = Runnable {
        retryQueued.set(false)
        if (!closed.get()) wake.run()
    }
    val received get() = stat(0, javaReceived)
    val rendered get() = stat(1, javaRendered.get())
    val decodeDrops get() = stat(2, javaDecodeDrops)
    val audioDrops get() = stat(3, javaAudioDrops)
    val submitted get() = stat(4, javaSubmitted)
    /** Frames that waited for a free decoder input: a pause of the network delivers them together. */
    val waited get() = stat(6, 0) + javaWaited
    /** Keyframes asked from the host. */
    val keyframeRequests get() = stat(7, 0) + javaKeyframes
    /** Frames discarded while a keyframe was on its way. */
    val skipped get() = stat(8, 0) + javaSkipped
    val renderedAvailable get() = stat(5, 1) != 0L
    /** Grows when a decoder starts and when it announces an output format. */
    val decoderChanges get() = stat(9, 0) + javaDecoderChanges

    @Synchronized private fun stat(kind: Int, fallback: Long): Long =
        if (nativeHandle != 0L) Native.mediaStat(nativeHandle, kind) else fallback

    /**
     * The decoder that runs and how it was set up, for the session report; null until one runs.
     * The options are those of the configure attempt it accepted, the same on both media paths.
     */
    @Synchronized fun decoderState(): SessionReport.Decoder? {
        val native = nativeHandle != 0L
        val attempt = if (native) Native.mediaStat(nativeHandle, 10).toInt() else javaAttempt
        if (attempt < 0) return null
        val options = lowLatencyOptions(attempt, vendorKeys, lowLatencyFeature, isQualcommDecoder(decoderInfo.name))
        return SessionReport.Decoder(decoderInfo.name, if (native) "native" else "java", attempt, options.map { it.first },
            if (native) Native.mediaOutputFormat(nativeHandle) else javaOutputFormat)
    }

    init {
        val limits = decoderInfo.getCapabilitiesForType(profile.codec.mime).videoCapabilities
        val rates = try {
            limits?.getSupportedFrameRatesFor(profile.width, profile.height)
        } catch (e: IllegalArgumentException) {
            Log.w("Rustylight", "Decoder did not report rates for the requested resolution", e)
            null
        }
        Log.i("Rustylight", "Decoder ${decoderInfo.name}: ${profile.width}x${profile.height}@${profile.fps}, supported rates=$rates")
        if (profile.pacing == FramePacing.BALANCED) {
            main.post {
                synchronized(this) {
                    if (!closed.get()) {
                        if (nativeHandle != 0L) {
                            try { Native.startMediaVsync(nativeHandle) }
                            catch (error: NativeMediaFailure) { fallbackFromNative(error) }
                        }
                        else Choreographer.getInstance().postFrameCallback(vsyncCallback)
                    }
                }
            }
        }
    }

    private fun requestIdr() {
        waitingForKey = true
        val now = System.nanoTime()
        if (now >= nextRequest) {
            nextRequest = now + 250_000_000L
            javaKeyframes++
            requestKeyframe()
        }
    }

    private var hdrStaticInfo: ByteArray? = null
    private val hdrStartup = if (profile.hdr) HdrStartup() else null

    // JNI callbacks execute on the session executor.
    fun hdrMode(enabled: Boolean, staticInfo: ByteArray) {
        if (!profile.hdr) return
        check(enabled) { "Хост прекратил передачу HDR10" }
        hdrStaticInfo = staticInfo.takeIf { it.size == 25 }
        hdrStartup?.ready()
    }

    // JNI lends this buffer only for the duration of this call.
    fun video(bytes: ByteBuffer) {
        javaReceived++
        if (videoCodec == null && hdrStartup?.shouldWait(System.nanoTime()) == true) {
            requestIdr()
            return
        }
        if (waitingForKey || videoCodec == null) {
            val config = decoderConfig(bytes, profile.codec)
            if (!config.keyframe || (videoCodec == null && !config.hasConfig)) { javaSkipped++; requestIdr(); return }
            if (videoCodec == null) {
                Log.i(SESSION_LOG_TAG, "First IDR with decoder configuration: ${bytes.remaining()} bytes")
                val mime = profile.codec.mime
                val format = MediaFormat.createVideoFormat(mime, profile.width, profile.height).apply {
                    config.csd.forEachIndexed { index, csd -> setByteBuffer("csd-$index", ByteBuffer.wrap(csd)) }
                    setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, videoInputBufferSize(profile.width, profile.height, bytes.remaining()))
                    setFloat(MediaFormat.KEY_FRAME_RATE, profile.fps.toFloat())
                    setInteger(MediaFormat.KEY_COLOR_RANGE,
                        if (profile.fullRange) MediaFormat.COLOR_RANGE_FULL else MediaFormat.COLOR_RANGE_LIMITED)
                    if (profile.hdr) {
                        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT2020)
                        setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_ST2084)
                        hdrStaticInfo?.let { setByteBuffer(MediaFormat.KEY_HDR_STATIC_INFO, ByteBuffer.wrap(it)) }
                    }
                }
                Log.i(SESSION_LOG_TAG, "Configuring MediaCodec ${decoderInfo.name}: ${profile.width}x${profile.height}@${profile.fps}")
                var codec: MediaCodec? = null
                for (attempt in 0 until CONFIGURE_ATTEMPTS) {
                    val candidate = MediaCodec.createByCodecName(decoderInfo.name)
                    val options = lowLatencyOptions(attempt, vendorKeys, lowLatencyFeature, isQualcommDecoder(decoderInfo.name))
                    val attemptFormat = MediaFormat(format).apply { options.forEach { (key, value) -> setInteger(key, value) } }
                    try {
                        candidate.configure(attemptFormat, surface, null, 0)
                        Log.i(SESSION_LOG_TAG, "Decoder options: ${options.joinToString { it.first }.ifEmpty { "none" }}")
                        codec = candidate
                        javaAttempt = attempt
                        javaDecoderChanges++
                        break
                    } catch (e: Exception) {
                        candidate.release()
                        // The last attempt has no extra options: that failure is the real one.
                        if (attempt == CONFIGURE_ATTEMPTS - 1) throw e
                        Log.w(SESSION_LOG_TAG, "Decoder rejected ${options.map { it.first }}; retrying with fewer options", e)
                    }
                }
                val started = requireNotNull(codec)
                videoCodec = started
                started.setOnFrameRenderedListener({ _, _, _ -> javaRendered.incrementAndGet() }, main)
                started.start()
                Log.i(SESSION_LOG_TAG, "MediaCodec ${decoderInfo.name} started")
            }
            waitingForKey = false
        }
        if (!submit(requireNotNull(videoCodec), bytes.remaining()) { it.put(bytes) }) { javaDecodeDrops++; requestIdr() }
        drainVideo()
    }

    private inline fun submit(codec: MediaCodec, size: Int, write: (ByteBuffer) -> Unit): Boolean {
        val index = codec.dequeueInputBuffer(0)
        if (index < 0) return false
        val buffer = requireNotNull(codec.getInputBuffer(index))
        val capacity = buffer.remaining()
        val accepted = copyCodecInput(buffer, size, write) { queued ->
            codec.queueInputBuffer(index, 0, queued, System.nanoTime() / 1000L, 0)
        }
        if (!accepted) {
            Log.w("Rustylight", "MediaCodec input overflow: $size bytes for a $capacity byte buffer")
            return false
        }
        javaDrainBudget.queued(codec === videoCodec, System.nanoTime())
        return true
    }

    private fun drainVideo() {
        val codec = videoCodec ?: return
        while (true) {
            val index = codec.dequeueOutputBuffer(videoInfo, 0)
            if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                javaOutputFormat = codec.outputFormat.toString()
                javaDecoderChanges++
                continue
            }
            if (index < 0) break
            javaDrainBudget.output(true)
            if (profile.pacing == FramePacing.SMOOTH || profile.pacing == FramePacing.LIMITED) {
                codec.releaseOutputBuffer(index, 0L)
                javaSubmitted++
                continue
            }
            if (pendingVideo >= 0) {
                codec.releaseOutputBuffer(pendingVideo, false)
                javaDecodeDrops++
            }
            pendingVideo = index
        }
        if (pendingVideo < 0) return
        val vsync = lastVsync.get()
        if (profile.pacing == FramePacing.BALANCED && !frameClock.isDue(vsync)) return
        codec.releaseOutputBuffer(pendingVideo, if (profile.pacing == FramePacing.BALANCED) vsync else System.nanoTime())
        javaSubmitted++
        pendingVideo = -1
    }

    fun audio(bytes: ByteArray) {
        if (audioCodec == null) {
            val channels = profile.audioChannels
            val layout = profile.opus ?: OpusLayout.STEREO
            require(layout.channels == channels) { "Хост не согласовал раскладку многоканального звука" }
            val channelMask = requireNotNull(audioChannelMask(channels)) { "Неизвестная раскладка звука" }
            val minBuffer = AudioTrack.getMinBufferSize(48_000, channelMask, AudioFormat.ENCODING_PCM_16BIT)
            require(minBuffer > 0) { "Аудиовыход 48 кГц для $channels каналов недоступен" }
            val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, 48_000, channels).apply {
                setByteBuffer("csd-0", ByteBuffer.wrap(layout.header()))
                setByteBuffer("csd-1", ByteBuffer.wrap(ByteArray(8)))
                setByteBuffer("csd-2", ByteBuffer.wrap(ByteArray(8)))
                setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
            }
            val codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
            audioCodec = codec
            codec.configure(format, null, null, 0)
            codec.start()
            openTrack(channelMask, minBuffer)
        }
        if (track == null) {
            // The output went away (headphones, Bluetooth, HDMI): only the sound is reopened.
            val channelMask = requireNotNull(audioChannelMask(profile.audioChannels)) { "Неизвестная раскладка звука" }
            openTrack(channelMask, AudioTrack.getMinBufferSize(48_000, channelMask, AudioFormat.ENCODING_PCM_16BIT))
        }
        drainAudio()
        if (!submit(requireNotNull(audioCodec), bytes.size) { it.put(bytes) }) javaAudioDrops++
    }

    private fun openTrack(channelMask: Int, minBuffer: Int) {
        require(minBuffer > 0) { "Аудиовыход 48 кГц для ${profile.audioChannels} каналов недоступен" }
        val speaker = AudioTrack.Builder()
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setAudioFormat(AudioFormat.Builder().setSampleRate(48_000).setChannelMask(channelMask)
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
            .setBufferSizeInBytes(minBuffer)
            .setPerformanceMode(if (profile.audioChannels == 2 && !profile.audioEffects) {
                AudioTrack.PERFORMANCE_MODE_LOW_LATENCY
            } else AudioTrack.PERFORMANCE_MODE_NONE)
            .build()
        track = speaker
        speaker.play()
        if (profile.audioEffects) {
            openAudioEffects(speaker.audioSessionId)
        }
    }

    /** Writes what the track takes; false when the output device is gone and must be reopened. */
    private fun write(speaker: AudioTrack, pcm: ByteBuffer): Boolean {
        val result = speaker.write(pcm, pcm.remaining(), AudioTrack.WRITE_NON_BLOCKING)
        if (result == AudioTrack.ERROR_DEAD_OBJECT) {
            Log.i(SESSION_LOG_TAG, "Audio output changed; reopening it")
            runCatching { speaker.release() }
            track = null
            return false
        }
        check(result >= 0) { "Ошибка воспроизведения звука ($result)" }
        return true
    }

    private fun drainAudio() {
        val codec = audioCodec ?: return
        while (true) {
            val speaker = track ?: return
            pendingPcm?.let { pcm ->
                if (!write(speaker, pcm)) return
                if (!pcm.hasRemaining()) {
                    codec.releaseOutputBuffer(pendingPcmIndex, false)
                    pendingPcmIndex = -1
                    pendingPcm = null
                }
            }
            val index = codec.dequeueOutputBuffer(audioInfo, 0)
            if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                check(codec.outputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT) == profile.audioChannels) {
                    "Декодер выдал другую раскладку звука"
                }
                continue
            }
            if (index < 0) return
            javaDrainBudget.output(false)
            if (pendingPcm != null) {
                // The device is a whole packet behind: the rest of the old packet goes, not the
                // new one, so the sound stays close to the picture (as on the native path).
                codec.releaseOutputBuffer(pendingPcmIndex, false)
                javaAudioDrops++
            }
            val pcm = requireNotNull(codec.getOutputBuffer(index))
            pcm.position(audioInfo.offset); pcm.limit(audioInfo.offset + audioInfo.size)
            // MediaCodec keeps this buffer valid until its output index is released.
            pendingPcmIndex = index
            pendingPcm = pcm
        }
    }
    /** Cold JNI path used only while waiting for decoder config or a fresh keyframe. */
    fun videoConfig(bytes: ByteBuffer, needsConfig: Boolean): Array<ByteArray>? {
        val config = decoderConfig(bytes, profile.codec)
        return config.csd.toTypedArray().takeIf { config.keyframe && (!needsConfig || config.hasConfig) }
    }

    fun nativeVideoStarted() {
        Log.i("Rustylight", "Native Android media video started (AMediaCodec)")
    }

    fun nativeAudioStarted() {
        Log.i("Rustylight", "Native Android media audio started (AAudio)")
    }

    @Synchronized fun pollNetwork(): Boolean = try {
        Native.pump(this, nativeHandle)
    } catch (error: NativeMediaFailure) {
        fallbackFromNative(error)
        true
    }

    @Synchronized fun drain() {
        if (nativeHandle != 0L) {
            try {
                if (Native.drainMedia(nativeHandle)) {
                    val now = System.nanoTime()
                    val start = nativeAudioTail ?: now.also { nativeAudioTail = it }
                    if (withinDrainBudget(start, now)) retryDrainSoon()
                } else nativeAudioTail = null
            }
            catch (error: NativeMediaFailure) { fallbackFromNative(error) }
        } else {
            if (fallbackNeedsIdr) {
                fallbackNeedsIdr = false
                requestIdr()
            }
            drainVideo(); drainAudio()
            if (javaDrainBudget.awaitingOutput(System.nanoTime(), pendingPcm != null)) retryDrainSoon()
        }
    }

    private fun retryDrainSoon() {
        if (retryQueued.compareAndSet(false, true) && !main.postDelayed(retryDrain, 2)) retryQueued.set(false)
    }

    private fun fallbackFromNative(error: NativeMediaFailure) {
        check(nativeHandle != 0L) { "No native media to replace" }
        Log.w("Rustylight", "Native media failed; using Java media", error)
        javaReceived += received; javaRendered.addAndGet(rendered); javaSubmitted += submitted
        javaDecodeDrops += decodeDrops; javaAudioDrops += audioDrops
        javaWaited = waited; javaKeyframes = keyframeRequests; javaSkipped = skipped
        // The count keeps growing across the change of path, so the report sees the next decoder.
        javaDecoderChanges = decoderChanges + 1
        releaseNative()
        fallbackNeedsIdr = true
        if (profile.pacing == FramePacing.BALANCED) {
            main.post { if (!closed.get()) Choreographer.getInstance().postFrameCallback(vsyncCallback) }
        }
        wake.run()
    }

    // Native.pump delivers host feedback on the same session executor as media.
    fun rumble(slot: Int, low: Int, high: Int) = onRumble(slot, low, high)
    fun rumbleTriggers(slot: Int, left: Int, right: Int) = onTriggerRumble(slot, left, right)
    // Rustyshine extensions.
    fun clipboard(text: String) = onClipboard(text)
    fun displays(json: String) = onDisplays(json)
    fun sessionMoved() = onSessionMoved()

    fun openAudioEffects(session: Int) {
        audioEffectSession(AudioEffect.ACTION_OPEN_AUDIO_EFFECT_CONTROL_SESSION, session)
        effectsSession = session
    }

    private fun audioEffectSession(action: String, session: Int) {
        val app = requireNotNull(context) { "Для аудиоэффектов нужен контекст приложения" }
        app.sendBroadcast(Intent(action).putExtra(AudioEffect.EXTRA_AUDIO_SESSION, session)
            .putExtra(AudioEffect.EXTRA_PACKAGE_NAME, app.packageName)
            .putExtra(AudioEffect.EXTRA_CONTENT_TYPE, AudioEffect.CONTENT_TYPE_GAME))
    }

    private fun releaseNative() {
        try {
            effectsSession?.let { audioEffectSession(AudioEffect.ACTION_CLOSE_AUDIO_EFFECT_CONTROL_SESSION, it) }
        } finally {
            effectsSession = null
            if (nativeHandle != 0L) {
                Native.closeMedia(nativeHandle)
                nativeHandle = 0L
            }
        }
    }

    @Synchronized override fun close() {
        if (!closed.compareAndSet(false, true)) return
        main.removeCallbacks(retryDrain)
        if (profile.pacing == FramePacing.BALANCED) {
            main.post { Choreographer.getInstance().removeFrameCallback(vsyncCallback) }
        }
        try { releaseNative() } finally {
            try { videoCodec?.release() } finally {
                try { audioCodec?.release() } finally { track?.release() }
            }
        }
        videoCodec = null; audioCodec = null; track = null; pendingPcm = null; pendingPcmIndex = -1; pendingVideo = -1
    }

    // Last in the class: the sinks may call back at once, so every property is set by now.
    init {
        // Without the sinks, frames keep coming through pump() on the session executor.
        if (nativeHandle != 0L) {
            try { Native.attachMediaSinks(nativeHandle, this) }
            catch (error: Exception) { Log.w("Rustylight", "Native media stays on the session executor", error) }
        }
    }
}

internal class HdrStartup {
    private var firstVideo: Long? = null
    private var modeReceived = false

    fun ready() { modeReceived = true }

    fun shouldWait(now: Long): Boolean {
        if (modeReceived) return false
        val first = firstVideo ?: now.also { firstVideo = it }
        // Some hosts send static metadata only in the video, so the wait has a fixed bound.
        return now - first < 250_000_000L
    }
}
