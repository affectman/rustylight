package dev.rustylight.client

import android.view.KeyEvent

internal enum class LauncherKey(val command: Int) {
    MENU(0), PAGE_UP(1), PAGE_DOWN(2),
}

/** Slint receives Center and arrows from the native input queue. These aliases go through JNI. */
internal fun launcherKey(keyCode: Int): LauncherKey? = when (keyCode) {
    KeyEvent.KEYCODE_MENU, KeyEvent.KEYCODE_INFO, KeyEvent.KEYCODE_SETTINGS,
    KeyEvent.KEYCODE_BUTTON_Y, KeyEvent.KEYCODE_BUTTON_SELECT -> LauncherKey.MENU
    KeyEvent.KEYCODE_CHANNEL_UP -> LauncherKey.PAGE_UP
    KeyEvent.KEYCODE_CHANNEL_DOWN -> LauncherKey.PAGE_DOWN
    else -> null
}
