package dev.rustylight.client

import android.content.Context
import android.view.Display
import androidx.compose.ui.geometry.Offset
import kotlin.math.roundToInt

internal enum class AndroidResolution(val label: String, val w: Int, val h: Int, val defaultBitrate: Int) {
    P360("360p", 640, 360, 2_000),
    P720("720p", 1280, 720, 8_000),
    P1080("1080p", 1920, 1080, 18_000),
    P1440("1440p", 2560, 1440, 26_000),
    P2160("4K", 3840, 2160, 45_000),
    NATIVE("Размер экрана", 0, 0, 0),
    NATIVE_SAFE("Размер экрана без вырезов", 0, 0, 0),
}

internal enum class AndroidCodec(val label: String, val codec: VideoCodec?) {
    AUTO("Автоматически", null),
    H264("H.264", VideoCodec.H264),
    HEVC("HEVC", VideoCodec.HEVC),
    AV1("AV1", VideoCodec.AV1),
}

internal data class AndroidSettings(
    val resolution: AndroidResolution = AndroidResolution.P1080,
    val fps: Int = 60,
    val bitrateMbps: Int = 0,
    val codec: AndroidCodec = AndroidCodec.AUTO,
    val hdr: Boolean = false,
    val fullRange: Boolean = false,
    val audioChannels: Int = 2,
    val audioEffects: Boolean = false,
    val localAudio: Boolean = false,
    val stretch: Boolean = false,
    val matchDisplayRefresh: Boolean = true,
    val switchTvDisplayMode: Boolean = true,
    val pacing: FramePacing = FramePacing.LOW_LATENCY,
    val directPointer: Boolean = false,
    val autoEndApp: Boolean = false,
    val statsOverlay: Boolean = false,
    val sessionReports: Boolean = false,
    val connectionWarnings: Boolean = true,
    /** Stop Wi-Fi Direct listening while a stream runs: see `PlayerActivity.quietWifiDirect`. */
    val quietWifiDirect: Boolean = true,
    val virtualPad: Boolean = false,
    val padOpacity: Float = 0.55f,
    val padLayout: PadLayout = PadLayout(),
    val padHaptics: Boolean = false,
    val padDeadzone: Float = 0.07f,
    val swapPadFaceButtons: Boolean = false,
    val usbXboxOverride: Boolean = false,
    /** On a TV, the remote's arrows and OK drive the host cursor instead of arrow keys and Enter. */
    val remoteCursor: Boolean = true,
    /** Rustyshine extensions to request: adaptive bitrate, clipboard, latency, takeover notice, displays. */
    val rustyshine: Int = RUSTYSHINE_DEFAULT,
) {
    fun localOptions(profile: VideoProfile) = profile.copy(audioEffects = audioEffects, stretch = stretch,
        ignoreDisplayCutout = resolution == AndroidResolution.NATIVE, matchDisplayRefresh = matchDisplayRefresh, pacing = pacing)

    fun suggestedProfile(display: Display?, safeWidth: Int, safeHeight: Int, tv: Boolean = false): VideoProfile {
        val mode = display?.mode
        val (rawWidth, rawHeight) = when (resolution) {
            AndroidResolution.NATIVE -> (mode?.physicalWidth ?: safeWidth) to (mode?.physicalHeight ?: safeHeight)
            AndroidResolution.NATIVE_SAFE -> if (tv && mode != null) mode.physicalWidth to mode.physicalHeight
                else safeWidth to safeHeight
            else -> resolution.w to resolution.h
        }
        val width = maxOf(rawWidth, rawHeight).coerceIn(320, 3840) and -2
        val height = minOf(rawWidth, rawHeight).coerceIn(200, 2160) and -2
        val refresh = mode?.refreshRate ?: 60f
        val tvModes = if (tv && switchTvDisplayMode) display?.supportedModes?.map { it.tvMode() }
            .orEmpty().filter { !hdr || it.hdr10 != false } else emptyList()
        val preferredRefresh = if (mode != null) nativeRefresh(mode.tvMode(), tvModes) else refresh
        val requestedRate = if (fps == 0) preferredRefresh.roundToInt().coerceIn(1, 120) else fps
        val streamRefresh = chooseTvDisplayMode(tvModes, width, height, requestedRate)?.refresh ?: refresh
        val defaultBitrate = resolution.defaultBitrate.takeIf { it > 0 } ?: when {
            width >= 3840 -> 45_000
            width >= 2560 -> 26_000
            width >= 1920 -> 18_000
            width >= 1280 -> 8_000
            else -> 2_000
        }
        val bitrate = if (bitrateMbps == 0) (defaultBitrate * requestedRate / 60).coerceAtLeast(500) else bitrateMbps * 1000
        val videoCodec = codec.codec ?: if (hdr || width >= 2560 || requestedRate > 60) VideoCodec.HEVC else VideoCodec.H264
        return localOptions(VideoProfile(width, height, requestedRate, bitrate, videoCodec == VideoCodec.HEVC,
            codec = videoCodec, hdr = hdr, fullRange = fullRange, audioChannels = audioChannels, localAudio = localAudio,
            extensions = rustyshine))
            .withDisplayRefresh(streamRefresh)
    }
}

/** `ExtensionPrefs::default().mask()`: everything except the microphone. */
internal const val RUSTYSHINE_DEFAULT = 0x1f
internal const val RUSTYSHINE_MICROPHONE = 0x20

/**
 * What a device gets until its owner chooses. [generation] 2 is an installation that began with
 * this version or a later one; 1 began earlier, and what it showed by default does not change
 * under its owner with an update.
 */
internal object StreamDefaults {
    /**
     * A television shows every frame of the stream only in "Balance": its clock and the
     * computer's drift apart, and for minutes at a time "Minimal latency" lands two frames in
     * one refresh, where the screen drops one of them (45–50 shown of 60 on a TCL, measured
     * 2026-12-13). A phone keeps the lower latency: a touch on its own screen shows it.
     */
    fun pacing(tv: Boolean) = if (tv) FramePacing.BALANCED else FramePacing.LOW_LATENCY

    /** A new installation on a television streams at the size of its screen, not at 1080p. */
    fun resolution(tv: Boolean, generation: Int) =
        if (tv && generation >= 2) AndroidResolution.NATIVE_SAFE else AndroidResolution.P1080

    /** Generation 2 for an installation never updated, 1 for one that has a past. */
    fun generation(firstInstallTime: Long, lastUpdateTime: Long) = if (firstInstallTime == lastUpdateTime) 2 else 1
}

internal class AndroidSettingsStore(context: Context) {
    private val prefs = context.getSharedPreferences("stream_preferences", Context.MODE_PRIVATE)
    private val tv = context.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_LEANBACK)
    /** Decided at the first read and kept, so that an update does not move the defaults. */
    private val generation: Int = prefs.getInt("defaults", 0).takeIf { it > 0 } ?: run {
        val decided = try {
            val info = context.packageManager.getPackageInfo(context.packageName, 0)
            // Stored settings mean an owner who has chosen: whatever they did not touch stays.
            if (prefs.all.isEmpty()) StreamDefaults.generation(info.firstInstallTime, info.lastUpdateTime) else 1
        } catch (error: Exception) {
            1
        }
        prefs.edit().putInt("defaults", decided).apply()
        decided
    }

    private inline fun <reified T : Enum<T>> enum(key: String, default: T): T =
        enumValues<T>().firstOrNull { it.name == prefs.getString(key, null) } ?: default

    private fun fraction(key: String, default: Float): Float =
        prefs.getFloat(key, default).takeIf { it.isFinite() }?.coerceIn(0f, 1f) ?: default

    fun read() = AndroidSettings(
        resolution = enum("resolution", StreamDefaults.resolution(tv, generation)),
        fps = prefs.getInt("fps", 60),
        bitrateMbps = prefs.getInt("bitrate", 0),
        codec = enum("codec", AndroidCodec.AUTO),
        hdr = prefs.getBoolean("hdr", false),
        fullRange = prefs.getBoolean("fullRange", false),
        audioChannels = prefs.getInt("audioChannels", 2),
        audioEffects = prefs.getBoolean("audioEffects", false),
        localAudio = prefs.getBoolean("localAudio", false),
        stretch = prefs.getBoolean("stretch", false),
        matchDisplayRefresh = prefs.getBoolean("matchDisplayRefresh", true),
        switchTvDisplayMode = prefs.getBoolean("switchTvDisplayMode", prefs.getBoolean("matchDisplayRefresh", true)),
        pacing = enum("pacing", StreamDefaults.pacing(tv)),
        directPointer = prefs.getBoolean("directPointer", false),
        autoEndApp = prefs.getBoolean("autoEndApp", false),
        statsOverlay = prefs.getBoolean("statsOverlay", false),
        sessionReports = prefs.getBoolean("sessionReports", false),
        connectionWarnings = prefs.getBoolean("connectionWarnings", true),
        quietWifiDirect = prefs.getBoolean("quietWifiDirect", true),
        virtualPad = prefs.getBoolean("virtualPad", false),
        padOpacity = fraction("padOpacity", 0.55f).coerceIn(0.25f, 0.9f),
        padLayout = PadLayout(
            Offset(fraction("padLeftX", 0f), fraction("padLeftY", 1f)),
            Offset(fraction("padRightX", 1f), fraction("padRightY", 1f)),
        ),
        padHaptics = prefs.getBoolean("padHaptics", false),
        padDeadzone = fraction("padDeadzone", 0.07f).coerceIn(0f, 0.25f),
        swapPadFaceButtons = prefs.getBoolean("swapPadFaceButtons", false),
        usbXboxOverride = prefs.getBoolean("usbXboxOverride", false),
        remoteCursor = prefs.getBoolean("remoteCursor", true),
        rustyshine = prefs.getInt("rustyshine", RUSTYSHINE_DEFAULT),
    )

    fun write(settings: AndroidSettings) {
        prefs.edit().putString("resolution", settings.resolution.name).putInt("fps", settings.fps)
            .putInt("bitrate", settings.bitrateMbps).putString("codec", settings.codec.name)
            .putBoolean("hdr", settings.hdr).putBoolean("fullRange", settings.fullRange)
            .putInt("audioChannels", settings.audioChannels).putBoolean("audioEffects", settings.audioEffects)
            .putBoolean("localAudio", settings.localAudio).putBoolean("stretch", settings.stretch)
            .putBoolean("matchDisplayRefresh", settings.matchDisplayRefresh).putString("pacing", settings.pacing.name)
            .putBoolean("switchTvDisplayMode", settings.switchTvDisplayMode)
            .putBoolean("directPointer", settings.directPointer).putBoolean("autoEndApp", settings.autoEndApp)
            .putBoolean("statsOverlay", settings.statsOverlay).putBoolean("connectionWarnings", settings.connectionWarnings)
            .putBoolean("sessionReports", settings.sessionReports)
            .putBoolean("quietWifiDirect", settings.quietWifiDirect)
            .putBoolean("virtualPad", settings.virtualPad).putFloat("padOpacity", settings.padOpacity)
            .putFloat("padLeftX", settings.padLayout.left.x).putFloat("padLeftY", settings.padLayout.left.y)
            .putFloat("padRightX", settings.padLayout.right.x).putFloat("padRightY", settings.padLayout.right.y)
            .putBoolean("padHaptics", settings.padHaptics).putFloat("padDeadzone", settings.padDeadzone)
            .putBoolean("swapPadFaceButtons", settings.swapPadFaceButtons)
            .putBoolean("usbXboxOverride", settings.usbXboxOverride)
            .putBoolean("remoteCursor", settings.remoteCursor)
            .putInt("rustyshine", settings.rustyshine).apply()
    }

    fun markFirstTvStats(): Boolean {
        if (prefs.getBoolean("tvStatsShown", false)) return false
        prefs.edit().putBoolean("tvStatsShown", true).apply()
        return true
    }
}
