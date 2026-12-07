package dev.rustylight.client

internal sealed interface StreamInput {
    data class Key(val code: Int, val down: Boolean) : StreamInput
    data class Mouse(val dx: Int, val dy: Int) : StreamInput
    data class AbsoluteMouse(val x: Int, val y: Int, val width: Int, val height: Int) : StreamInput
    data class Button(val button: Int, val down: Boolean) : StreamInput
    data class Scroll(val amount: Int, val horizontal: Boolean) : StreamInput
    data class Text(val value: String) : StreamInput
    data class Pen(
        val action: Int, val tool: Int = 0, val buttons: Int = 0, val x: Float = 0f, val y: Float = 0f,
        val pressure: Float = 0f, val major: Float = 0f, val minor: Float = 0f,
        val rotation: Int = 0xffff, val tilt: Int = 0xff,
    ) : StreamInput
    data class Gamepad(
        val slot: Int, val buttons: Int, val lt: Int, val rt: Int,
        val lx: Int, val ly: Int, val rx: Int, val ry: Int,
    ) : StreamInput
    data class GamepadDisconnect(val slot: Int) : StreamInput
    data class GamepadArrival(
        val slot: Int, val kind: Int, val capabilities: Int, val supportedButtons: Int,
    ) : StreamInput
    /** GameStream battery state (0 unknown … 5 full) and percent, 255 when unknown. */
    data class GamepadBattery(val slot: Int, val state: Int, val percent: Int) : StreamInput
    data object Reset : StreamInput
}

/**
 * A controller battery (android.os.BatteryState: present, status, capacity 0–1 or NaN) as the
 * GameStream report Sunshine passes to its virtual pad; null when there is no battery.
 */
fun gamepadBattery(present: Boolean, status: Int, capacity: Float): Pair<Int, Int>? {
    if (!present) return null
    val state = when (status) {
        2 -> 3 // charging
        3 -> 2 // discharging
        4 -> 4 // plugged in, not charging
        5 -> 5 // full
        else -> 0
    }
    val percent = if (capacity.isNaN()) 255 else (capacity * 100).toInt().coerceIn(0, 100)
    return state to percent
}
