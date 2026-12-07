package dev.rustylight.client

import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.database.Cursor
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.Icon
import android.media.tv.TvContract
import android.net.Uri

internal fun shortcutIntent(context: Context, token: String): Intent =
    Intent(Intent.ACTION_VIEW, Uri.parse(launcherUri(token)), context, StreamActivity::class.java)

internal fun supportsPinnedShortcuts(context: Context): Boolean =
    context.getSystemService(ShortcutManager::class.java)?.isRequestPinShortcutSupported == true

internal fun pinShortcut(context: Context, token: String, title: String) {
    val shortcuts = requireNotNull(context.getSystemService(ShortcutManager::class.java))
    val shortcut = ShortcutInfo.Builder(context, token)
        .setShortLabel(title.take(32))
        .setLongLabel(title.take(80))
        .setIcon(Icon.createWithResource(context, R.drawable.ic_launcher))
        .setIntent(shortcutIntent(context, token))
        .build()
    check(shortcuts.requestPinShortcut(shortcut, null)) { "Лаунчер не принял ярлык" }
}

private fun Cursor.findId(providerId: String): Long? {
    while (moveToNext()) if (getString(1) == providerId) return getLong(0)
    return null
}

/** Store each explicitly selected title as a preview program in Rustylight's channel. */
internal fun addTvProgram(context: Context, token: String, title: String): Intent {
    val resolver = context.contentResolver
    val channels = TvContract.Channels.CONTENT_URI
    val providerId = "rustylight-pinned-apps"
    val channel = resolver.query(channels,
        arrayOf(TvContract.Channels._ID, TvContract.Channels.COLUMN_INTERNAL_PROVIDER_ID), null, null, null
    )?.use { it.findId(providerId) }
    val channelId = channel ?: ContentUris.parseId(requireNotNull(resolver.insert(channels, ContentValues().apply {
        put(TvContract.Channels.COLUMN_INTERNAL_PROVIDER_ID, providerId)
        put(TvContract.Channels.COLUMN_TYPE, TvContract.Channels.TYPE_PREVIEW)
        put(TvContract.Channels.COLUMN_DISPLAY_NAME, "Rustylight")
        put(TvContract.Channels.COLUMN_APP_LINK_INTENT_URI,
            Intent(Intent.ACTION_MAIN, null, context, LauncherActivity::class.java).toUri(Intent.URI_INTENT_SCHEME))
    })) { "Не удалось создать канал Android TV" }).also { id ->
        val logo = requireNotNull(context.getDrawable(R.drawable.ic_launcher))
        val bitmap = Bitmap.createBitmap(96, 96, Bitmap.Config.ARGB_8888)
        logo.setBounds(0, 0, 96, 96)
        logo.draw(Canvas(bitmap))
        requireNotNull(resolver.openOutputStream(TvContract.buildChannelLogoUri(id))).use {
            check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) { "Не удалось сохранить логотип канала" }
        }
    }
    val programUri = TvContract.buildPreviewProgramsUriForChannel(TvContract.buildChannelUri(channelId))
    val program = resolver.query(programUri,
        arrayOf(TvContract.PreviewPrograms._ID, TvContract.PreviewPrograms.COLUMN_INTERNAL_PROVIDER_ID), null, null, null
    )?.use { it.findId(token) }
    val values = ContentValues().apply {
        put(TvContract.PreviewPrograms.COLUMN_CHANNEL_ID, channelId)
        put(TvContract.PreviewPrograms.COLUMN_INTERNAL_PROVIDER_ID, token)
        put(TvContract.PreviewPrograms.COLUMN_TYPE, TvContract.PreviewPrograms.TYPE_CLIP)
        put(TvContract.PreviewPrograms.COLUMN_TITLE, title)
        put(TvContract.PreviewPrograms.COLUMN_INTENT_URI, shortcutIntent(context, token).toUri(Intent.URI_INTENT_SCHEME))
        put(TvContract.PreviewPrograms.COLUMN_POSTER_ART_URI, "android.resource://${context.packageName}/${R.drawable.tv_banner}")
    }
    if (program == null) {
        check(resolver.insert(TvContract.PreviewPrograms.CONTENT_URI, values) != null) { "Не удалось добавить приложение в канал" }
    } else {
        resolver.update(TvContract.buildPreviewProgramUri(program), values, null, null)
    }
    return Intent(TvContract.ACTION_REQUEST_CHANNEL_BROWSABLE).putExtra(TvContract.EXTRA_CHANNEL_ID, channelId)
}
