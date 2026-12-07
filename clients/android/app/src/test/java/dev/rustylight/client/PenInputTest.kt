package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Test

class PenInputTest {
    @Test fun releasingTheFallbackPenDoesNotReleaseAHeldMouseButton() {
        val edges = mutableListOf<Pair<Int, Boolean>>()
        val buttons = PointerButtons { button, down -> edges.add(button to down) }
        buttons.mouse(1)
        buttons.pen(1)
        buttons.touch(1)
        buttons.pen(0)
        buttons.touch(0)
        assertEquals(listOf(1 to true), edges)
        buttons.mouse(0)
        assertEquals(listOf(1 to true, 1 to false), edges)
    }

    @Test fun stylusAxesUseProtocolUnitsAndUnknownSentinels() {
        assertEquals(0.5f, penAxis(3f, 2f, 4f), 0f)
        assertEquals(0f, penAxis(Float.NaN), 0f)
        assertEquals(1f, penAxis(10f), 0f)
        assertEquals(315, penRotation(-0.7853982f))
        assertEquals(45, penTilt(0.7853982f))
        assertEquals(0xffff, penRotation(null))
        assertEquals(0xff, penTilt(null))
    }

    @Test fun contactEllipseIsScaledByBothViewportAxes() {
        val (major, minor) = penContactAreas(20f, 20f, 0f, 200, 100)
        assertEquals(0.1f, major, 0.0001f)
        assertEquals(0.2f, minor, 0.0001f)
        assertEquals(1f, penContactAreas(2000f, 20f, null, 200, 100).first, 0f)
    }
}
