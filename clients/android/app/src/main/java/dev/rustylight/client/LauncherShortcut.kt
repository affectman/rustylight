package dev.rustylight.client

import android.content.Context
import org.json.JSONObject
import java.util.UUID

private const val shortcutPrefix = "rustylight://shortcut/"

internal fun launcherUri(token: String) = shortcutPrefix + token

internal fun launcherToken(uri: String?): String? {
    if (uri == null || !uri.startsWith(shortcutPrefix)) return null
    val token = uri.removePrefix(shortcutPrefix)
    if (token.length != 36) return null
    return runCatching { UUID.fromString(token) }.getOrNull()?.toString()?.takeIf { it == token }
}

internal data class LauncherTarget(val address: String, val hostId: String, val appId: Int) {
    fun isSaved(addresses: List<String>) = address in addresses

    fun canLaunch(currentHostId: String, paired: Boolean, catalog: List<Int>) =
        paired && hostId == currentHostId && appId in catalog
}

internal class LauncherShortcutStore(context: Context) {
    private val prefs = context.getSharedPreferences("launcher_shortcuts", Context.MODE_PRIVATE)

    fun save(target: LauncherTarget): String {
        val encoded = JSONObject().put("address", target.address).put("hostId", target.hostId)
            .put("appId", target.appId).toString()
        val existing = prefs.all.entries.firstOrNull { it.value == encoded }?.key
        if (existing != null) return existing
        val token = UUID.randomUUID().toString()
        check(prefs.edit().putString(token, encoded).commit()) { "Не удалось сохранить ярлык" }
        return token
    }

    fun resolve(token: String): LauncherTarget? = prefs.getString(token, null)?.let {
        JSONObject(it).run { LauncherTarget(getString("address"), getString("hostId"), getInt("appId")) }
    }
}
