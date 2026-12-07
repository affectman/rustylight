package dev.rustylight.client

import org.junit.Assert.*
import org.junit.Test

class ControllerSlotsTest {
    @Test fun removingOneControllerDoesNotChangeOtherSlots() {
        val slots = ControllerSlots(2)
        assertEquals(0, slots.slotFor(88))
        assertEquals(1, slots.slotFor(99))
        assertNull(slots.slotFor(100))
        assertEquals(0, slots.remove(88))
        assertEquals(1, slots.slotFor(99))
        assertEquals(0, slots.slotFor(100))
    }
}
