package dev.rustylight.client

import android.app.PictureInPictureParams
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.net.wifi.WifiManager
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.Rational
import android.view.Display
import android.view.InputDevice
import android.view.KeyEvent
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import dev.rustylight.client.ui.RustyTheme
import dev.rustylight.client.ui.focusRing
import org.json.JSONException
import org.json.JSONObject

/**
 * One streaming session. Started by the Slint launcher ([LauncherBridge.startSession]) or by a
 * home screen / Android TV shortcut; finishes when the session ends and reports the outcome
 * back to the launcher, which waits for it like the desktop launcher waits for `--viewer`.
 */
class PlayerActivity : ComponentActivity() {
    companion object {
        const val ADDRESS = "dev.rustylight.client.ADDRESS"
        const val APP = "dev.rustylight.client.APP"
        const val MODE = "dev.rustylight.client.MODE"
        const val OVERRIDES = "dev.rustylight.client.OVERRIDES"
        const val RESULT_ID = "dev.rustylight.client.RESULT_ID"
        private const val SAVED_REQUEST = "session_request"

        /** A player with a session is alive; the launcher returns to it when it is resumed. */
        @Volatile var live = false
            private set
        @Volatile var pictureInPicture = false
            private set
    }

    private val model: SessionModel by viewModels()
    private val tv by lazy { packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK) }
    private val pipAvailable by lazy { packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE) }
    private var pip by mutableStateOf(false)
    private var playerVisible by mutableStateOf(false)
    private var windowFocused by mutableStateOf(false)
    private var keyboardCaptured = false
    private var playerMenu by mutableStateOf(false)
    private var showTerminalError by mutableStateOf(false)
    private var request by mutableStateOf<StreamRequest?>(null)
    private var sessionRequest: StreamRequest? = null
    private var presetOverrides: JSONObject? = null
    private var terminalError: String? = null
    private var tvStatsOverride by mutableStateOf<Boolean?>(null)
    private var previousDisplayMode: Int? = null
    /** The mode this player asked the system for, for the session report. */
    private var requestedMode: TvDisplayMode? = null
    private val screenListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            if (displayId == window.decorView.display?.displayId) publishScreen()
        }
    }
    private val remoteHandler = Handler(Looper.getMainLooper())
    private var statsKey = KeyEvent.KEYCODE_UNKNOWN
    private var statsKeyHeld = false
    private val showStatsOnHold = Runnable {
        if (statsKey != KeyEvent.KEYCODE_UNKNOWN && !pip && model.ui.streaming) {
            statsKeyHeld = true
            tvStatsOverride = !(tvStatsOverride ?: model.settings.statsOverlay)
        }
    }
    private var reported = false
    private val resultId: Long get() = intent.getLongExtra(RESULT_ID, 0)
    private var microphonePermissionEpoch: Long? = null
    private val microphonePermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val epoch = microphonePermissionEpoch
        microphonePermissionEpoch = null
        if (epoch != null && granted && !pip) model.setMicrophone(epoch, true)
        if (epoch != null && !granted) Toast.makeText(this, tr("Доступ к микрофону не предоставлен"), Toast.LENGTH_SHORT).show()
    }

    private fun toggleMicrophone(epoch: Long) {
        if (pip || !model.ui.microphoneAvailable || microphonePermissionEpoch != null) return
        val enable = !model.ui.microphoneActive
        if (!enable || checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            model.setMicrophone(epoch, enable)
        } else {
            microphonePermissionEpoch = epoch
            microphonePermission.launch(android.Manifest.permission.RECORD_AUDIO)
        }
    }

    // The permission dialog only pauses the activity, so onStart would not see the answer.
    private val localNetwork = registerForActivityResult(ActivityResultContracts.RequestPermission()) {
        model.permissionChanged()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Tr.use(this)
        // A shortcut opens the player without the launcher, which otherwise asks for this.
        if (Build.VERSION.SDK_INT >= 37 && savedInstanceState == null &&
            checkSelfPermission(android.Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
            localNetwork.launch(android.Manifest.permission.ACCESS_LOCAL_NETWORK)
        }
        live = true
        getSystemService(DisplayManager::class.java)?.registerDisplayListener(screenListener, remoteHandler)
        if (Build.VERSION.SDK_INT >= 30) window.setPreferMinimalPostProcessing(true)
        pip = isInPictureInPictureMode
        pictureInPicture = pip
        model.observerMode(pip)
        val clipboard = getSystemService(ClipboardManager::class.java)
        model.hostClipboard = { text -> clipboard?.setPrimaryClip(ClipData.newPlainText("Rustyshine", text)) }
        val restored = StreamRequest.restore(savedInstanceState?.getStringArrayList(SAVED_REQUEST))
        if (restored == null) readRequest(intent) else rememberRequest(restored)
        setContent {
            RustyTheme {
                val screen = model.ui
                val display = LocalView.current.display
                val configuration = LocalConfiguration.current
                val density = LocalDensity.current.density
                // An app with its own preset streams with those settings over the saved ones.
                val settings = presetOverrides?.let { model.settings.merge(it) } ?: model.settings
                val suggested = settings.suggestedProfile(display, (configuration.screenWidthDp * density).toInt(),
                    (configuration.screenHeightDp * density).toInt(), tv)
                val automaticCodec = settings.codec == AndroidCodec.AUTO
                LaunchedEffect(playerVisible, screen.initialized, screen.busy, screen.phase, request) {
                    val pending = request
                    if (screen.phase != SessionPhase.IDLE) {
                        // A retained ViewModel already owns this request.
                        request = null
                    } else if (playerVisible && screen.initialized && !screen.busy && pending != null) {
                        val preferred = if (tv && settings.switchTvDisplayMode) preferDisplayMode(display, suggested) else null
                        requestedMode = preferred
                        publishScreen()
                        val hdrOutput = preferred?.hdr10 ?: supportsHdr10(display)
                        val accepted = when (pending) {
                            is StreamRequest.Direct -> model.launch(pending.address, pending.app, pending.mode, suggested,
                                automaticCodec, hdrOutput)
                            is StreamRequest.Shortcut -> model.openShortcut(pending.token, suggested, automaticCodec, hdrOutput)
                        }
                        // Another action took the worker first: retry once it clears busy again.
                        if (accepted) request = null
                    }
                }
                LaunchedEffect(screen.streaming) {
                    if (screen.streaming) {
                        if (tv && AndroidSettingsStore(this@PlayerActivity).markFirstTvStats()) tvStatsOverride = true
                    } else playerMenu = false
                    lowLatencyWifi(screen.streaming)
                    if (screen.streaming && settings.quietWifiDirect) quietWifiDirect()
                }
                LaunchedEffect(screen.phase) {
                    if (screen.phase == SessionPhase.ENDED) {
                        finishSession(screen.sessionResult())
                    }
                }
                SideEffect {
                    if (Build.VERSION.SDK_INT >= 36 && Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1) {
                        val enabled = screen.streaming && !pip && !playerMenu && windowFocused
                        if (keyboardCaptured != enabled) {
                            window.attributes = window.attributes.apply { setKeyboardCaptureEnabled(enabled) }
                            keyboardCaptured = enabled
                        }
                    }
                    val mode = if (screen.streaming && screen.last?.profile?.ignoreDisplayCutout == true)
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                    else WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT
                    if (window.attributes.layoutInDisplayCutoutMode != mode) {
                        window.attributes = window.attributes.apply { layoutInDisplayCutoutMode = mode }
                    }
                }
                // Black is not a theme colour, so the content colour has to be explicit.
                Surface(Modifier.fillMaxSize(), color = Color.Black, contentColor = Color.White) {
                    if (screen.streaming) {
                        Player(model, screen, tv, pip, playerMenu, tvStatsOverride ?: model.settings.statsOverlay,
                            { playerMenu = it }, if (pipAvailable) ::enterObserverMode else null, ::toggleMicrophone)
                    } else {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Text(tr(terminalError ?: screen.error.ifBlank { screen.status.ifBlank { "Подключаемся к компьютеру…" } }))
                                if (showTerminalError) {
                                    val closeFocus = remember { FocusRequester() }
                                    Button(onClick = { finish() }, modifier = Modifier.focusRequester(closeFocus)) { Text(tr("Закрыть")) }
                                    LaunchedEffect(closeFocus) { closeFocus.requestFocus() }
                                } else {
                                    CircularProgressIndicator()
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private fun finishSession(error: String?) {
        live = false
        if (!reported) {
            reported = true
            val delivered = resultId != 0L && Native.sessionFinished(resultId, error)
            if (!delivered && error != null && !isFinishing) {
                terminalError = error
                showTerminalError = true
                return
            }
        }
        if (!isFinishing) finish()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        sessionRequest?.let { outState.putStringArrayList(SAVED_REQUEST, it.savedState()) }
    }

    private fun preferDisplayMode(display: Display?, profile: VideoProfile): TvDisplayMode? {
        val mode = chooseTvDisplayMode(display?.supportedModes?.map { it.tvMode() }.orEmpty(),
            profile.width, profile.height, profile.fps, profile.hdr) ?: return null
        val attributes = window.attributes
        if (attributes.preferredDisplayModeId == mode.id) return mode
        if (previousDisplayMode == null) previousDisplayMode = attributes.preferredDisplayModeId
        attributes.preferredDisplayModeId = mode.id
        window.attributes = attributes
        Log.i("Rustylight", "Requested TV mode ${mode.width}x${mode.height}@${mode.refresh} Hz")
        return mode
    }

    /**
     * Tell the session the mode the screen is in. Its report keeps it next to the mode asked
     * for: a television that stays in another mode, or switches late, shows up there.
     */
    private fun publishScreen() {
        val mode = window.decorView.display?.mode ?: return
        model.screen = SessionReport.Screen(
            SessionReport.Mode(mode.physicalWidth, mode.physicalHeight, mode.refreshRate),
            requestedMode?.let { SessionReport.Mode(it.width, it.height, it.refresh) })
    }

    private var wifiLock: WifiManager.WifiLock? = null

    /** Wi-Fi power saving delays packets by tens of milliseconds; hold it off while streaming. */
    private fun lowLatencyWifi(enabled: Boolean) {
        if (enabled && wifiLock == null) {
            wifiLock = try {
                applicationContext.getSystemService(WifiManager::class.java)
                    ?.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Rustylight stream")
                    ?.apply { setReferenceCounted(false); acquire() }
            } catch (e: RuntimeException) {
                Log.w(SESSION_LOG_TAG, "Low-latency Wi-Fi is unavailable", e)
                null
            }
        } else if (!enabled) {
            wifiLock?.takeIf { it.isHeld }?.release()
            wifiLock = null
        }
    }

    private var wifiDirect: WifiP2pManager.Channel? = null

    /**
     * A device that waits for a Wi-Fi Direct peer, as a television does for screen mirroring,
     * leaves the channel of its network for a tenth of a second about once a second to listen.
     * The stream stands for that long, and the frames of the pause arrive together. The
     * listening is stopped when the stream starts. It is the system's, not this app's: the
     * device starts it again by itself, a television when it next wakes. That may happen with
     * the player still open, so every start of the stream asks again.
     */
    private fun quietWifiDirect() {
        if (Build.VERSION.SDK_INT < 33) return
        try {
            val manager = applicationContext.getSystemService(WifiP2pManager::class.java) ?: return
            val channel = wifiDirect ?: manager.initialize(applicationContext, mainLooper, null) ?: return
            wifiDirect = channel
            // A device without Wi-Fi Direct in use answers nothing: this line says it was asked.
            Log.i(SESSION_LOG_TAG, "Wi-Fi Direct listening: the system is asked to stop it for the stream")
            manager.stopListening(channel, object : WifiP2pManager.ActionListener {
                override fun onSuccess() { Log.i(SESSION_LOG_TAG, "Wi-Fi Direct listening stopped for the stream") }
                override fun onFailure(reason: Int) {
                    Log.w(SESSION_LOG_TAG, "Wi-Fi Direct listening was not stopped (reason $reason)")
                }
            })
        } catch (e: RuntimeException) {
            Log.w(SESSION_LOG_TAG, "Wi-Fi Direct is unavailable", e)
        }
    }

    override fun onDestroy() {
        getSystemService(DisplayManager::class.java)?.unregisterDisplayListener(screenListener)
        lowLatencyWifi(false)
        wifiDirect?.close()
        wifiDirect = null
        clearStatsKey()
        previousDisplayMode?.let { mode ->
            window.attributes = window.attributes.apply { preferredDisplayModeId = mode }
        }
        model.hostClipboard = null
        // A session closed by the system still releases the waiting launcher.
        if (isFinishing && !reported && resultId != 0L) {
            reported = true
            Native.sessionFinished(resultId, null)
        }
        if (isFinishing) {
            live = false
            pictureInPicture = false
        }
        super.onDestroy()
    }
    override fun onStart() {
        super.onStart()
        model.permissionChanged()
        model.visibility(true)
        playerVisible = true
    }
    override fun onStop() {
        playerVisible = false
        model.visibility(false)
        super.onStop()
    }
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        windowFocused = hasFocus
        if (!hasFocus) {
            clearStatsKey()
            model.focusLost()
        }
        // Android lets a focused app read the clipboard: offer what was copied meanwhile.
        if (hasFocus && model.ui.streaming) {
            val clip = getSystemService(ClipboardManager::class.java)?.primaryClip
            // Password managers mark what they copy as sensitive (Android 13+): it stays here.
            val sensitive = clip?.description?.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true
            val text = clip?.takeIf { !sensitive && it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()
            if (text != null) model.offerClipboard(text)
        }
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (sessionRequest == null && !reported) {
            setIntent(intent)
            readRequest(intent)
        } else {
            val nextResult = intent.getLongExtra(RESULT_ID, 0)
            if (nextResult != 0L && nextResult != resultId) {
                Native.sessionFinished(nextResult, "Сначала отключитесь от текущего сеанса")
            }
        }
    }
    private fun readRequest(intent: Intent) {
        rememberRequest(when {
            intent.action == Intent.ACTION_VIEW -> launcherToken(intent.dataString)?.let { StreamRequest.Shortcut(it) }
            intent.hasExtra(ADDRESS) -> StreamRequest.Direct(intent.getStringExtra(ADDRESS).orEmpty(), intent.getIntExtra(APP, 0),
                intent.getStringExtra(MODE) ?: "launch", intent.getStringExtra(OVERRIDES) ?: "{}")
            else -> null
        })
    }
    private fun rememberRequest(next: StreamRequest?) {
        sessionRequest = next
        presetOverrides = try {
            (next as? StreamRequest.Direct)?.let { JSONObject(it.overrides) }
        } catch (_: JSONException) {
            finishSession("Не удалось прочитать настройки профиля трансляции")
            return
        }
        request = next
        if (next == null) finishSession(null)
    }
    private fun enterObserverMode() {
        val profile = model.ui.last?.profile ?: return
        val ratio = (profile.width.toDouble() / profile.height).coerceIn(1.0 / 2.38, 2.38)
        val parameters = PictureInPictureParams.Builder().setAspectRatio(Rational((ratio * 1000).toInt(), 1000)).build()
        model.observerMode(true)
        val entered = try { enterPictureInPictureMode(parameters) }
        catch (e: IllegalStateException) { android.util.Log.w("Rustylight", "Picture-in-picture unavailable", e); false }
        if (!entered) {
            model.observerMode(false)
            Toast.makeText(this, tr("Режим «картинка в картинке» недоступен"), Toast.LENGTH_LONG).show()
        }
    }
    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        pip = isInPictureInPictureMode
        pictureInPicture = isInPictureInPictureMode
        model.observerMode(pip)
        if (pip) playerMenu = false
    }
    /** Select and Start held together for a second open the session menu: game controllers have
     *  no MENU or BACK key, and the buttons still reach the game. */
    private val menuChord = mutableSetOf<Int>()
    private val openMenuFromChord = Runnable {
        if (menuChord.size == 2 && model.ui.streaming && !pip) playerMenu = true
    }

    private fun trackMenuChord(event: KeyEvent) {
        if (event.keyCode != KeyEvent.KEYCODE_BUTTON_SELECT && event.keyCode != KeyEvent.KEYCODE_BUTTON_START) return
        when (event.action) {
            KeyEvent.ACTION_DOWN -> if (event.repeatCount == 0 && menuChord.add(event.keyCode) && menuChord.size == 2) {
                remoteHandler.postDelayed(openMenuFromChord, 1000L)
            }
            KeyEvent.ACTION_UP -> {
                menuChord.remove(event.keyCode)
                remoteHandler.removeCallbacks(openMenuFromChord)
            }
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        // A mouse's side buttons arrive as mouse buttons, which go to the host, and again as
        // BACK/FORWARD keys, which must not open the menu or leave the stream.
        if (model.ui.streaming && event.isFromSource(InputDevice.SOURCE_MOUSE) &&
            (event.keyCode == KeyEvent.KEYCODE_BACK || event.keyCode == KeyEvent.KEYCODE_FORWARD)) return true
        trackMenuChord(event)
        if (tv && !pip) {
            val controlsVisible = !model.ui.streaming || playerMenu
            if (model.ui.streaming && (event.keyCode == KeyEvent.KEYCODE_MENU || event.keyCode == KeyEvent.KEYCODE_BACK)) {
                dispatchStatsKey(event)
                return true
            }
            if (controlsVisible && event.keyCode == KeyEvent.KEYCODE_BUTTON_B) {
                if (event.action == KeyEvent.ACTION_UP) onBackPressedDispatcher.onBackPressed()
                return true
            }
            if (controlsVisible && event.keyCode == KeyEvent.KEYCODE_BUTTON_A) {
                return super.dispatchKeyEvent(KeyEvent(event.downTime, event.eventTime, event.action,
                    KeyEvent.KEYCODE_DPAD_CENTER, event.repeatCount, event.metaState, event.deviceId, event.scanCode,
                    event.flags, event.source))
            }
        }
        return super.dispatchKeyEvent(event)
    }

    private fun dispatchStatsKey(event: KeyEvent) {
        when {
            event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0 -> {
                clearStatsKey()
                statsKey = event.keyCode
                remoteHandler.postAtTime(showStatsOnHold, event.downTime + 500L)
            }
            event.action == KeyEvent.ACTION_UP && event.keyCode == statsKey -> {
                val held = statsKeyHeld
                clearStatsKey()
                if (!held && !event.isCanceled) {
                    if (event.keyCode == KeyEvent.KEYCODE_MENU) playerMenu = !playerMenu
                    else onBackPressedDispatcher.onBackPressed()
                }
            }
        }
    }

    private fun clearStatsKey() {
        remoteHandler.removeCallbacks(openMenuFromChord)
        menuChord.clear()
        remoteHandler.removeCallbacks(showStatsOnHold)
        statsKey = KeyEvent.KEYCODE_UNKNOWN
        statsKeyHeld = false
    }
}

@Composable private fun Player(
    model: SessionModel, screen: Screen, tv: Boolean, pip: Boolean, menu: Boolean, showStats: Boolean,
    showMenu: (Boolean) -> Unit, enterPip: (() -> Unit)?,
    toggleMicrophone: (Long) -> Unit,
) {
    var keyboard by remember(screen.inputEpoch) { mutableStateOf(false) }
    var confirmEnd by remember { mutableStateOf(false) }
    var confirmSleep by remember { mutableStateOf(false) }
    var text by remember(screen.inputEpoch) { mutableStateOf("") }
    val menuFocus = remember { FocusRequester() }
    val profile = screen.last?.profile ?: standard
    val settings = model.settings
    var padEditing by remember(screen.inputEpoch) { mutableStateOf(false) }
    var padLayout by remember(settings.padLayout) { mutableStateOf(settings.padLayout) }
    // The menu switches the remote for this session only; the saved choice is the launcher's.
    var remoteCursor by remember(settings.remoteCursor) { mutableStateOf(settings.remoteCursor) }
    val virtualPad = settings.virtualPad && !tv
    BackHandler(enabled = !pip) { if (padEditing) padEditing = false else showMenu(!menu) }
    val viewport = Modifier.fillMaxSize().background(Color.Black).let { if (!profile.ignoreDisplayCutout && !pip) it.safeDrawingPadding() else it }
    BoxWithConstraints(viewport, contentAlignment = Alignment.Center) {
        val ratio = profile.width.toFloat() / profile.height
        val sizing = if (profile.stretch) Modifier.fillMaxSize() else if (maxWidth / maxHeight > ratio) {
            Modifier.fillMaxHeight().aspectRatio(ratio)
        } else Modifier.fillMaxWidth().aspectRatio(ratio)
        AndroidView(factory = { StreamView(it, model).apply {
            layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        } }, modifier = sizing, update = { view ->
            view.showKeyboard = { showMenu(true); keyboard = true }
            view.disconnect = { model.leave(settings.autoEndApp) }
            view.padDeadzone = settings.padDeadzone
            view.swapPadFaceButtons = settings.swapPadFaceButtons
            view.usbXboxOverride = settings.usbXboxOverride
            view.remoteCursor = tv && remoteCursor
            view.remoteScale = profile.height / 1080f
            view.bindInput(screen.inputEpoch, enabled = !menu && !keyboard && !pip && !padEditing, absolute = settings.directPointer,
                controllerLimit = if (virtualPad) VirtualPadSlot else 16, nativePen = screen.nativePen)
        })
        if (virtualPad && !menu && !keyboard && !pip) {
            VirtualGamepad(model, screen.inputEpoch, if (padEditing) padLayout else settings.padLayout,
                settings.padOpacity, settings.padHaptics, padEditing, { padLayout = it }, Modifier.fillMaxSize())
        }
        if (padEditing && !pip) Row(Modifier.align(Alignment.TopEnd).safeDrawingPadding().background(Color.Black)) {
            TextButton(onClick = { padLayout = PadLayout() }) { Text(tr("Сбросить")) }
            TextButton(onClick = { model.saveSettings(settings.copy(padLayout = padLayout)); padEditing = false }) { Text(tr("Готово")) }
        }
        else if (!menu && !pip && !tv) TextButton(onClick = { showMenu(true); model.focusLost(screen.inputEpoch) }, modifier = Modifier.align(Alignment.TopEnd).safeDrawingPadding()) { Text(tr("Сеанс")) }
        if (!pip && (menu || showStats || screen.error.isNotEmpty() || screen.microphoneError.isNotEmpty() ||
                settings.connectionWarnings && screen.status.isNotEmpty())) {
            Card(modifier = Modifier.align(Alignment.TopCenter).safeDrawingPadding().padding(10.dp)) {
                Column(Modifier.padding(12.dp)) {
                    Text(screen.name, style = MaterialTheme.typography.titleMedium)
                    val locale = LocalConfiguration.current.locales[0]
                    Text(Tr.format("{} FPS · {} · декодер: {}", String.format(locale, "%.1f", screen.fps), profile.codec.name, screen.drops))
                    Text(Tr.format("Очередь видео: {} · звук: {}", screen.videoQueueDrops, screen.audioDrops))
                    screen.rttMs?.let { Text(Tr.format("RTT {} мс · джиттер {} мс", String.format(locale, "%.1f", it), String.format(locale, "%.1f", screen.jitterMs ?: 0.0))) }
                    screen.videoQueueMs?.let { Text(Tr.format("Очередь кадров {} мс", String.format(locale, "%.1f", it))) }
                    screen.latencyMs?.let { Text(Tr.format("Ввод → кадр {} мс", String.format(locale, "%.1f", it))) }
                    screen.hostBitrateMbps?.let { Text(Tr.format("Битрейт хоста {} Мбит/с", String.format(locale, "%.1f", it))) }
                    if (screen.effectiveNotice.isNotEmpty()) Text(tr(screen.effectiveNotice))
                    if (screen.status.isNotBlank()) Text(tr(screen.status))
                    if (screen.error.isNotBlank()) Text(tr(screen.error), color = MaterialTheme.colorScheme.error)
                    if (screen.microphoneError.isNotBlank()) Text(tr(screen.microphoneError), color = MaterialTheme.colorScheme.error)
                    if (menu) {
                        Row {
                            TextButton(onClick = { showMenu(false) }, modifier = Modifier.focusRequester(menuFocus).focusRing()) { Text(tr("Продолжить")) }
                            TextButton(onClick = { keyboard = true }, modifier = Modifier.focusRing()) { Text(tr("Клавиатура")) }
                            TextButton(onClick = { model.leave(settings.autoEndApp) }, modifier = Modifier.focusRing()) {
                                Text(tr(if (settings.autoEndApp) "Отключиться и завершить" else "Отключиться"))
                            }
                        }
                        if (screen.microphoneAvailable) {
                            TextButton(onClick = { toggleMicrophone(screen.inputEpoch) }, modifier = Modifier.focusRing()) {
                                Text(tr(if (screen.microphoneActive) "Выключить микрофон" else "Передавать микрофон на компьютер"))
                            }
                        }
                        Row {
                            TextButton(onClick = { confirmEnd = true }, modifier = Modifier.focusRing()) { Text(tr("Завершить игру")) }
                            if (enterPip != null) TextButton(onClick = enterPip, modifier = Modifier.focusRing()) { Text(tr("Картинка в картинке")) }
                            if (tv) TextButton(onClick = { remoteCursor = !remoteCursor }, modifier = Modifier.focusRing()) {
                                Text(tr(if (remoteCursor) "Стрелки пульта: курсор" else "Стрелки пульта: клавиши"))
                            }
                        }
                        // A row of its own: on a phone the row above has no room left.
                        if (screen.offersSleep) TextButton(onClick = { confirmSleep = true }, modifier = Modifier.focusRing()) {
                            Text(tr("Усыпить компьютер"))
                        }
                        if (screen.displays.size > 1) {
                            val current = screen.displays.indexOfFirst { it.active }.coerceAtLeast(0)
                            val next = screen.displays[(current + 1) % screen.displays.size]
                            TextButton(onClick = { model.selectDisplay(next.id) }, modifier = Modifier.focusRing()) {
                                Text(Tr.format("Экран хоста: {} → {}", screen.displays[current].name, next.name))
                            }
                        }
                        if (virtualPad) TextButton(onClick = {
                            padLayout = settings.padLayout
                            padEditing = true
                            showMenu(false)
                        }) { Text(tr("Расположение геймпада")) }
                    }
                }
            }
        }
    }
    LaunchedEffect(menu, pip) { if (tv && menu && !pip) menuFocus.requestFocus() }
    val textAllowed = text.toByteArray(Charsets.UTF_8).size <= 256 && text.all {
        it == '\n' || it == '\t' || !Character.isISOControl(it) && (screen.utf8Text || it in ' '..'~')
    }
    if (keyboard && !pip) AlertDialog(onDismissRequest = { keyboard = false }, title = { Text(tr("Ввести текст")) },
        text = { OutlinedTextField(text, { text = it }, label = { Text(tr("Текст")) }, isError = !textAllowed,
            supportingText = { if (!textAllowed) Text(tr(if (screen.utf8Text) "Доступно до 256 байт текста" else "Хост принимает до 256 символов английской раскладки")) }) },
        confirmButton = { TextButton(onClick = {
            model.input(screen.inputEpoch, StreamInput.Text(text)); text = ""; keyboard = false; showMenu(false)
        }, enabled = text.isNotEmpty() && textAllowed) { Text(tr("Отправить")) } },
        dismissButton = { TextButton(onClick = { keyboard = false }) { Text(tr("Отмена")) } })
    if (confirmEnd && !pip) Confirmation(Tr.format("Завершить игру на {}?", screen.name),
        tr("Несохранённый прогресс может быть потерян."), tr("Завершить"), { confirmEnd = false }) { confirmEnd = false; model.leave(true) }
    if (confirmSleep && !pip) Confirmation(Tr.format("Усыпить {}?", screen.name),
        tr("Открытые программы останутся как есть."), tr("Усыпить компьютер"), { confirmSleep = false }) { confirmSleep = false; model.sleep() }
}

@Composable private fun Confirmation(title: String, text: String, action: String, dismiss: () -> Unit, confirm: () -> Unit) {
    AlertDialog(onDismissRequest = dismiss, title = { Text(title) }, text = { Text(text) },
        confirmButton = { TextButton(onClick = confirm) { Text(action) } },
        dismissButton = { TextButton(onClick = dismiss) { Text(tr("Отмена")) } })
}
