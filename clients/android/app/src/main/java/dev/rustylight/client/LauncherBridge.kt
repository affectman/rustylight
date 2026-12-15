package dev.rustylight.client

import android.app.Activity
import android.app.NativeActivity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.KeyEvent
import android.view.WindowManager
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import org.json.JSONArray
import java.io.File
import java.io.OutputStream
import org.json.JSONObject

/**
 * The launcher is the shared Slint UI from clients/launcher, running as `android_main` in
 * librustylight_android.so. The stream itself stays in [PlayerActivity].
 */
class LauncherActivity : NativeActivity() {
    private companion object {
        const val SAVE_REPORT = 416
        const val SAVE_REPORT_PATH = "saveReportPath"
    }
    /** The report the system file picker is saving; kept when the activity is recreated. */
    private var saveReportPath: String? = null
    private var sendingReports = false

    /**
     * Sends every finished session report to the computer it was recorded on and removes the
     * ones the computer took. A computer that does not take reports (Sunshine, an older
     * Rustyshine) leaves them on the device, and the newest of them is saved as a file.
     */
    internal fun sendSessionReports() {
        if (isFinishing || isDestroyed || sendingReports || saveReportPath != null) return
        val reports = try { SessionReport.pending(filesDir) }
        catch (error: Exception) {
            Log.w("RustylightStats", "Could not list the session reports", error)
            toast(tr("Не удалось открыть отчёты сеансов"))
            return
        }
        if (reports.isEmpty()) {
            toast(tr("Нет завершённых отчётов сеанса"))
            return
        }
        sendingReports = true
        toast(tr("Отправляем отчёты сеансов…"))
        val context = applicationContext
        Thread({
            val result = ReportUpload.send(reports, { ProfileStore(context).read() }) { profile, hostId, report ->
                Native.sendSessionReport(profile, hostId, report)
            }
            runOnUiThread {
                sendingReports = false
                reportsSent(result)
            }
        }, "Rustylight report upload").start()
    }

    private fun reportsSent(result: ReportUpload.Result) {
        if (result.sent > 0) toast(Tr.format("Отчётов отправлено на компьютер: {}", result.sent))
        if (result.failure != null) {
            toast(Tr.format("Не удалось отправить отчёты: {}", result.failure))
            return
        }
        val newest = result.unsupported.firstOrNull() ?: return
        if (isFinishing || isDestroyed) return
        // A report whose session could not name its computer has nowhere to go; the computers
        // themselves may take reports well.
        toast(
            if (newest.hostId == null) tr("Неизвестно, с какого компьютера этот отчёт. Сохраните отчёт файлом")
            else tr("Компьютер не принимает отчёты. Сохраните отчёт файлом"),
        )
        saveReportCopy(newest.file)
    }

    /** Saves one report as a file: with the system file picker, or into Downloads on a TV without one. */
    @Suppress("DEPRECATION") // NativeActivity does not implement ActivityResultRegistryOwner.
    private fun saveReportCopy(report: File) {
        val request = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/octet-stream"
            putExtra(Intent.EXTRA_TITLE, report.name)
        }
        try {
            saveReportPath = report.absolutePath
            startActivityForResult(request, SAVE_REPORT)
        } catch (error: ActivityNotFoundException) {
            saveReportPath = null
            Log.i("RustylightStats", "No document picker; the session report goes to Downloads", error)
            copyReport(report, Tr.format("Отчёт сохранён в «Загрузки»: {}", report.name)) {
                ReportUpload.openDownload(contentResolver, report.name)
            }
        }
    }

    @Deprecated("NativeActivity does not implement ActivityResultRegistryOwner")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != SAVE_REPORT) return
        val path = saveReportPath
        saveReportPath = null
        if (path == null || resultCode != Activity.RESULT_OK) return
        val destination = data?.data ?: return
        if (destination.scheme != "content") return
        copyReport(File(path), tr("Отчёт сеанса сохранён")) {
            checkNotNull(contentResolver.openOutputStream(destination, "wt")) to {}
        }
    }

    /**
     * Copies a report off the UI thread. [open] gives the stream to write and what to do once it
     * is whole (Downloads clears its pending mark then).
     */
    private fun copyReport(report: File, done: String, open: () -> Pair<OutputStream, () -> Unit>) {
        val context = applicationContext
        Thread({
            val message = try {
                val (output, commit) = open()
                output.use { out -> report.inputStream().use { it.copyTo(out) } }
                commit()
                done
            } catch (error: Exception) {
                Log.w("RustylightStats", "Session report export failed", error)
                tr("Не удалось экспортировать отчёт сеанса")
            }
            runOnUiThread { Toast.makeText(context, message, Toast.LENGTH_LONG).show() }
        }, "Rustylight report export").start()
    }

    private fun toast(text: String) = Toast.makeText(applicationContext, text, Toast.LENGTH_LONG).show()

    @Deprecated("Back on API < 33 and with predictive back disabled")
    override fun onBackPressed() {
        Native.launcherBack()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        saveReportPath = savedInstanceState?.getString(SAVE_REPORT_PATH)
        super.onCreate(savedInstanceState)
        // NativeActivity.onCreate sets STATE_UNSPECIFIED | ADJUST_RESIZE and so drops the
        // manifest's stateAlwaysHidden. The window looks like a text editor to Android (Slint's
        // input view), so a remote key during start-up could pop up the TV keyboard and take the
        // remote. A focused text field still opens the keyboard explicitly.
        window.setSoftInputMode(
            WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN or
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
        )
        Tr.use(this)
        // Once for a process, before it starts a stream: a session an earlier process did not
        // finish becomes a report, with what Android says about how that process ended.
        val context = applicationContext
        Thread({
            if (ExitReasons.collect(context)) {
                runOnUiThread {
                    toast(tr("В прошлый раз Rustylight завершился аварийно. Отчёт сохранён: отправьте его на компьютер кнопкой «Отправить отчёты сеансов» в настройках."))
                }
            }
        }, "Rustylight exit reasons").start()
        AppUpdate.checkDaily(this)
        if (Build.VERSION.SDK_INT >= 37 &&
            checkSelfPermission(android.Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(android.Manifest.permission.ACCESS_LOCAL_NETWORK), 1)
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString(SAVE_REPORT_PATH, saveReportPath)
        super.onSaveInstanceState(outState)
    }

    override fun onStart() {
        super.onStart()
        LauncherBridge.shown = true
    }

    override fun onStop() {
        LauncherBridge.shown = false
        super.onStop()
    }

    // Coming back to the app (icon, TV row, channel) while a stream runs returns to the stream; in
    // picture-in-picture the launcher is what the user asked for.
    override fun onResume() {
        super.onResume()
        if (PlayerActivity.live && !PlayerActivity.pictureInPicture && !isFinishing) {
            try {
                startActivity(Intent(this, PlayerActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            } catch (error: RuntimeException) {
                Log.w(SESSION_LOG_TAG, "Could not return to the running stream", error)
            }
        }
    }

    private var backCallback: OnBackInvokedCallback? = null

    // With predictive back (Android 13+ opt-in, enforced on Android 16) Back never reaches the input
    // queue; the launcher decides whether it closes a page or leaves the app. The dispatcher exists
    // once the window is attached, and the overlay priority puts this callback above the activity's
    // own default one, which would finish the activity.
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (Build.VERSION.SDK_INT >= 33 && backCallback == null) {
            backCallback = OnBackInvokedCallback {
                Native.launcherBack()
            }.also { onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_OVERLAY, it) }
        }
    }

    override fun onDetachedFromWindow() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback?.let(onBackInvokedDispatcher::unregisterOnBackInvokedCallback)
            backCallback = null
        }
        super.onDetachedFromWindow()
    }

    /** Back keys from remotes and controllers (B falls back to Back) go to the launcher, not the system. */
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) {
            if (event.action == KeyEvent.ACTION_UP && !event.isCanceled) Native.launcherBack()
            return true
        }
        val key = launcherKey(event.keyCode)
        if (key != null) {
            if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                Native.launcherKey(key.command)
            }
            return true
        }
        return super.dispatchKeyEvent(event)
    }
}

/** Platform services for the Rust launcher. Called over JNI; every method is static. */
internal object LauncherBridge {
    private var multicast: WifiManager.MulticastLock? = null

    /** The launcher activity is between onStart and onStop: the user can see it. */
    @Volatile var shown = false

    /**
     * The launcher's native loop runs on under the player and under other apps. Its discovery
     * and status checks wait while a stream runs, in picture-in-picture as well: a scan every
     * twelve seconds would share the stream's Wi-Fi. They also wait while nobody sees them.
     */
    @JvmStatic fun inBackground(): Boolean = PlayerActivity.live || !shown

    @JvmStatic fun finishLauncher(activity: Activity) {
        activity.runOnUiThread {
            if (!activity.isDestroyed && !activity.isFinishing) activity.finish()
        }
    }

    @JvmStatic fun readProfile(context: Context): ByteArray? = ProfileStore(context).read()

    // Block bodies keep the JNI signatures fixed: an expression body would take the store's
    // return type, and the Rust launcher would no longer find the method (JniBridgeTest).
    @JvmStatic fun writeProfile(context: Context, snapshot: ByteArray) {
        ProfileStore(context).write(snapshot)
    }
    @JvmStatic fun profileGeneration(): Long = ProfileStore.generation()

    /** Cover art cache of the launcher; the system may clear it when space runs out. */
    @JvmStatic fun cacheDirectory(context: Context): String = context.cacheDir.absolutePath

    /** Where an unreadable profile was kept by the last read, or "" when nothing happened. */
    @JvmStatic fun takeProfileNotice(@Suppress("UNUSED_PARAMETER") context: Context): String =
        ProfileStore.takeRecoveredCopy() ?: ""

    /** Keeps a copy of the profile and starts over; every computer is paired again. */
    @JvmStatic fun resetProfile(context: Context): String = ProfileStore(context).reset()

    /** Keeps copies of the launcher and stream settings and resets them to defaults. */
    @JvmStatic fun resetPrefs(context: Context): String =
        ProfileStore.resetPreferences(context, listOf("launcher", "catalog", "stream_preferences"))

    /**
     * Launcher preferences (language, auto-launch, per-app presets) as one JSON document. Hidden
     * apps are mirrored into the "catalog" preferences the player has always read.
     */
    @JvmStatic fun readPrefs(context: Context): String {
        val launcher = context.getSharedPreferences("launcher", Context.MODE_PRIVATE)
        val catalog = context.getSharedPreferences("catalog", Context.MODE_PRIVATE)
        val hidden = JSONObject()
        for ((host, apps) in catalog.all) {
            val ids = (apps as? Set<*>)?.mapNotNull { (it as? String)?.toIntOrNull() } ?: continue
            hidden.put(host, JSONArray(ids))
        }
        // A first start speaks the device's language; saved preferences without one stay Russian.
        val saved = launcher.getString("prefs", null)
        val prefs = if (saved != null) JSONObject(saved) else JSONObject().put("language", firstStartLanguage())
        return prefs.put("hidden", hidden).toString()
    }

    /** The language a first start stores: Russian on a Russian device, English otherwise. */
    internal fun firstStartLanguage(language: String = java.util.Locale.getDefault().language): String =
        if (language == "ru") "russian" else "english"

    @JvmStatic fun writePrefs(context: Context, json: String) {
        val prefs = JSONObject(json)
        check(context.getSharedPreferences("launcher", Context.MODE_PRIVATE).edit()
            .putString("prefs", prefs.toString()).commit()) { "Не удалось сохранить настройки лаунчера" }
        val hidden = prefs.optJSONObject("hidden") ?: JSONObject()
        val catalog = context.getSharedPreferences("catalog", Context.MODE_PRIVATE).edit().clear()
        for (host in hidden.keys()) {
            val apps = hidden.getJSONArray(host)
            catalog.putStringSet(host, List(apps.length()) { apps.getInt(it).toString() }.toSet())
        }
        check(catalog.commit()) { "Не удалось сохранить каталог" }
        // The language may have changed: Kotlin texts follow the launcher at once.
        Tr.use(context)
    }

    @JvmStatic fun readSettings(context: Context): String = AndroidSettingsStore(context).read().toJson()

    @JvmStatic fun sendSessionReports(activity: Activity) {
        activity.runOnUiThread { (activity as LauncherActivity).sendSessionReports() }
    }

    @JvmStatic fun updateApp(activity: Activity) {
        activity.runOnUiThread { AppUpdate.update(activity) }
    }

    @JvmStatic fun writeSettings(context: Context, json: String) {
        val store = AndroidSettingsStore(context)
        store.write(store.read().merge(JSONObject(json)))
    }

    @JvmStatic fun isTv(context: Context): Boolean =
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)

    /** What this device can do; decides which presets and options the launcher offers. */
    @Suppress("DEPRECATION") // Activity.display was added in API 30.
    @JvmStatic fun capabilities(activity: Activity): String {
        val display = if (Build.VERSION.SDK_INT >= 30) activity.display
            else activity.windowManager.defaultDisplay
        val tv = isTv(activity)
        return JSONObject()
            .put("hevc", hardwareDecoder(standard.copy(hevc = true, codec = VideoCodec.HEVC)) != null)
            .put("hevc120", hardwareDecoder(gaming) != null)
            .put("av1", hardwareDecoder(standard.copy(codec = VideoCodec.AV1)) != null)
            .put("hdr", supportsHdr10(display))
            .put("audio", JSONArray(listOf(2, 6, 8).filter { it == 2 || supportsAudioChannels(it) }))
            .put("tv", tv)
            .put("shortcuts", tv || supportsPinnedShortcuts(activity))
            .put("wifiDirect", Build.VERSION.SDK_INT >= 33 &&
                activity.packageManager.hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT))
            .toString()
    }

    /** `overrides` holds the stream settings of the app's own preset, "{}" for the general profile. */
    @JvmStatic fun startSession(activity: Activity, id: Long, address: String, app: Int, mode: String, overrides: String) {
        activity.runOnUiThread {
            try {
                activity.startActivity(Intent(activity, PlayerActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    .putExtra(PlayerActivity.RESULT_ID, id)
                    .putExtra(PlayerActivity.ADDRESS, address)
                    .putExtra(PlayerActivity.APP, app)
                    .putExtra(PlayerActivity.MODE, mode)
                    .putExtra(PlayerActivity.OVERRIDES, overrides))
            } catch (e: RuntimeException) {
                android.util.Log.e(SESSION_LOG_TAG, "Could not open the player", e)
                Native.sessionFinished(id, e.localizedMessage ?: "Не удалось открыть плеер")
            }
        }
    }

    /** Wi-Fi drops multicast without a lock, which hides computers from mDNS discovery. */
    @JvmStatic fun multicast(context: Context, enabled: Boolean) = synchronized(this) {
        if (enabled && multicast == null) {
            multicast = context.getSystemService(WifiManager::class.java)
                ?.createMulticastLock("rustylight-discovery")?.apply { setReferenceCounted(false); acquire() }
        } else if (!enabled) {
            multicast?.release()
            multicast = null
        }
    }

    /** Home screen shortcut on phones, a program in the Rustylight channel on Android TV. */
    @JvmStatic fun addShortcut(activity: Activity, address: String, hostId: String, app: Int, title: String) {
        val token = LauncherShortcutStore(activity).save(LauncherTarget(address, hostId, app))
        if (activity.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)) {
            val request = addTvProgram(activity, token, title)
            activity.runOnUiThread {
                try {
                    if (request.resolveActivity(activity.packageManager) == null) {
                        throw ActivityNotFoundException("No Android TV channel confirmation activity")
                    }
                    activity.startActivity(request)
                } catch (e: RuntimeException) {
                    Log.w("Rustylight", "Android TV channel confirmation is unavailable", e)
                    Toast.makeText(activity, tr("На этом телевизоре недоступно добавление канала на главный экран"), Toast.LENGTH_LONG).show()
                }
            }
        } else {
            // ShortcutManager talks to the home screen over binder and is a @WorkerThread API.
            // addShortcut already runs on the launcher's native thread, and a refusal reaches
            // the launcher as an error, as with every other bridge call.
            pinShortcut(activity, token, title)
        }
    }
}

internal fun AndroidSettings.toJson(): String = JSONObject()
    .put("resolution", resolution.name).put("fps", fps).put("bitrateMbps", bitrateMbps)
    .put("codec", codec.name).put("hdr", hdr).put("fullRange", fullRange)
    .put("audioChannels", audioChannels).put("audioEffects", audioEffects).put("localAudio", localAudio)
    .put("stretch", stretch).put("matchDisplayRefresh", matchDisplayRefresh).put("pacing", pacing.name)
    .put("switchTvDisplayMode", switchTvDisplayMode)
    .put("directPointer", directPointer).put("autoEndApp", autoEndApp).put("statsOverlay", statsOverlay)
    .put("sessionReports", sessionReports)
    .put("connectionWarnings", connectionWarnings).put("quietWifiDirect", quietWifiDirect)
    .put("virtualPad", virtualPad)
    .put("padOpacity", padOpacity.toDouble()).put("padHaptics", padHaptics)
    .put("padDeadzone", padDeadzone.toDouble()).put("swapPadFaceButtons", swapPadFaceButtons)
    .put("usbXboxOverride", usbXboxOverride).put("remoteCursor", remoteCursor)
    .put("rustyshine", rustyshine)
    .toString()

/** Applies the fields the launcher edits; the virtual pad layout stays as the player saved it. */
internal fun AndroidSettings.merge(json: JSONObject): AndroidSettings = copy(
    resolution = AndroidResolution.entries.firstOrNull { it.name == json.optString("resolution") } ?: resolution,
    fps = json.optInt("fps", fps).coerceIn(0, 360),
    bitrateMbps = json.optInt("bitrateMbps", bitrateMbps).coerceIn(0, 500),
    codec = AndroidCodec.entries.firstOrNull { it.name == json.optString("codec") } ?: codec,
    hdr = json.optBoolean("hdr", hdr),
    fullRange = json.optBoolean("fullRange", fullRange),
    audioChannels = json.optInt("audioChannels", audioChannels).takeIf { it in listOf(2, 6, 8) } ?: audioChannels,
    audioEffects = json.optBoolean("audioEffects", audioEffects),
    localAudio = json.optBoolean("localAudio", localAudio),
    stretch = json.optBoolean("stretch", stretch),
    matchDisplayRefresh = json.optBoolean("matchDisplayRefresh", matchDisplayRefresh),
    switchTvDisplayMode = json.optBoolean("switchTvDisplayMode", switchTvDisplayMode),
    pacing = FramePacing.entries.firstOrNull { it.name == json.optString("pacing") } ?: pacing,
    directPointer = json.optBoolean("directPointer", directPointer),
    autoEndApp = json.optBoolean("autoEndApp", autoEndApp),
    statsOverlay = json.optBoolean("statsOverlay", statsOverlay),
    sessionReports = json.optBoolean("sessionReports", sessionReports),
    connectionWarnings = json.optBoolean("connectionWarnings", connectionWarnings),
    quietWifiDirect = json.optBoolean("quietWifiDirect", quietWifiDirect),
    virtualPad = json.optBoolean("virtualPad", virtualPad),
    padOpacity = json.optDouble("padOpacity", padOpacity.toDouble()).toFloat().coerceIn(0.25f, 0.9f),
    padHaptics = json.optBoolean("padHaptics", padHaptics),
    padDeadzone = json.optDouble("padDeadzone", padDeadzone.toDouble()).toFloat().coerceIn(0f, 0.25f),
    swapPadFaceButtons = json.optBoolean("swapPadFaceButtons", swapPadFaceButtons),
    usbXboxOverride = json.optBoolean("usbXboxOverride", usbXboxOverride),
    remoteCursor = json.optBoolean("remoteCursor", remoteCursor),
    rustyshine = json.optInt("rustyshine", rustyshine) and 0x3f,
)
