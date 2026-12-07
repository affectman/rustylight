package dev.rustylight.client

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin

internal object PenAction {
    const val HOVER = 0
    const val DOWN = 1
    const val UP = 2
    const val MOVE = 3
    const val CANCEL = 4
    const val BUTTONS = 5
    const val LEAVE = 6
    const val CANCEL_ALL = 7
}

internal fun penAxis(value: Float, min: Float = 0f, max: Float = 1f): Float =
    if (value.isFinite() && max > min) ((value - min) / (max - min)).coerceIn(0f, 1f) else 0f

internal fun penRotation(orientation: Float?): Int = orientation?.takeIf { it.isFinite() }
    ?.let { Math.toDegrees(it.toDouble()).toInt().mod(360) } ?: 0xffff

internal fun penTilt(inclination: Float?): Int = inclination?.takeIf { it.isFinite() }
    ?.let { Math.toDegrees(it.toDouble()).toInt().coerceIn(0, 90) } ?: 0xff

internal fun penContactExtent(pixels: Float, orientation: Double, width: Int, height: Int): Float =
    penAxis(hypot(abs(pixels * cos(orientation)) / width.coerceAtLeast(1),
        abs(pixels * sin(orientation)) / height.coerceAtLeast(1)).toFloat())

internal fun penContactAreas(major: Float, minor: Float, orientation: Float?, width: Int, height: Int): Pair<Float, Float> {
    val angle = orientation?.takeIf { it.isFinite() }?.toDouble() ?: PI / 4
    return penContactExtent(major, angle, width, height) to penContactExtent(minor, angle + PI / 2, width, height)
}

internal class PointerButtons(private val emit: (Int, Boolean) -> Unit) {
    private var mouse = 0
    private var pen = 0
    private var touch = 0

    fun mouse(buttons: Int) = update(mouse = buttons)
    fun pen(buttons: Int) = update(pen = buttons)
    fun touch(buttons: Int) = update(touch = buttons)
    fun forget() { mouse = 0; pen = 0; touch = 0 }

    private fun update(mouse: Int = this.mouse, pen: Int = this.pen, touch: Int = this.touch) {
        val previous = this.mouse or this.pen or this.touch
        val current = mouse or pen or touch
        this.mouse = mouse; this.pen = pen; this.touch = touch
        for (index in 0..4) {
            val bit = 1 shl index
            if ((current xor previous) and bit != 0) emit(index + 1, current and bit != 0)
        }
    }
}
