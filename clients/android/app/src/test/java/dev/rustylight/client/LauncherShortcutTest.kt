package dev.rustylight.client

import org.junit.Assert.*
import org.junit.Test

class LauncherShortcutTest {
    private val token = "21dd3132-42c6-45d9-8031-7cc9b57ed117"
    private val target = LauncherTarget("pc.local:47989", "host-id", 3)

    @Test fun shortcutOnlyAcceptsTheCanonicalOpaqueUri() {
        val uri = launcherUri(token)
        assertEquals(token, launcherToken(uri))
        assertNull(launcherToken("$uri?address=other.local"))
        assertNull(launcherToken("$uri/3"))
        assertNull(launcherToken("https://pc.local:47989/$token"))
        assertNull(launcherToken("rustylight://shortcut/1-2-3-4-5"))
    }

    @Test fun shortcutIsBoundToTheSavedAddressPairedHostAndCatalogApplication() {
        assertTrue(target.isSaved(listOf(target.address)))
        assertFalse(target.isSaved(listOf("other.local:47989")))
        assertTrue(target.canLaunch("host-id", true, listOf(3, 4)))
        assertFalse(target.canLaunch("different-host", true, listOf(3)))
        assertFalse(target.canLaunch("host-id", false, listOf(3)))
        assertFalse(target.canLaunch("host-id", true, listOf(4)))
    }
}
