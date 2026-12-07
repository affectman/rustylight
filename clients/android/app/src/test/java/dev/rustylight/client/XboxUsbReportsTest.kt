package dev.rustylight.client

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class XboxUsbReportsTest {
    @Test fun focusLossStopsClaimsWhileKeepingPermissionReceiverActive() {
        val focused = XboxUsbBinding.forWindow(active = true, focused = true)
        assertTrue(focused.receivesEvents)
        assertTrue(focused.canClaim)

        val permissionDialog = XboxUsbBinding.forWindow(active = true, focused = false)
        assertTrue(permissionDialog.receivesEvents)
        assertFalse(permissionDialog.canClaim)
        assertEquals(focused, XboxUsbBinding.forWindow(active = true, focused = true))

        val detached = XboxUsbBinding.forWindow(active = false, focused = true)
        assertFalse(detached.receivesEvents)
        assertFalse(detached.canClaim)
    }

    @Test fun nativeAndUsbControllerSlotsRemainIsolated() {
        val slots = ControllerSlots(16)
        assertEquals(0, slots.slotFor(1))
        assertEquals(1, slots.slotFor(Int.MIN_VALUE))
        assertEquals(1, slots.remove(Int.MIN_VALUE))
        assertEquals(1, slots.deviceFor(0))
        assertNull(slots.deviceFor(1))
    }

    @Test fun detectsOnlySupportedXboxInterfaces() {
        assertEquals(XboxUsbFamily.XUSB, XboxUsbFamily.identify(0x045e, 255, 93, 1))
        assertEquals(XboxUsbFamily.GIP, XboxUsbFamily.identify(0x20d6, 255, 71, 208))
        assertNull(XboxUsbFamily.identify(0x045e, 255, 93, 129))
        assertNull(XboxUsbFamily.identify(0x045e, 3, 71, 208))
        assertNull(XboxUsbFamily.identify(0x1234, 255, 71, 208))
    }

    @Test fun wired360ReadsButtonsAndAnalogExtremes() {
        val reports = XboxUsbReports(XboxUsbFamily.XUSB)
        val input = bytes(0, 20, 0x99, 0x97, 255, 128, 0, 128, 0, 128, 255, 127, 255, 127) + ByteArray(6)
        val state = reports.read(input, input.size)?.state
        // Raw report Y is already "up" positive: left stick down-left, right stick up-right.
        assertEquals(XboxUsbState(0x9799, 255, 128, -32768, -32768, 32767, 32767), state)
        assertNull(reports.read(input, input.size))
        assertNull(reports.read(input, 13))
        assertNull(reports.read(input, input.size + 1))
        val nonState = input.copyOf().apply { this[0] = 1 }
        assertNull(reports.read(nonState, nonState.size))
    }

    @Test fun gipKeepsGuideAcrossStateReportsAndAcksRetransmissions() {
        val reports = XboxUsbReports(XboxUsbFamily.GIP)
        val press = bytes(7, 0x30, 42, 1, 1)
        val guide = reports.read(press, press.size)!!
        assertEquals(0x0400, guide.state?.buttons)
        assertArrayEquals(bytes(1, 0x20, 42, 9, 0, 7, 0x20, 2, 0, 0, 0, 0, 0), guide.reply)
        assertNull(reports.read(press, press.size)?.state)
        assertArrayEquals(guide.reply, reports.read(press, press.size)?.reply)
        val pad = bytes(0x20, 0, 43, 14, 0x34, 0xdd, 0xff, 3, 0, 2, 1, 0, 1, 0, 255, 255, 255, 255)
        assertEquals(XboxUsbState(0x35dd, 255, 128, 1, 1, -1, -1), reports.read(pad, pad.size)?.state)
        assertNull(reports.read(pad, pad.size - 1))
        val release = bytes(7, 0, 44, 1, 0)
        assertEquals(0x31dd, reports.read(release, release.size)?.state?.buttons)
    }

    @Test fun pushingTheStickUpGivesPositiveYLikeEveryOtherInputPath() {
        // StreamView negates Android's AXIS_Y (down positive) and the desktop negates SDL's; the USB
        // path must agree with them: full up on both sticks is +32767.
        val up = bytes(0, 20, 0, 0, 0, 0, 0, 0, 255, 127, 0, 0, 255, 127) + ByteArray(6)
        val state = XboxUsbReports(XboxUsbFamily.XUSB).read(up, up.size)?.state
        assertEquals(32767, state?.ly)
        assertEquals(32767, state?.ry)
    }

    @Test fun declaredLengthsMustFitTheTransferAndPaddingIsAccepted() {
        val xusb = bytes(0, 20) + ByteArray(18)
        assertNull(XboxUsbReports(XboxUsbFamily.XUSB).read(xusb, size = 14))
        assertNotNull(XboxUsbReports(XboxUsbFamily.XUSB).read(xusb + ByteArray(4), size = 24)?.state)

        val gip = bytes(0x20, 0, 1, 18) + ByteArray(14)
        assertNull(XboxUsbReports(XboxUsbFamily.GIP).read(gip, gip.size))
        val padded = bytes(0x20, 0, 1, 14) + ByteArray(18)
        assertNotNull(XboxUsbReports(XboxUsbFamily.GIP).read(padded, padded.size)?.state)

        val truncatedGuide = bytes(7, 0x30, 2, 2, 1)
        assertNull(XboxUsbReports(XboxUsbFamily.GIP).read(truncatedGuide, truncatedGuide.size))
        val paddedGuide = bytes(7, 0x30, 2, 1, 1, 0, 0)
        val guide = XboxUsbReports(XboxUsbFamily.GIP).read(paddedGuide, paddedGuide.size)
        assertEquals(0x0400, guide?.state?.buttons)
        assertNotNull(guide?.reply)
    }

    @Test fun otherGipClientsAndChunkedReportsAreIgnored() {
        for (options in listOf(0x01, 0x40, 0x80, 0xc0)) {
            val input = bytes(0x20, options, 1, 14) + ByteArray(14)
            val guide = bytes(7, options or 0x30, 2, 1, 1)
            val reports = XboxUsbReports(XboxUsbFamily.GIP)
            assertNull(reports.read(input, input.size))
            assertNull(reports.read(guide, guide.size))
        }
        val multiByteLength = bytes(0x20, 0, 1, 0x8e, 0) + ByteArray(135)
        assertNull(XboxUsbReports(XboxUsbFamily.GIP).read(multiByteLength, multiByteLength.size))
    }

    @Test fun outputsUseIndependentSequencesAndMotorRanges() {
        val gip = XboxUsbReports(XboxUsbFamily.GIP)
        val power = gip.initialization(0x045e, 0x0b12, 0)
        assertEquals(2, power.size)
        assertArrayEquals(bytes(5, 0x20, 0, 1, 0), power.first())
        assertArrayEquals(bytes(5, 0x20, 1, 15, 6), power.last())
        assertArrayEquals(bytes(9, 0, 2, 9, 0, 15, 0, 100, 100, 50, 255, 0, 255),
            gip.rumble(XboxUsbMotors(65535, 32768, 0, 65535)))
        assertArrayEquals(bytes(9, 0, 3, 9, 0, 15, 0, 0, 0, 0, 255, 0, 255),
            gip.rumble(XboxUsbMotors()))

        val xusb = XboxUsbReports(XboxUsbFamily.XUSB)
        assertArrayEquals(bytes(1, 3, 3), xusb.initialization(0x045e, 0x028e, 5).single())
        assertArrayEquals(bytes(0, 8, 0, 255, 128, 0, 0, 0), xusb.rumble(XboxUsbMotors(65535, 32768)))
        assertTrue(XboxUsbFamily.GIP.capabilities and 4 != 0)
        assertEquals(0, XboxUsbFamily.XUSB.capabilities and 4)
    }

    private fun bytes(vararg values: Int) = ByteArray(values.size) { values[it].toByte() }
}
