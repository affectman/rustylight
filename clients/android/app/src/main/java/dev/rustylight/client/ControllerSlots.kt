package dev.rustylight.client

internal fun mappedPadButton(mask: Int, swapFaceButtons: Boolean): Int {
    if (!swapFaceButtons) return mask
    return when (mask) {
        0x1000 -> 0x2000
        0x2000 -> 0x1000
        0x4000 -> 0x8000
        0x8000 -> 0x4000
        else -> mask
    }
}

internal class ControllerSlots(capacity: Int) {
    private val devices = arrayOfNulls<Int>(capacity)

    fun slotFor(device: Int): Int? {
        val existing = devices.indexOf(device)
        if (existing >= 0) return existing
        val free = devices.indexOf(null)
        if (free < 0) return null
        devices[free] = device
        return free
    }

    fun remove(device: Int): Int? {
        val slot = devices.indexOf(device)
        if (slot < 0) return null
        devices[slot] = null
        return slot
    }

    fun deviceFor(slot: Int): Int? = devices.getOrNull(slot)
}
