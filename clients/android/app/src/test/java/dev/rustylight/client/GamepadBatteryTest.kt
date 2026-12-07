package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GamepadBatteryTest {
    @Test fun androidBatteryStatesMapToGameStreamReports() {
        // BatteryState: STATUS_CHARGING 2, DISCHARGING 3, NOT_CHARGING 4, FULL 5, UNKNOWN 1.
        assertEquals(3 to 40, gamepadBattery(true, 2, 0.4f))
        assertEquals(2 to 75, gamepadBattery(true, 3, 0.751f))
        assertEquals(4 to 100, gamepadBattery(true, 4, 1.2f))
        assertEquals(5 to 100, gamepadBattery(true, 5, 1f))
        assertEquals(0 to 255, gamepadBattery(true, 1, Float.NaN))
        assertNull(gamepadBattery(false, 3, 0.5f))
    }
}
