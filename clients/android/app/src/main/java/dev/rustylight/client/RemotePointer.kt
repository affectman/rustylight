package dev.rustylight.client

import android.view.KeyEvent
import kotlin.math.roundToInt

internal enum class RemoteKey(val dx: Int, val dy: Int) {
    UP(0, -1), DOWN(0, 1), LEFT(-1, 0), RIGHT(1, 0), OK(0, 0),
}

/** The remote role of a key: the four arrows and OK (some remotes send Enter for it). */
internal fun remoteKeyFor(code: Int): RemoteKey? = when (code) {
    KeyEvent.KEYCODE_DPAD_UP -> RemoteKey.UP
    KeyEvent.KEYCODE_DPAD_DOWN -> RemoteKey.DOWN
    KeyEvent.KEYCODE_DPAD_LEFT -> RemoteKey.LEFT
    KeyEvent.KEYCODE_DPAD_RIGHT -> RemoteKey.RIGHT
    KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> RemoteKey.OK
    else -> null
}

/**
 * Whether a key comes from a TV remote rather than a full keyboard, whose arrows and Enter stay
 * keys. `adb shell input dpad` and remote control apps inject through the virtual device with a
 * D-pad source; scrcpy forwards a computer keyboard through it with a keyboard source.
 */
internal fun fromRemote(alphabetic: Boolean, virtual: Boolean, keyboardSource: Boolean, dpadSource: Boolean): Boolean =
    if (virtual) dpadSource && !keyboardSource else !alphabetic

/**
 * A TV remote as the host's mouse. Arrows nudge the cursor and glide it, faster the longer they
 * are held; OK clicks when released, so that two presses reach the host as a double click at the
 * same spot, and a held OK right-clicks instead. Times are `SystemClock.uptimeMillis()`.
 */
internal class RemotePointer(
    private val move: (Int, Int) -> Unit,
    private val button: (Int, Boolean) -> Unit,
) {
    companion object {
        /** Speeds are for a 1080p stream; [scale] follows the stream height. */
        const val NUDGE_PX = 4f
        const val GLIDE_AFTER_MS = 150L
        const val START_PX_PER_S = 250f
        const val TOP_PX_PER_S = 1500f
        const val RAMP_MS = 900L
        /** Some IR remotes repeat a held arrow as presses and releases; the glide keeps its speed. */
        const val REPRESS_MS = 120L
        /** A frame that comes late moves at most this far, not in one jump. */
        const val MAX_STEP_MS = 50L
        const val LEFT_BUTTON = 1
        const val RIGHT_BUTTON = 3
    }

    var scale = 1f
    var longPressMs = 500L

    /** Held arrows and when their glide started. */
    private val held = LinkedHashMap<RemoteKey, Long>()
    /** Released arrows: when their glide started and when they were let go. */
    private val released = mutableMapOf<RemoteKey, Pair<Long, Long>>()
    private var lastTick: Long? = null
    private var restX = 0f
    private var restY = 0f
    private var okDown: Long? = null
    private var okLong = false

    /** A key's first press or its release; repeats of a held key are not passed in. */
    fun press(key: RemoteKey, down: Boolean, now: Long, canceled: Boolean = false) {
        if (key == RemoteKey.OK) {
            if (down) {
                if (okDown == null) { okDown = now; okLong = false }
            } else {
                val pressed = okDown != null
                okDown = null
                if (pressed && !okLong && !canceled) click(LEFT_BUTTON)
                okLong = false
            }
            return
        }
        if (down) {
            if (key in held) return
            if (held.isEmpty()) lastTick = now
            val previous = released.remove(key)
            if (previous != null && now - previous.second <= REPRESS_MS) held[key] = previous.first
            else {
                held[key] = now
                val step = (NUDGE_PX * scale).roundToInt().coerceAtLeast(1)
                move(key.dx * step, key.dy * step)
            }
        } else {
            val start = held.remove(key) ?: return
            released[key] = start to now
            if (held.isEmpty()) { lastTick = null; restX = 0f; restY = 0f }
        }
    }

    /** Advances the glide and the long press; true while more frames are needed. */
    fun tick(now: Long): Boolean {
        val pressed = okDown
        if (pressed != null && !okLong && now - pressed >= longPressMs) {
            okLong = true
            click(RIGHT_BUTTON)
        }
        if (held.isNotEmpty()) {
            val dt = (now - (lastTick ?: now)).coerceIn(0, MAX_STEP_MS) / 1000f
            lastTick = now
            var vx = 0f
            var vy = 0f
            for ((key, start) in held) {
                val speed = speed(now - start)
                vx += key.dx * speed
                vy += key.dy * speed
            }
            restX += vx * dt
            restY += vy * dt
            val x = restX.toInt()
            val y = restY.toInt()
            restX -= x
            restY -= y
            if (x != 0 || y != 0) move(x, y)
        }
        return held.isNotEmpty() || okDown != null && !okLong
    }

    /** Forgets held keys without clicking, as when the stream loses focus. */
    fun reset() {
        held.clear()
        released.clear()
        lastTick = null
        restX = 0f
        restY = 0f
        okDown = null
        okLong = false
    }

    private fun speed(heldMs: Long): Float {
        if (heldMs < GLIDE_AFTER_MS) return 0f
        val ramp = ((heldMs - GLIDE_AFTER_MS).toFloat() / RAMP_MS).coerceAtMost(1f)
        return (START_PX_PER_S + (TOP_PX_PER_S - START_PX_PER_S) * ramp) * scale
    }

    private fun click(id: Int) {
        button(id, true)
        button(id, false)
    }
}
