package dev.rustylight.client

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LauncherKeyTest {
    @Test fun menuAliasesUseTheSameCommand() {
        val codes = listOf(KeyEvent.KEYCODE_MENU, KeyEvent.KEYCODE_INFO, KeyEvent.KEYCODE_SETTINGS,
            KeyEvent.KEYCODE_BUTTON_Y, KeyEvent.KEYCODE_BUTTON_SELECT)
        for (code in codes) assertEquals(LauncherKey.MENU, launcherKey(code))
    }

    @Test fun channelKeysMoveBetweenPages() {
        assertEquals(LauncherKey.PAGE_UP, launcherKey(KeyEvent.KEYCODE_CHANNEL_UP))
        assertEquals(LauncherKey.PAGE_DOWN, launcherKey(KeyEvent.KEYCODE_CHANNEL_DOWN))
    }

    @Test fun centerAndArrowsStayOnTheNativeInputPath() {
        assertNull(launcherKey(KeyEvent.KEYCODE_DPAD_CENTER))
        assertNull(launcherKey(KeyEvent.KEYCODE_DPAD_DOWN))
        assertNull(launcherKey(KeyEvent.KEYCODE_ENTER))
    }
}
