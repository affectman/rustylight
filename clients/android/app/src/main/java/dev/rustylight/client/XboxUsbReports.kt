package dev.rustylight.client

internal enum class XboxUsbFamily(val capabilities: Int) {
    XUSB(0x03),
    GIP(0x07);

    val kind: Int get() = 1
    val supportedButtons: Int get() = 0xF7FF

    companion object {
        private val xusbVendors = setOf(0x0079, 0x044f, 0x045e, 0x046d, 0x056e, 0x06a3, 0x0738,
            0x07ff, 0x0e6f, 0x0f0d, 0x1038, 0x11c9, 0x1209, 0x12ab, 0x1430, 0x146b, 0x1532,
            0x15e4, 0x162e, 0x1689, 0x1949, 0x1bad, 0x20d6, 0x24c6, 0x2dc8, 0x2f24)
        private val gipVendors = setOf(0x045e, 0x0738, 0x0e6f, 0x0f0d, 0x1532, 0x20d6, 0x24c6, 0x2dc8, 0x2e24)

        fun identify(vendor: Int, interfaceClass: Int, subclass: Int, protocol: Int): XboxUsbFamily? = when {
            interfaceClass != 255 -> null
            subclass == 93 && protocol == 1 && vendor in xusbVendors -> XUSB
            subclass == 71 && protocol == 208 && vendor in gipVendors -> GIP
            else -> null
        }
    }
}

internal data class XboxUsbState(
    val buttons: Int = 0,
    val lt: Int = 0,
    val rt: Int = 0,
    val lx: Int = 0,
    val ly: Int = 0,
    val rx: Int = 0,
    val ry: Int = 0,
)

internal data class XboxUsbMotors(val low: Int = 0, val high: Int = 0, val left: Int = 0, val right: Int = 0)
internal data class XboxUsbUpdate(val state: XboxUsbState?, val reply: ByteArray? = null)

/** Translates the vendor-specific wired Xbox reports into GameStream controller state. */
internal class XboxUsbReports(private val family: XboxUsbFamily) {
    private var last: XboxUsbState? = null
    private var guide = 0
    private var sequence = 0

    fun read(report: ByteArray, size: Int): XboxUsbUpdate? {
        if (size !in 1..report.size) return null
        return when (family) {
            XboxUsbFamily.XUSB -> readXusb(report, size)
            XboxUsbFamily.GIP -> readGip(report, size)
        }
    }

    private fun readXusb(report: ByteArray, size: Int): XboxUsbUpdate? {
        if (size < 14 || report.u8(0) != 0 || report.u8(1) !in 14..size) return null
        val buttons = report.u8(2) or ((report.u8(3) and 0xf7) shl 8)
        return update(readSticks(report, 6, buttons, report.u8(4), report.u8(5)))
    }

    private fun readGip(report: ByteArray, size: Int): XboxUsbUpdate? {
        if (size < 4) return null
        val options = report.u8(1)
        val length = report.u8(3)
        // Wired input uses client zero and a single, unfragmented report with a four-byte header.
        if (options and 0xcf != 0 || length > 127 || length > size - 4) return null
        return when (report.u8(0)) {
            0x20 -> {
                if (length < 14) return null
                val face = report.u8(4)
                val pad = report.u8(5)
                val menuAndView = (face and 0x0c) shl 2
                val shoulders = (pad and 0x30) shl 4
                val buttons = ((face and 0xf0) shl 8) or menuAndView or shoulders or (pad and 0xcf) or guide
                update(readSticks(report, 10, buttons, trigger(report.u16(6)), trigger(report.u16(8))))
            }
            0x07 -> {
                if (length < 1) return null
                guide = if (report.u8(4) and 1 != 0) 0x0400 else 0
                val state = last ?: XboxUsbState()
                val reply = if (options == 0x30) {
                    gip(0x01, 0x20, bytes(0, 0x07, 0x20, 2, 0, 0, 0, 0, 0), number = report.u8(2))
                } else null
                update(state.copy(buttons = (state.buttons and 0x0400.inv()) or guide), reply)
            }
            else -> null
        }
    }

    private fun update(state: XboxUsbState, reply: ByteArray? = null): XboxUsbUpdate? {
        val changed = state != last
        last = state
        return if (changed || reply != null) XboxUsbUpdate(state.takeIf { changed }, reply) else null
    }

    // Wired XUSB and GIP reports carry Y with "up" positive, as XInput and GameStream do (Linux
    // xpad inverts it only because its input layer counts down), so no axis is flipped here.
    private fun readSticks(packet: ByteArray, offset: Int, buttons: Int, lt: Int, rt: Int): XboxUsbState {
        fun axis(index: Int) = packet.u16(index).toShort().toInt()
        return XboxUsbState(buttons, lt, rt, axis(offset), axis(offset + 2), axis(offset + 4), axis(offset + 6))
    }

    fun initialization(vendor: Int, product: Int, player: Int): List<ByteArray> {
        if (family == XboxUsbFamily.XUSB) return listOf(bytes(1, 3, 2 + player % 4))
        return buildList {
            if ((vendor == 0x0e6f && product == 0x0165) || (vendor == 0x0f0d && product == 0x0067)) {
                add(gip(0x01, 0x20, bytes(0, 4, 0x20, 0x3a, 0, 0, 0, 0x80, 0)))
            }
            add(gip(0x05, 0x20, bytes(0)))
            if (vendor == 0x045e && product in setOf(0x02ea, 0x02fe, 0x0b00, 0x0b05, 0x0b12, 0x0b13)) {
                // These firmware versions require a power-mode report carrying this advertised length.
                add(gip(0x05, 0x20, bytes(6), length = 15))
            }
            if (vendor == 0x0e6f) {
                add(gip(0x0a, 0x20, bytes(0, 1, 0x14)))
                add(gip(0x06, 0x20, bytes(1, 0)))
            }
            if (vendor == 0x24c6 && product in setOf(0x541a, 0x542a, 0x543a)) {
                add(gip(0x09, 0, bytes(0, 15, 0, 0, 29, 29, 255, 0, 0)))
                add(gip(0x09, 0, bytes(0, 15, 0, 0, 0, 0, 0, 0, 0)))
            }
        }
    }

    fun rumble(motors: XboxUsbMotors): ByteArray {
        fun intensity(value: Int, max: Int) = (value.coerceIn(0, 65535) * max + 32767) / 65535
        return when (family) {
            XboxUsbFamily.XUSB -> bytes(0, 8, 0, intensity(motors.low, 255), intensity(motors.high, 255), 0, 0, 0)
            XboxUsbFamily.GIP -> gip(0x09, 0, bytes(0, 15, intensity(motors.left, 100), intensity(motors.right, 100),
                intensity(motors.low, 100), intensity(motors.high, 100), 255, 0, 255))
        }
    }

    private fun gip(command: Int, flags: Int, data: ByteArray, length: Int = data.size, number: Int = sequence++ and 255) =
        bytes(command, flags, number, length) + data

    private fun trigger(value: Int) = (value.coerceAtMost(1023) * 255 + 511) / 1023
    private fun ByteArray.u8(offset: Int) = this[offset].toInt() and 255
    private fun ByteArray.u16(offset: Int) = u8(offset) or (u8(offset + 1) shl 8)
    private fun bytes(vararg values: Int) = ByteArray(values.size) { values[it].toByte() }
}
