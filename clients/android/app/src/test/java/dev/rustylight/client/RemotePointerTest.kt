package dev.rustylight.client

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RemotePointerTest {
    private val moves = mutableListOf<Pair<Int, Int>>()
    private val buttons = mutableListOf<Pair<Int, Boolean>>()
    private val pointer = RemotePointer({ x, y -> moves += x to y }, { id, down -> buttons += id to down })

    /** Frames every 16 ms from [from] to [to] inclusive; the result of the last tick. */
    private fun frames(from: Long, to: Long): Boolean {
        var more = false
        var now = from
        while (now <= to) { more = pointer.tick(now); now += 16 }
        return more
    }

    private fun dx() = moves.sumOf { it.first }
    private fun dy() = moves.sumOf { it.second }

    @Test fun aTappedArrowNudgesTheCursorOnce() {
        pointer.press(RemoteKey.RIGHT, true, 0)
        assertTrue(frames(0, 80))
        pointer.press(RemoteKey.RIGHT, false, 90)
        assertFalse(pointer.tick(100))
        assertEquals(listOf(4 to 0), moves)
        assertTrue(buttons.isEmpty())
    }

    @Test fun aHeldArrowGlidesFasterTheLongerItIsHeld() {
        pointer.press(RemoteKey.RIGHT, true, 0)
        frames(0, 500)
        val firstHalf = dx()
        frames(516, 1000)
        val secondHalf = dx() - firstHalf
        assertTrue("second half $secondHalf, first half $firstHalf", secondHalf > 2 * firstHalf)
        assertTrue("moved ${dx()}", dx() in 600..800)
        assertEquals(0, dy())
    }

    @Test fun twoArrowsMoveDiagonally() {
        pointer.press(RemoteKey.UP, true, 0)
        pointer.press(RemoteKey.LEFT, true, 0)
        frames(0, 600)
        assertTrue(dx() < -100)
        assertEquals(dx(), dy())
    }

    @Test fun pressingAgainRightAwayKeepsTheGlideSpeed() {
        pointer.press(RemoteKey.DOWN, true, 0)
        frames(0, 800)
        pointer.press(RemoteKey.DOWN, false, 800)
        moves.clear()
        pointer.press(RemoteKey.DOWN, true, 900)
        frames(900, 1000)
        // The glide goes on at its speed from the first press (over 1000 px/s) without a new nudge.
        assertTrue("moved ${dy()}", dy() > 100)
        assertTrue(moves.first() != (0 to 4))
    }

    @Test fun pressingAgainLaterStartsWithANudge() {
        pointer.press(RemoteKey.DOWN, true, 0)
        frames(0, 800)
        pointer.press(RemoteKey.DOWN, false, 800)
        moves.clear()
        pointer.press(RemoteKey.DOWN, true, 1000)
        frames(1000, 1100)
        assertEquals(listOf(0 to 4), moves)
    }

    @Test fun theStreamScaleWidensTheMovement() {
        pointer.press(RemoteKey.RIGHT, true, 0)
        frames(0, 1000)
        val plain = dx()
        val scaled = mutableListOf<Pair<Int, Int>>()
        RemotePointer({ x, y -> scaled += x to y }, { _, _ -> }).run {
            scale = 2f
            press(RemoteKey.RIGHT, true, 0)
            var now = 0L
            while (now <= 1000) { tick(now); now += 16 }
        }
        assertEquals(2.0, scaled.sumOf { it.first }.toDouble() / plain, 0.02)
    }

    @Test fun okClicksWhenReleased() {
        pointer.press(RemoteKey.OK, true, 0)
        assertTrue(frames(0, 100))
        assertTrue(buttons.isEmpty())
        pointer.press(RemoteKey.OK, false, 110)
        assertEquals(listOf(1 to true, 1 to false), buttons)
        assertFalse(pointer.tick(120))
    }

    @Test fun twoOkPressesAreTwoClicksAtTheSameSpot() {
        pointer.press(RemoteKey.OK, true, 0)
        frames(0, 90)
        pointer.press(RemoteKey.OK, false, 100)
        frames(100, 200)
        pointer.press(RemoteKey.OK, true, 220)
        frames(220, 300)
        pointer.press(RemoteKey.OK, false, 320)
        assertEquals(listOf(1 to true, 1 to false, 1 to true, 1 to false), buttons)
        assertTrue(moves.isEmpty())
    }

    @Test fun aHeldOkRightClicksOnceAndNotAgainOnRelease() {
        pointer.press(RemoteKey.OK, true, 0)
        assertTrue(pointer.tick(499))
        assertTrue(buttons.isEmpty())
        assertFalse(pointer.tick(500))
        assertEquals(listOf(3 to true, 3 to false), buttons)
        pointer.tick(900)
        pointer.press(RemoteKey.OK, false, 1000)
        assertEquals(listOf(3 to true, 3 to false), buttons)
    }

    @Test fun aCanceledOkDoesNotClick() {
        pointer.press(RemoteKey.OK, true, 0)
        pointer.press(RemoteKey.OK, false, 100, canceled = true)
        assertTrue(buttons.isEmpty())
    }

    @Test fun resetStopsTheGlideAndForgetsOk() {
        pointer.press(RemoteKey.RIGHT, true, 0)
        pointer.press(RemoteKey.OK, true, 0)
        frames(0, 300)
        pointer.reset()
        moves.clear()
        assertFalse(frames(316, 1000))
        pointer.press(RemoteKey.OK, false, 1000)
        assertTrue(moves.isEmpty())
        assertTrue(buttons.isEmpty())
    }

    @Test fun arrowsAndOkAreRemoteKeys() {
        assertEquals(RemoteKey.UP, remoteKeyFor(KeyEvent.KEYCODE_DPAD_UP))
        assertEquals(RemoteKey.RIGHT, remoteKeyFor(KeyEvent.KEYCODE_DPAD_RIGHT))
        assertEquals(RemoteKey.OK, remoteKeyFor(KeyEvent.KEYCODE_DPAD_CENTER))
        assertEquals(RemoteKey.OK, remoteKeyFor(KeyEvent.KEYCODE_ENTER))
        assertNull(remoteKeyFor(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE))
        assertNull(remoteKeyFor(KeyEvent.KEYCODE_A))
    }

    @Test fun onlyRemotesAndInjectedDpadDriveTheCursor() {
        // A Bluetooth or IR remote: no letter keys, keyboard and D-pad sources.
        assertTrue(fromRemote(alphabetic = false, virtual = false, keyboardSource = true, dpadSource = true))
        // A full keyboard keeps its arrows and Enter.
        assertFalse(fromRemote(alphabetic = true, virtual = false, keyboardSource = true, dpadSource = true))
        // adb shell input dpad and remote control apps.
        assertTrue(fromRemote(alphabetic = true, virtual = true, keyboardSource = false, dpadSource = true))
        // scrcpy and adb shell input keyevent forward a keyboard.
        assertFalse(fromRemote(alphabetic = true, virtual = true, keyboardSource = true, dpadSource = false))
    }
}
