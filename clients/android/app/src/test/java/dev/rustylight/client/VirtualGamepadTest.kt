package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class VirtualGamepadTest {
    @Test fun releasingOneControlKeepsOtherButtonsAndSticks() {
        val state = VirtualPadState().button(0x1000, true)
            .button(0x100, true).stick(false, 1f, -1f).button(0x1000, false)
        assertEquals(0x100, state.buttons)
        assertTrue(state.rx in 23169..23171)
        assertEquals(state.rx, state.ry)
        assertEquals(VirtualPadState(buttons = 0x100), state.stick(false, 0f, 0f))
    }

    @Test fun physicalLayoutSwapChangesOnlyFaceButtons() {
        assertEquals(0x2000, mappedPadButton(0x1000, true))
        assertEquals(0x4000, mappedPadButton(0x8000, true))
        assertEquals(0x10, mappedPadButton(0x10, true))
        assertEquals(0x1000, mappedPadButton(0x1000, false))
    }
}
