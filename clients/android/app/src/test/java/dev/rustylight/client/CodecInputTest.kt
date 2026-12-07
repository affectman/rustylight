package dev.rustylight.client

import android.view.KeyEvent
import org.junit.Assert.*
import org.junit.Test

class CodecInputTest {
    @Test fun repeatedFailuresNeverExtendResumeDeadline() {
        val window = RecoveryWindow()
        window.failed(2000)
        assertFalse(window.canRetry(2399))
        assertTrue(window.canRetry(2400))
        window.failed(2400)
        assertFalse(window.canRetry(3199))
        assertTrue(window.canRetry(3200))
        window.failed(61000)
        assertTrue(window.expired(62000))
        assertFalse(window.canRetry(63000))
        window.reset()
        assertFalse(window.expired(90000))
    }
    @Test fun h264PreservesSpsAndPpsAndRecognizesIdr() {
        val sps = byteArrayOf(0,0,1,0x67,12)
        val pps = byteArrayOf(0,0,0,1,0x68,42)
        val frame = decoderConfig(sps + pps + byteArrayOf(0,0,1,0x65), false)
        assertTrue(frame.keyframe)
        assertArrayEquals(byteArrayOf(0,0,0,1,0x67,12), frame.csd[0])
        assertArrayEquals(pps, frame.csd[1])
    }
    @Test fun hevcRequiresAllThreeParameterSets() {
        fun nal(kind: Int) = byteArrayOf(0,0,0,1,(kind shl 1).toByte(),1)
        val params = nal(32) + nal(33) + nal(34)
        assertArrayEquals(params, decoderConfig(params + nal(19), true).csd.single())
        assertTrue(decoderConfig(nal(32) + nal(20), true).csd.isEmpty())
        assertFalse(decoderConfig(nal(1), true).keyframe)
    }
    @Test fun physicalKeyboardUsesWindowsVirtualKeys() {
        assertEquals(0x41, virtualKey(KeyEvent.KEYCODE_A))
        assertEquals(0xa3, virtualKey(KeyEvent.KEYCODE_CTRL_RIGHT))
        assertEquals(0x26, virtualKey(KeyEvent.KEYCODE_DPAD_UP))
        assertEquals(0x7c, virtualKey(KeyEvent.KEYCODE_F13))
        assertEquals(0x87, virtualKey(KeyEvent.KEYCODE_F24))
        // The numeric pad's operators and the keys above the arrows, as on the desktop client.
        assertEquals(listOf(0x6f, 0x6a, 0x6d, 0x6b, 0x6e), listOf(KeyEvent.KEYCODE_NUMPAD_DIVIDE,
            KeyEvent.KEYCODE_NUMPAD_MULTIPLY, KeyEvent.KEYCODE_NUMPAD_SUBTRACT, KeyEvent.KEYCODE_NUMPAD_ADD,
            KeyEvent.KEYCODE_NUMPAD_DOT).map(::virtualKey))
        assertEquals(listOf(0x90, 0x91, 0x13, 0x2c, 0x5d), listOf(KeyEvent.KEYCODE_NUM_LOCK,
            KeyEvent.KEYCODE_SCROLL_LOCK, KeyEvent.KEYCODE_BREAK, KeyEvent.KEYCODE_SYSRQ, KeyEvent.KEYCODE_MENU).map(::virtualKey))
        assertNull(virtualKey(KeyEvent.KEYCODE_VOLUME_UP))
    }
}
