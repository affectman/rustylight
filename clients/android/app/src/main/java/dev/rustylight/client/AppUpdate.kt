package dev.rustylight.client

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInstaller
import android.os.Build
import android.provider.Settings
import android.util.Log
import android.widget.Toast
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import androidx.core.net.toUri
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Updates of Rustylight on Android and Android TV, always with the owner's confirmation:
 * once a day the launcher asks GitHub for the latest release (the request a browser makes for
 * the releases page, without data of the device) and names a newer version; "Update the app" in
 * the settings downloads the APK of this device's architecture and hands it to the system
 * installer, which asks before it installs. Android itself refuses an APK signed with another key.
 */
internal object AppUpdate {
    private const val LATEST = "https://api.github.com/repos/affectman/rustylight/releases/latest"
    private const val PREFERENCES = "rustylight-update"
    private const val CHECKED = "checked_unix_ms"
    private const val TRIED = "tried_unix_ms"
    private const val DAY_MS = 24L * 60 * 60 * 1000
    /** After a look that failed (no network yet at the start), the next comes an hour later. */
    private const val RETRY_MS = 60L * 60 * 1000
    private const val RECORD_LIMIT = 1024 * 1024
    private const val APK_LIMIT = 256L * 1024 * 1024
    private const val INSTALLED = "dev.rustylight.client.UPDATE_INSTALLED"

    /** One update at a time: a second press while the APK downloads only says so. */
    private val updating = AtomicBoolean(false)

    data class Release(val version: String, val apk: String?, val page: String)

    /** The architecture an installed build is for: the last digit of its version code. */
    fun abi(versionCode: Long): String? = when (versionCode % 10) {
        1L -> "armeabi-v7a"
        2L -> "x86_64"
        3L -> "arm64-v8a"
        else -> null
    }

    /** Versions compare by their numbers: 1.10.0 is newer than 1.9.2. */
    fun isNewer(candidate: String, current: String): Boolean {
        fun numbers(version: String) = version.substringBefore('+').substringBefore('-').split('.').map { it.toIntOrNull() }
        val a = numbers(candidate)
        val b = numbers(current)
        if (a.any { it == null } || b.any { it == null }) return false
        for (i in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrNull(i) ?: 0
            val y = b.getOrNull(i) ?: 0
            if (x != y) return x > y
        }
        return false
    }

    /**
     * A release newer than [current] from GitHub's record of the latest one, with the APK of
     * [abi]. Read without org.json, which is a stub in unit tests.
     */
    fun parse(record: String, abi: String?, current: String): Release? {
        fun field(name: String) = Regex("\"$name\"\\s*:\\s*\"([^\"]*)\"").find(record)?.groupValues?.get(1)
        if (Regex("\"(prerelease|draft)\"\\s*:\\s*true").containsMatchIn(record)) return null
        val version = field("tag_name")?.removePrefix("v") ?: return null
        val page = field("html_url")?.takeIf { it.startsWith("https://github.com/") } ?: return null
        if (!isNewer(version, current)) return null
        val apk = abi?.let { name ->
            Regex("\"browser_download_url\"\\s*:\\s*\"(https://github\\.com/[^\"]*/Rustylight-android-${Regex.escape(name)}\\.apk)\"")
                .find(record)?.groupValues?.get(1)
        }
        return Release(version, apk, page)
    }

    private fun installed(context: Context) =
        context.packageManager.getPackageInfo(context.packageName, 0).let { it.versionName.orEmpty() to it.longVersionCode }

    private fun latest(context: Context): Release? {
        val (version, code) = installed(context)
        return parse(fetch(LATEST), abi(code), version)
    }

    private fun connect(url: String): HttpURLConnection =
        (URL(url).openConnection() as HttpURLConnection).apply {
            connectTimeout = 10_000
            readTimeout = 30_000
            instanceFollowRedirects = true
            setRequestProperty("User-Agent", "Rustylight")
            setRequestProperty("Accept", "application/vnd.github+json")
        }

    private fun fetch(url: String): String {
        val connection = connect(url)
        try {
            check(connection.responseCode in 200..299) { "GitHub answered ${connection.responseCode}" }
            val bytes = connection.inputStream.use { it.readNBytesCompat(RECORD_LIMIT + 1) }
            check(bytes.size <= RECORD_LIMIT) { "The release record is too large" }
            return String(bytes)
        } finally {
            connection.disconnect()
        }
    }

    private fun java.io.InputStream.readNBytesCompat(limit: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        while (out.size() < limit) {
            val read = read(buffer, 0, minOf(buffer.size, limit - out.size()))
            if (read < 0) break
            out.write(buffer, 0, read)
        }
        return out.toByteArray()
    }

    /**
     * Whether the daily look is due: a day after the last answer, and an hour after the last
     * try, so a start without network is retried soon. A clock set back makes it due.
     */
    fun due(now: Long, checked: Long, tried: Long): Boolean =
        now - checked !in 0 until DAY_MS && now - tried !in 0 until RETRY_MS

    /** Once a day, at the launcher's start: a toast names a newer version. */
    fun checkDaily(activity: Activity) {
        val context = activity.applicationContext
        val preferences = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        if (!due(now, preferences.getLong(CHECKED, 0), preferences.getLong(TRIED, 0))) return
        preferences.edit { putLong(TRIED, now) }
        Thread({
            val release = try {
                latest(context).also { preferences.edit { putLong(CHECKED, System.currentTimeMillis()) } }
            } catch (error: Exception) {
                Log.i("RustylightUpdate", "The release check failed: ${error.message}")
                null
            } ?: return@Thread
            activity.runOnUiThread {
                Toast.makeText(context, Tr.format("Вышел Rustylight {}. Обновить — «Настройки → Обновить приложение».", release.version), Toast.LENGTH_LONG).show()
            }
        }, "Rustylight update check").start()
    }

    /**
     * "Update the app": find the newer APK first, ask Android for the right to install only
     * when there is one, then download it and hand it to the system installer.
     */
    fun update(activity: Activity) {
        val context = activity.applicationContext
        fun say(text: String) = activity.runOnUiThread { Toast.makeText(context, text, Toast.LENGTH_LONG).show() }
        if (!updating.compareAndSet(false, true)) {
            say(tr("Обновление уже загружается…"))
            return
        }
        say(tr("Проверяем обновление…"))
        Thread({
            try {
                val release = latest(context)
                if (release == null) {
                    say(tr("Установлена актуальная версия."))
                    return@Thread
                }
                val apk = release.apk ?: error("The release has no APK for this device")
                if (!context.packageManager.canRequestPackageInstalls()) {
                    // Android asks once whether this app may install updates.
                    say(tr("Разрешите Rustylight устанавливать приложения, затем нажмите «Обновить приложение» ещё раз."))
                    activity.runOnUiThread {
                        activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, "package:${context.packageName}".toUri()))
                    }
                    return@Thread
                }
                say(Tr.format("Загружаем Rustylight {}…", release.version))
                val file = download(context, apk)
                verify(context, file)
                install(activity, file)
            } catch (error: Exception) {
                Log.w("RustylightUpdate", "The update failed", error)
                say(Tr.format("Не удалось обновить приложение: {}", error.message ?: error.javaClass.simpleName))
            } finally {
                updating.set(false)
            }
        }, "Rustylight update").start()
    }

    private fun download(context: Context, url: String): File {
        val folder = File(context.cacheDir, "updates").apply { deleteRecursively(); mkdirs() }
        val file = File(folder, "Rustylight.apk")
        val connection = connect(url)
        try {
            check(connection.responseCode in 200..299) { "GitHub answered ${connection.responseCode}" }
            var total = 0L
            connection.inputStream.use { input ->
                file.outputStream().use { output ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        total += read
                        check(total <= APK_LIMIT) { "The APK is too large" }
                        output.write(buffer, 0, read)
                    }
                }
            }
        } finally {
            connection.disconnect()
        }
        return file
    }

    /** The file is this app, newer than the one installed. The signature Android checks itself. */
    private fun verify(context: Context, file: File) {
        val archive = context.packageManager.getPackageArchiveInfo(file.path, 0) ?: error("The download is not an APK")
        check(archive.packageName == context.packageName) { "The APK is another app" }
        check(archive.longVersionCode > installed(context).second) { "The APK is not newer than this app" }
    }

    private fun install(activity: Activity, file: File) {
        val context = activity.applicationContext
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
        }
        val session = installer.createSession(params)
        installer.openSession(session).use { open ->
            open.openWrite("Rustylight.apk", 0, file.length()).use { output ->
                file.inputStream().use { it.copyTo(output) }
                open.fsync(output)
            }
            // The system answers with its confirmation dialog, which this receiver opens.
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(received: Context, intent: Intent) {
                    when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
                        PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                            @Suppress("DEPRECATION")
                            val confirm = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                            confirm?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            confirm?.let(received::startActivity)
                        }
                        PackageInstaller.STATUS_SUCCESS -> Unit
                        else -> {
                            val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE).orEmpty()
                            Toast.makeText(received, Tr.format("Не удалось обновить приложение: {}", message), Toast.LENGTH_LONG).show()
                            runCatching { received.unregisterReceiver(this) }
                        }
                    }
                }
            }
            val filter = IntentFilter(INSTALLED)
            ContextCompat.registerReceiver(context, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
            val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
            val pending = PendingIntent.getBroadcast(context, session, Intent(INSTALLED).setPackage(context.packageName), flags)
            open.commit(pending.intentSender)
        }
    }
}
