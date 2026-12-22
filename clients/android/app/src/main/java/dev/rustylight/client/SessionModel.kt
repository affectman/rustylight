package dev.rustylight.client

import android.app.Application
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.Build
import android.util.Log
import android.view.Surface
import androidx.compose.runtime.*
import androidx.lifecycle.AndroidViewModel
import java.util.Locale
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener

internal data class HostItem(val name: String, val address: String, val saved: Boolean = false)
internal data class AppItem(val id: Int, val title: String)
internal data class Last(val address: String, val app: Int, val profile: VideoProfile)
/** A Rustyshine host monitor the stream can switch to. */
internal data class HostDisplay(val id: Int, val name: String, val active: Boolean)
internal data class Screen(
    val hosts: List<HostItem> = emptyList(), val apps: List<AppItem> = emptyList(), val last: Last? = null,
    val address: String = "", val name: String = "", val paired: Boolean = false, val hevc: Boolean = false,
    val pin: String = "", val busy: Boolean = false, val streaming: Boolean = false,
    val phase: SessionPhase = SessionPhase.IDLE,
    val status: String = "", val error: String = "", val fps: Double = 0.0, val drops: Long = 0,
    val remembered: Boolean = false, val initialized: Boolean = false, val networkAllowed: Boolean = false,
    val inputEpoch: Long = 0,
    val hostId: String = "", val currentApp: Int = 0, val hiddenApps: Set<Int> = emptySet(),
    val codecModes: Long = 1, val utf8Text: Boolean = false,
    val nativePen: Boolean = false,
    val microphoneAvailable: Boolean = false,
    val microphoneActive: Boolean = false,
    val microphoneError: String = "",
    /** The host puts its computer to sleep when this device asks. */
    val offersSleep: Boolean = false,
    val maxAudioChannels: Int = 2,
    val artwork: Map<Int, Bitmap> = emptyMap(), val audioDrops: Long = 0,
    val rttMs: Double? = null, val jitterMs: Double? = null,
    val displays: List<HostDisplay> = emptyList(), val latencyMs: Double? = null, val hostBitrateMbps: Double? = null,
    val effectiveNotice: String = "", val videoQueueDrops: Long = 0, val videoQueueMs: Double? = null,
)

internal const val SESSION_LOG_TAG = "Rustylight"

internal fun Screen.endSession(error: String) =
    copy(streaming = false, phase = SessionPhase.ENDED, inputEpoch = 0, nativePen = false, status = "", error = error,
        displays = emptyList(), latencyMs = null, hostBitrateMbps = null,
        microphoneAvailable = false, microphoneActive = false, microphoneError = "", offersSleep = false)

internal fun Screen.initializationFailed(cause: Exception) =
    endSession(cause.localizedMessage ?: "Не удалось инициализировать клиент")

internal fun Screen.sessionResult(): String? = error.takeIf { it.isNotBlank() }

internal val standard = VideoProfile(1920, 1080, 60, 18000, false)
internal val gaming = VideoProfile(2560, 1440, 120, 30000, true)
private fun VideoProfile.json() = JSONObject().put("width", width).put("height", height)
    .put("fps", fps).put("bitrate_kbps", bitrate).put("hevc", codec == VideoCodec.HEVC)
    .put("codec", codec.name.lowercase(Locale.ROOT)).put("hdr", hdr).put("full_range", fullRange)
    .put("audio_channels", audioChannels).put("local_audio", localAudio).put("extensions", extensions)
private fun JSONObject.toProfile(): VideoProfile {
    val hevc = optBoolean("hevc")
    val codec = VideoCodec.entries.firstOrNull { it.name.equals(optString("codec"), ignoreCase = true) }
        ?: if (hevc) VideoCodec.HEVC else VideoCodec.H264
    return VideoProfile(getInt("width"), getInt("height"), getInt("fps"), getInt("bitrate_kbps"), codec == VideoCodec.HEVC,
        codec = codec, hdr = optBoolean("hdr"), fullRange = optBoolean("full_range"),
        audioChannels = optInt("audio_channels", 2), localAudio = optBoolean("local_audio"),
        extensions = optInt("extensions", 0))
}

private fun parseDisplays(json: String): List<HostDisplay> {
    val list = JSONArray(json)
    return List(list.length()) {
        val item = list.getJSONObject(it)
        HostDisplay(item.getInt("id"), item.getString("name"), item.optBoolean("active"))
    }
}

private fun VideoProfile.withNegotiatedAudio(result: JSONObject?): VideoProfile {
    if (result == null) {
        require(audioChannels == 2) { "Хост не согласовал многоканальный звук" }
        return this
    }
    val opus = result.getJSONObject("opus")
    val mapping = opus.getJSONArray("mapping")
    val layout = OpusLayout(opus.getInt("streams"), opus.getInt("coupled_streams"), List(mapping.length()) { mapping.getInt(it) })
    require(layout.channels == audioChannels) { "Хост согласовал другую раскладку звука" }
    return copy(opus = layout)
}
internal fun command(op: String, vararg fields: Pair<String,Any>): String {
    val data = JSONObject().put("op", op)
    fields.forEach { (name, value) -> data.put(name, value) }
    return Native.command(data.toString())
}

class SessionModel(application: Application) : AndroidViewModel(application) {
    private val worker = ScheduledThreadPoolExecutor(1).apply {
        removeOnCancelPolicy = true
        setExecuteExistingDelayedTasksAfterShutdownPolicy(false)
    }
    private val wake = SessionWake(worker, ::runTick)
    private val actionPending = AtomicBoolean()
    private val main = Handler(Looper.getMainLooper())
    private val store = ProfileStore(application)
    /** The profile write the player's copy reflects; a later one came from the launcher. */
    private var profileGeneration = 0L
    private val shortcuts = LauncherShortcutStore(application)
    private val television = application.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)
    private val catalogPreferences = application.getSharedPreferences("catalog", Context.MODE_PRIVATE)
    private val settingsStore = AndroidSettingsStore(application)
    internal var settings by mutableStateOf(settingsStore.read())
        private set
    private var current = Screen()
    internal var ui by mutableStateOf(Screen())
        private set
    private var active: Last? = null
    private var connected = false
    private var foreground = true
    private var pendingSuspension: ScheduledFuture<*>? = null
    @Volatile private var microphoneVisible = false
    @Volatile private var observing = false
    private val microphoneGeneration = AtomicLong()
    private var microphone: MicrophoneCapture? = null
    private val recovery = RecoveryWindow()
    private val inputs = InputMailbox()
    // Input leaves on the thread that produced it (UI, controllers) instead of waiting for the
    // session executor, which pumps media for up to 4 ms at a time. The lock keeps the order.
    private val sending = Any()
    private val mediaLock = Any()
    private var display: Surface? = null
    private var media: MediaPipeline? = null
    internal var rumbleInput: ((Int, Int, Int) -> Unit)? = null
    internal var triggerRumbleInput: ((Int, Int, Int) -> Unit)? = null
    private var lastDisplayTick = 0L
    private var lastRendered = 0L
    private var lastSubmitted = 0L
    private var housekeeping: ScheduledFuture<*>? = null
    private var totalReceived = 0L; private var totalRendered = 0L; private var totalSubmitted = 0L; private var totalDrops = 0L
    private var totalWaited = 0L; private var totalKeyframes = 0L; private var totalSkipped = 0L
    private var runStart = 0L; private var lastLog = 0L; private var reconnects = 0
    private val reporter = SessionReporter(application, main)
    /** The screen's mode, set by the player's activity; the session report keeps every change. */
    @Volatile internal var screen: SessionReport.Screen? = null
    private var reportedScreen: SessionReport.Screen? = null
    /** [MediaPipeline.decoderChanges] the report has seen. */
    private var reportedDecoder = -1L

    init {
        Tr.use(application)
        work {
            try {
                val (stored, generation) = store.readTracked()
                Native.init(stored)
                profileGeneration = generation
                persist()
            } catch (e: Exception) {
                Log.e(SESSION_LOG_TAG, "Session initialization failed", e)
                change { initializationFailed(e) }
                return@work
            }
            change { copy(initialized = true) }
            syncPermission()
        }
    }
    private fun change(update: Screen.() -> Screen) {
        current = current.update()
        val frame = current
        main.post { ui = frame }
    }
    private fun work(block: () -> Unit) {
        worker.execute {
            try { block() }
            catch (e: Exception) { report(e) }
        }
    }
    private fun report(error: Exception, phase: SessionPhase = current.phase) {
        change {
            copy(busy = false, pin = "", status = "", error = error.localizedMessage ?: "Ошибка подключения", phase = phase,
                paired = paired && error !is PairingRequired && error !is TrustChanged,
                apps = if (error is PairingRequired || error is TrustChanged) emptyList() else apps,
                name = if (error is TrustChanged) "" else name)
        }
    }
    /** Returns false when another action is still running and this one was dropped. */
    private fun runAction(block: () -> Unit): Boolean {
        if (!actionPending.compareAndSet(false, true)) return false
        work {
            change { copy(busy = true, error = "") }
            // Free the slot before the UI sees busy = false, so an action it starts then is not dropped.
            try { block() } finally { actionPending.set(false); change { copy(busy = false) } }
        }
        return true
    }
    /** A launch for the player: CONNECTING, then STREAMING from begin(), or ENDED with the error. */
    private fun runLaunch(block: () -> Unit) = runAction {
        Log.i(SESSION_LOG_TAG, "Opening player session")
        change { copy(phase = SessionPhase.CONNECTING) }
        try { block() }
        catch (e: Exception) {
            Log.e(SESSION_LOG_TAG, "Session launch failed", e)
            report(e, phase = current.phase.launchFailed())
        }
    }
    private fun persist() {
        val raw = command("last")
        val last = if (raw == "null") null else JSONArray(raw).let {
            val saved = Last(it.getString(0), it.getInt(1), it.getJSONObject(2).toProfile())
            active?.takeIf { running -> running.address == saved.address && running.app == saved.app } ?: saved
        }
        change { copy(last = last) }
        profileGeneration = store.writeSession(profileGeneration, Native::snapshot, Native::snapshotOver)
    }
    private fun hosts(op: String): List<HostItem> = JSONArray(command(op)).let { a ->
        List(a.length()) { a.getJSONArray(it).let { row -> HostItem(row.getString(0), row.getString(1), saved = op == "saved") } }
    }
    internal fun saveSettings(next: AndroidSettings) {
        settingsStore.write(next)
        settings = next
    }
    internal fun permissionChanged() = work { if (current.initialized) syncPermission() }
    private fun syncPermission() {
        val granted = Build.VERSION.SDK_INT < 37 || getApplication<Application>()
            .checkSelfPermission(android.Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED
        if (granted == current.networkAllowed) return
        change { copy(networkAllowed = granted) }
    }
    private fun select(address: String): JSONObject {
        Log.i(SESSION_LOG_TAG, "Inspecting selected host")
        val saved = hosts("saved")
        val known = saved.any { it.address.equals(address, true) || it.address.equals(address + ":47989", true) }
        change { copy(address = address, name = "", paired = false, apps = emptyList(), remembered = known,
            pin = "", hostId = "", currentApp = 0, hiddenApps = emptySet(), artwork = emptyMap(),
            utf8Text = false, codecModes = 1, maxAudioChannels = 2) }
        val info = JSONObject(command("inspect", "address" to address))
        persist()
        val rememberedHosts = hosts("saved")
        val canonical = info.getString("address")
        change { copy(address = canonical, name = info.getString("name"), paired = info.getBoolean("paired"),
            hostId = info.getString("id"), currentApp = info.getInt("current_game"),
            codecModes = info.optLong("codec_modes", if (info.getBoolean("hevc")) 0x101L else 1L),
            utf8Text = info.optBoolean("utf8_text"),
            maxAudioChannels = info.optInt("max_audio_channels", 2),
            hosts = rememberedHosts, remembered = true,
            hevc = info.getBoolean("hevc"), status = if (info.getBoolean("busy")) "На хосте есть активный сеанс" else "") }
        Log.i(SESSION_LOG_TAG, "Host inspected: paired=${current.paired}, activeApp=${current.currentApp != 0}")
        return info
    }
    private fun loadApps(): List<AppItem> {
        val data = JSONArray(command("apps"))
        val list = List(data.length()) { data.getJSONObject(it).let { app -> AppItem(app.getInt("id"), app.getString("title")) } }
        val hidden = catalogPreferences.getStringSet(current.hostId, emptySet()).orEmpty().mapNotNull { it.toIntOrNull() }.toSet()
        change { copy(apps = list, hiddenApps = hidden) }
        return list
    }
    internal fun openShortcut(token: String, profile: VideoProfile, automaticCodec: Boolean, hdrOutput: Boolean) = runLaunch {
        check(active == null) { "Сначала отключитесь от текущего сеанса" }
        val target = requireNotNull(shortcuts.resolve(token)) { "Ярлык больше не доступен" }
        require(target.isSaved(hosts("saved").map { it.address })) { "Компьютер удалён или его адрес изменился" }
        val info = select(target.address)
        require(info.getString("id") == target.hostId && info.getBoolean("paired")) { "Откройте компьютер и подтвердите сопряжение" }
        val catalog = loadApps()
        require(target.canLaunch(current.hostId, current.paired, catalog.map { it.id })) { "Приложение больше не доступно" }
        require(current.currentApp == 0 || current.currentApp == target.appId) { "Выберите приложение в каталоге для переключения" }
        begin(Last(current.address, target.appId, resolveVideo(profile, automaticCodec, hdrOutput)), current.currentApp == target.appId)
    }
    /** Starts what the launcher asked for: `mode` is "launch", "resume", "takeover" or "switch:<running app>". */
    internal fun launch(address: String, app: Int, mode: String, requested: VideoProfile, automaticCodec: Boolean,
        hdrOutput: Boolean) = runLaunch {
        require(select(address.trim()).getBoolean("paired")) { "Хост требует повторного сопряжения" }
        require(loadApps().any { it.id == app }) { "Приложение больше не доступно" }
        val switchFrom = mode.removePrefix("switch:").toIntOrNull()?.takeIf { mode.startsWith("switch:") }
        val running = current.currentApp
        if (running != 0 && running != app) {
            require(running == switchFrom) { "На компьютере уже идёт другое приложение. Подтвердите переключение в лаунчере." }
        }
        val takeover = mode == "takeover"
        begin(Last(current.address, app, resolveVideo(requested, automaticCodec, hdrOutput)), running == app || takeover,
            switchFrom, takeover)
    }
    private fun resolveVideo(requested: VideoProfile, automaticCodec: Boolean, hdrOutput: Boolean): VideoProfile {
        require(!requested.hdr || hdrOutput) { "Этот дисплей не поддерживает HDR10" }
        if (requested.audioChannels > 2) {
            require(requested.audioChannels <= current.maxAudioChannels) { "Хост не поддерживает выбранное количество аудиоканалов" }
            require(supportsAudioChannels(requested.audioChannels)) { "На устройстве недоступен выбранный многоканальный вывод" }
        }
        val candidates = (listOf(requested.codec) + if (automaticCodec) VideoCodec.entries else emptyList()).distinct()
        fun decodersFor(profile: VideoProfile) = candidates.mapNotNull { codec ->
            hardwareDecoder(profile.copy(codec = codec, hevc = codec == VideoCodec.HEVC))?.let { codec to it }
        }.toMap()
        var wanted = requested
        var decoders = decodersFor(wanted)
        // A 4K TV at 120 Hz makes "as the display" ask for 4K120, which TV decoders rarely
        // handle: step down to the best mode one of them can decode instead of not starting.
        var downgraded = false
        if (decoders.isEmpty() && television) {
            sequenceOf(
                requested.copy(width = minOf(requested.width, 3840), height = minOf(requested.height, 2160), fps = minOf(requested.fps, 60)),
                requested.copy(width = minOf(requested.width, 2560), height = minOf(requested.height, 1440), fps = requested.fps),
                requested.copy(width = minOf(requested.width, 2560), height = minOf(requested.height, 1440), fps = minOf(requested.fps, 60)),
                requested.copy(width = minOf(requested.width, 1920), height = minOf(requested.height, 1080), fps = minOf(requested.fps, 60)),
            ).filter { it != requested }.firstOrNull { decodersFor(it).isNotEmpty() }?.let { fallback ->
                Log.i(SESSION_LOG_TAG, "No decoder for ${requested.width}x${requested.height}@${requested.fps}; " +
                    "using ${fallback.width}x${fallback.height}@${fallback.fps}")
                wanted = fallback
                decoders = decodersFor(fallback)
                downgraded = true
            }
        }
        require(decoders.isNotEmpty()) {
            val alternatives = if (television) supportedUhdAlternatives(requested) { alternative ->
                candidates.any { hardwareDecoder(alternative.copy(codec = it, hevc = it == VideoCodec.HEVC)) != null }
            } else emptyList()
            val problem = "Аппаратный декодер не поддерживает выбранный кодек, разрешение и частоту кадров"
            val choices = alternatives.joinToString(" или ")
            if (alternatives.isEmpty()) problem else "$problem. Попробуйте $choices."
        }
        val result = JSONObject(command("select_video", "profile" to wanted.json(),
            "decodable" to JSONArray(decoders.keys.map { it.name.lowercase(Locale.ROOT) })))
        require(!result.isNull("codec")) { "Хост не поддерживает выбранный кодек или цветовой режим" }
        val codec = VideoCodec.valueOf(result.getString("codec").uppercase(Locale.ROOT))
        val selected = wanted.copy(codec = codec, hevc = codec == VideoCodec.HEVC)
        val decoder = requireNotNull(decoders[codec]) { "Не найден декодер для согласованного кодека" }
        val capabilities = decoder.getCapabilitiesForType(codec.mime)
        val rates = try {
            capabilities.videoCapabilities?.getSupportedFrameRatesFor(selected.width, selected.height)
        } catch (e: IllegalArgumentException) {
            Log.w(SESSION_LOG_TAG, "Decoder did not report rates for the requested resolution", e)
            null
        }
        val lowLatency = capabilities.isFeatureSupported(android.media.MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
        Log.i(SESSION_LOG_TAG, "Decoder ${decoder.name}: ${codec.name} ${selected.width}x${selected.height}@${selected.fps}, " +
            "supportedRates=$rates, hdr=${selected.hdr}, lowLatency=$lowLatency")
        val notice = when {
            downgraded -> "Декодер не тянет ${requested.width}×${requested.height} при ${requested.fps} Гц: поток ${selected.width}×${selected.height} при ${selected.fps} Гц"
            selected.codec != requested.codec -> "Выбран ${selected.codec.name}: режим ${requested.codec.name} недоступен"
            else -> ""
        }
        change { copy(effectiveNotice = notice) }
        return selected
    }
    private fun connect(session: Last, resume: Boolean, replace: Int? = null, takeover: Boolean = false): Last {
        Log.i(SESSION_LOG_TAG, "Connecting stream: app=${session.app}, resume=$resume, takeover=$takeover")
        val fields = mutableListOf<Pair<String, Any>>("app" to session.app, "resume" to resume, "profile" to session.profile.json())
        if (replace != null) fields.add("replace" to replace)
        if (takeover) fields.add("takeover" to true)
        val result = command("start", *fields.toTypedArray())
        try {
            Native.setStreamWake(wake)
            val media = result.takeUnless { it == "null" }?.let(::JSONObject)
            val profile = session.profile.withNegotiatedAudio(media)
            val negotiated = media?.optInt("extensions") ?: 0
            change { copy(nativePen = media?.optBoolean("native_pen") == true,
                microphoneAvailable = negotiated and RUSTYSHINE_MICROPHONE != 0,
                offersSleep = media?.optBoolean("offers_sleep") == true) }
            Log.i(SESSION_LOG_TAG, "Stream connected: audioChannels=${profile.audioChannels}")
            return session.copy(profile = profile)
        } catch (e: Exception) {
            try { command("disconnect") } catch (closeError: Exception) { e.addSuppressed(closeError) }
            throw e
        }
    }
    private fun begin(session: Last, resume: Boolean, replace: Int? = null, takeover: Boolean = false) {
        check(active == null) { "Сначала отключитесь от текущего сеанса" }
        check(foreground) { "Чтобы начать сеанс, вернитесь в Rustylight" }
        require(hardwareDecoder(session.profile) != null) { "Аппаратный декодер не поддерживает выбранный профиль" }
        inputs.close()
        launchWithSnapshot({
            synchronized(mediaLock) {
                totalReceived = 0; totalRendered = 0; totalSubmitted = 0; totalDrops = 0; reconnects = 0
                totalWaited = 0; totalKeyframes = 0; totalSkipped = 0
                runStart = SystemClock.elapsedRealtime(); lastLog = runStart
            }
            reporter.start(settings.sessionReports, session.profile, if (settings.sessionReports) hostId(session.address) else null)
            reportedScreen = null
            try {
                active = connect(session, resume, replace, takeover)
            } catch (e: Exception) {
                finishReport(SessionReport.Event.ERROR)
                throw e
            }
            connected = true; recovery.reset(); moved = false
            reporter.event(SessionReport.Event.STREAM_STARTED)
            val epoch = inputs.open()
            change { copy(streaming = true, phase = SessionPhase.STREAMING, last = active, inputEpoch = epoch, status = "", error = "", currentApp = session.app,
                fps = 0.0, drops = 0, audioDrops = 0, rttMs = null, jitterMs = null, videoQueueDrops = 0, videoQueueMs = null) }
            wake.run()
        }, ::persist)
    }
    private fun runTick() {
        try { tick() }
        catch (e: Exception) {
            when {
                moved -> finishMoved()
                e is HostRejected -> disconnectAndFinish(e.localizedMessage ?: "Хост отклонил сеанс")
                !connected || e is StreamInterrupted -> interrupted(e.message ?: "Соединение прервано")
                else -> {
                    Log.e(SESSION_LOG_TAG, "Stream output failed", e)
                    disconnectAndFinish(outputError(e))
                }
            }
        }
        finally { scheduleHousekeeping() }
    }

    /** Network, input, microphone and codec callbacks wake the drain. This only handles timers. */
    private fun scheduleHousekeeping() {
        if (active == null || !foreground || worker.isShutdown) {
            housekeeping?.cancel(false)
            housekeeping = null
        } else if (housekeeping == null) {
            try {
                housekeeping = worker.schedule({
                    housekeeping = null
                    wake.run()
                }, if (connected) 250L else 150L, TimeUnit.MILLISECONDS)
            } catch (error: RejectedExecutionException) {
                if (!worker.isShutdown) throw error
            }
        }
    }
    private fun tick() {
        val session = active ?: return
        if (!foreground) return
        val now = SystemClock.elapsedRealtime()
        if (!connected) {
            if (recovery.expired(now)) {
                finishLocal("Срок восстановления истёк. Выберите приложение для нового запуска.")
                return
            }
            if (recovery.canRetry(now)) {
                active = connect(session, true)
                connected = true; recovery.reset(); reconnects++
                reporter.event(SessionReport.Event.RESUMED)
                val epoch = inputs.open()
                change { copy(inputEpoch = epoch, status = "", error = "") }
            }
            return
        }
        sendInput()
        pumpMicrophone()
        val shown = screen
        if (reporter.active && shown != null && shown != reportedScreen) {
            reportedScreen = shown
            reporter.display(shown)
        }
        var reportSample: SessionReport.Sample? = null
        var reportDecoder: SessionReport.Decoder? = null
        synchronized(mediaLock) {
            val surface = display?.takeIf { it.isValid } ?: return
            val mediaEpoch = current.inputEpoch
            val player = media ?: MediaPipeline(surface, session.profile, getApplication<Application>(),
                onRumble = { slot, low, high -> main.post {
                    if (ui.inputEpoch == mediaEpoch) rumbleInput?.invoke(slot, low, high)
                } },
                onTriggerRumble = { slot, left, right -> main.post {
                    if (ui.inputEpoch == mediaEpoch) triggerRumbleInput?.invoke(slot, left, right)
                } },
                onClipboard = { text -> clipboardShared = text; main.post { hostClipboard?.invoke(text) } },
                onDisplays = { json -> val list = parseDisplays(json); change { copy(displays = list) } },
                onSessionMoved = { moved = true },
                wake = wake,
            ) { command("idr") }.also {
                media = it; lastDisplayTick = now; lastRendered = 0; lastSubmitted = 0; reportedDecoder = -1
                if (Build.VERSION.SDK_INT >= 31 && television && settings.switchTvDisplayMode) {
                    surface.setFrameRate(session.profile.fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                        Surface.CHANGE_FRAME_RATE_ALWAYS)
                } else if (Build.VERSION.SDK_INT >= 30 && (if (television) settings.switchTvDisplayMode else session.profile.matchDisplayRefresh)) {
                    surface.setFrameRate(session.profile.fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
                }
                command("idr")
            }
            val until = System.nanoTime() + 4_000_000
            while (!moved && player.pollNetwork()) {
                if (System.nanoTime() >= until) { wake.run(); break }
            }
            if (moved) return@synchronized
            player.drain()
            if (now - lastDisplayTick >= 1000) {
                val rendered = player.rendered
                val submitted = player.submitted
                val frames = if (player.renderedAvailable) rendered - lastRendered else submitted - lastSubmitted
                val fps = frames * 1000.0 / (now - lastDisplayTick)
                lastRendered = rendered; lastSubmitted = submitted; lastDisplayTick = now
                val rawStats = command("stats")
                val stats = if (rawStats == "null") null else JSONObject(rawStats)
                fun milliseconds(key: String): Double? = stats?.takeUnless { it.isNull(key) }?.getLong(key)?.div(1000.0)
                val videoDequeued = stats?.optLong("video_dequeued") ?: 0
                val latencyMs = milliseconds("latency_last_us")
                val hostBitrateMbps = stats?.takeUnless { it.isNull("host_bitrate_kbps") }?.getLong("host_bitrate_kbps")?.div(1000.0)
                val controlRtt = milliseconds("control_rtt_us")
                val controlJitter = milliseconds("control_jitter_us")
                val queueDrops = stats?.optLong("video_queue_drops")
                if (reporter.active) {
                    val changes = player.decoderChanges
                    if (changes != reportedDecoder) {
                        reportedDecoder = changes
                        reportDecoder = player.decoderState()
                    }
                    reportSample = reportSample(now).copy(controlRttMs = controlRtt, controlJitterMs = controlJitter,
                        videoQueueDrops = queueDrops, latencyMs = latencyMs, hostBitrateMbps = hostBitrateMbps,
                        videoQueueMs = if (videoDequeued == 0L) null else milliseconds("video_queue_total_us")?.div(videoDequeued),
                        audioDrops = player.audioDrops + (stats?.optLong("audio_queue_drops") ?: 0))
                }
                change { copy(fps = fps, drops = player.decodeDrops, rttMs = controlRtt,
                    latencyMs = latencyMs, hostBitrateMbps = hostBitrateMbps,
                    jitterMs = controlJitter, videoQueueDrops = queueDrops ?: 0,
                    videoQueueMs = if (videoDequeued == 0L) null else milliseconds("video_queue_total_us")?.div(videoDequeued),
                    audioDrops = player.audioDrops + (stats?.optLong("audio_queue_drops") ?: 0)) }
            }
            if (now - lastLog >= 5000) logStats()
        }
        reportDecoder?.let(reporter::decoder)
        reportSample?.let(reporter::sample)
        if (moved) finishMoved()
    }

    /** The saved computer at this address, for the folder its session reports wait in. */
    private fun hostId(address: String): String? = try {
        (JSONTokener(command("host_id", "address" to address)).nextValue() as? String)?.takeIf { it.isNotBlank() }
    } catch (e: Exception) {
        Log.w(SESSION_LOG_TAG, "Could not name the computer for the session report", e)
        null
    }

    private fun finishReport(event: SessionReport.Event) =
        reporter.finish(event) { synchronized(mediaLock) { reportSample(SystemClock.elapsedRealtime()) } }

    /** Read only under mediaLock, since Surface callbacks may release the current pipeline. */
    private fun reportSample(now: Long) = SessionReport.Sample(
        reporter.elapsed(now),
        totalReceived + (media?.received ?: 0L),
        totalRendered + (media?.rendered ?: 0L),
        totalDrops + (media?.decodeDrops ?: 0L),
        reconnects.toLong(),
        submitted = totalSubmitted + (media?.submitted ?: 0L),
        inputWaits = totalWaited + (media?.waited ?: 0L),
        keyframeRequests = totalKeyframes + (media?.keyframeRequests ?: 0L),
        skippedFrames = totalSkipped + (media?.skipped ?: 0L),
    )

    private fun logStats() = synchronized(mediaLock) {
        val now = SystemClock.elapsedRealtime()
        lastLog = now
        val elapsed = ((now - runStart) / 1000.0).coerceAtLeast(0.001)
        val received = totalReceived + (media?.received ?: 0L)
        val rendered = totalRendered + (media?.rendered ?: 0L)
        val submitted = totalSubmitted + (media?.submitted ?: 0L)
        val dropped = totalDrops + (media?.decodeDrops ?: 0L)
        val waited = totalWaited + (media?.waited ?: 0L)
        val keyframes = totalKeyframes + (media?.keyframeRequests ?: 0L)
        val skipped = totalSkipped + (media?.skipped ?: 0L)
        // Denominator is wall time since start, including any reconnect or background interval.
        Log.i("RustylightStats", String.format(Locale.ROOT,
            "elapsed_s=%.3f video_received_fps=%.3f video_rendered_callback_fps=%.3f video_submitted_fps=%.3f decoder_drops=%d reconnects=%d input_waits=%d keyframe_requests=%d skipped_frames=%d",
            elapsed, received / elapsed, rendered / elapsed, submitted / elapsed, dropped, reconnects, waited, keyframes, skipped))
        Unit
    }
    private fun releaseMedia() = synchronized(mediaLock) {
        val player = media ?: return@synchronized
        media = null
        totalReceived += player.received; totalRendered += player.rendered; totalSubmitted += player.submitted
        totalDrops += player.decodeDrops
        totalWaited += player.waited; totalKeyframes += player.keyframeRequests; totalSkipped += player.skipped
        player.close()
    }
    private fun interrupted(message: String) {
        if (active == null) return
        stopMicrophone()
        inputs.close()
        if (connected) {
            reporter.event(SessionReport.Event.RECONNECTING)
            try {
                command("disconnect")
                connected = false
                releaseMedia()
            } catch (e: Exception) {
                Log.w(SESSION_LOG_TAG, "Disconnect failed during recovery", e)
                finishLocal(message)
                return
            }
        }
        val now = SystemClock.elapsedRealtime()
        recovery.failed(now)
        change { copy(inputEpoch = 0, nativePen = false, microphoneAvailable = false,
            status = "Восстанавливаем сеанс…", error = message) }
    }
    private fun finishMoved() {
        moved = false
        disconnectAndFinish("Сеанс продолжен на другом устройстве")
    }
    private fun disconnectAndFinish(error: String) {
        try {
            if (connected) command("disconnect")
        } catch (e: Exception) {
            Log.w(SESSION_LOG_TAG, "Disconnect failed while ending the session", e)
        } finally {
            finishLocal(error)
        }
    }
    private fun outputError(cause: Exception): String {
        val reason = cause.localizedMessage ?: "декодер недоступен"
        return "Ошибка вывода потока: $reason"
    }

    private fun finishLocal(error: String = "") {
        inputs.close()
        stopMicrophone()
        val wasActive = active != null
        active = null; connected = false; recovery.reset()
        var reason = error
        try {
            finishReport(if (reason.isBlank()) SessionReport.Event.STOPPED else SessionReport.Event.ERROR)
            if (wasActive) logStats()
            releaseMedia()
        } catch (e: Exception) {
            Log.w(SESSION_LOG_TAG, "Could not release session media", e)
            if (reason.isBlank()) reason = outputError(e)
        }
        if (reason.isBlank()) Log.i(SESSION_LOG_TAG, "Session ended")
        else Log.w(SESSION_LOG_TAG, "Session ended: $reason")
        change { endSession(reason) }
    }
    internal fun leave(end: Boolean) = close {
        if (end) {
            // Cancel only the game this session started: another device may have switched it.
            val expected = requireNotNull(active) { "Сеанс уже завершён" }.app
            commandOrDisconnect("cancel", "expected" to expected)
            change { copy(currentApp = 0) }
        } else command("disconnect")
    }
    /** Leaves and puts the computer to sleep. The host ends the session; the game stays open. */
    internal fun sleep() = close {
        commandOrDisconnect("sleep")
        change { copy(currentApp = 0) }
    }
    /** A refused request still closes the stream. */
    private fun commandOrDisconnect(op: String, vararg fields: Pair<String, Any>) {
        try { command(op, *fields) }
        catch (e: Exception) {
            try { command("disconnect") } catch (closeError: Exception) { e.addSuppressed(closeError) }
            throw e
        }
    }
    private fun close(ask: () -> Unit) {
        runAction {
            inputs.close()
            stopMicrophone()
            var error = ""
            try {
                launchWithSnapshot(ask, ::persist)
            } catch (e: Exception) {
                Log.w(SESSION_LOG_TAG, "Could not close the session", e)
                error = e.localizedMessage ?: "Не удалось закрыть сеанс"
            } finally {
                finishLocal(error)
            }
        }
    }
    internal fun focusLost(epoch: Long? = null) { inputs.reset(epoch); sendInput() }

    // Rustyshine extensions. The host ignores what it did not enable.
    @Volatile private var moved = false
    @Volatile private var clipboardShared: String? = null
    /** Receives text copied on the host; set by the activity while it is visible. */
    @Volatile internal var hostClipboard: ((String) -> Unit)? = null
    internal fun offerClipboard(text: String) = work {
        if (!connected || text.isEmpty() || text == clipboardShared ||
            text.toByteArray(Charsets.UTF_8).size > 256 * 1024 ||
            (active?.profile?.extensions ?: 0) and 0x02 == 0) return@work
        try { command("clipboard", "text" to text); clipboardShared = text } catch (_: Exception) { /* Not enabled by the host. */ }
    }
    internal fun selectDisplay(id: Int) = work { if (connected) command("select_display", "id" to id) }
    internal fun setMicrophone(epoch: Long, enabled: Boolean) {
        val generation = microphoneGeneration.get()
        work {
            if (!connected || !microphoneVisible || observing || !current.microphoneAvailable ||
                current.inputEpoch != epoch || epoch == 0L || generation != microphoneGeneration.get()) return@work
            if (!enabled) {
                stopMicrophone()
                return@work
            }
            if (microphone != null || getApplication<Application>().checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)
                != PackageManager.PERMISSION_GRANTED) return@work
            try {
                microphone = MicrophoneCapture.open(onUpdate = wake::run) {
                    microphoneVisible && !observing && generation == microphoneGeneration.get()
                }
                change { copy(microphoneActive = true, microphoneError = "") }
            } catch (e: Exception) {
                failMicrophone(e)
            }
        }
    }

    private fun stopMicrophone() {
        val capture = microphone ?: return
        microphone = null
        capture.close()
        change { copy(microphoneActive = false) }
    }

    private fun failMicrophone(error: Exception) {
        stopMicrophone()
        Log.w("Rustylight", "Microphone stopped", error)
        change { copy(microphoneError = "Не удалось передать звук с микрофона") }
    }

    private fun pumpMicrophone() {
        val capture = microphone ?: return
        if (!microphoneVisible || observing) {
            stopMicrophone()
            return
        }
        try {
            capture.failure?.let { throw it }
            capture.takeFrame()?.let(Native::sendMicrophone)
        } catch (e: Exception) {
            failMicrophone(e)
        }
    }

    internal fun observerMode(enabled: Boolean) {
        observing = enabled
        inputs.blockInput(enabled)
        sendInput()
        wake.run()
        if (enabled) {
            microphoneGeneration.incrementAndGet()
            work { stopMicrophone() }
        }
    }
    internal fun visibility(visible: Boolean) {
        microphoneVisible = visible
        if (!visible) microphoneGeneration.incrementAndGet()
        // onStop can arrive while the worker is blocked in a connection attempt. The worker is
        // serial, so the phase is read once that attempt is over: a player hidden while
        // connecting still suspends after the stream comes up.
        work {
            pendingSuspension?.cancel(false)
            pendingSuspension = null
            // The microphone stops at once; the stream gets a short grace period.
            if (!visible) stopMicrophone()
            val delay = if (visible) null else current.phase.backgroundDelayMillis()
            if (visible) {
                foreground = true
            } else if (delay != null) {
                pendingSuspension = worker.schedule({
                    pendingSuspension = null
                    if (current.phase == SessionPhase.STREAMING) {
                        foreground = false
                        inputs.close()
                        try {
                            if (connected) interrupted("Приложение в фоне")
                        } catch (e: Exception) {
                            report(e)
                        }
                        wake.run()
                    }
                }, delay, TimeUnit.MILLISECONDS)
            } else {
                foreground = false
            }
            wake.run()
        }
    }
    internal fun attach(surface: Surface) {
        synchronized(mediaLock) {
            if (surface !== display) {
                releaseMedia()
                display = surface
            }
        }
        wake.run()
    }
    internal fun detach(surface: Surface) = synchronized(mediaLock) {
        if (surface === display) { display = null; releaseMedia() }
    }
    internal fun input(epoch: Long, input: StreamInput) { inputs.offer(epoch, input); sendInput() }
    /** Sends what the mailbox holds, on the calling thread. Native input works from any thread. */
    private fun sendInput() = synchronized(sending) {
        while (true) {
            val pending = inputs.next() ?: break
            if (!inputs.accepts(pending.epoch)) break
            try { Native.sendInput(pending.input) }
            catch (e: Exception) {
                inputs.reset()
                // The screen state belongs to the executor.
                try { worker.execute { report(e) } } catch (_: RejectedExecutionException) {}
                break
            }
        }
    }
    override fun onCleared() {
        microphoneVisible = false
        microphoneGeneration.incrementAndGet()
        worker.execute {
            active = null
            housekeeping?.cancel(false)
            try {
                stopMicrophone()
                finishReport(SessionReport.Event.STOPPED)
                releaseMedia()
            } finally {
                Native.close()
            }
        }
        worker.shutdown()
    }
}
