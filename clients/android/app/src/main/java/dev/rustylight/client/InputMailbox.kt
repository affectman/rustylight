package dev.rustylight.client

internal data class PendingInput(val epoch: Long, val input: StreamInput)

/** UI producers never wait for RTSP or HTTPS. Old views retain the previous epoch until recomposed. */
internal class InputMailbox(private val capacity: Int = 128) {
    private val pending = ArrayDeque<PendingInput>()
    private var generation = 0L
    private var enabled = false
    private var blocked = false
    init { require(capacity >= 2) }

    @Synchronized fun close() { enabled = false; pending.clear() }
    @Synchronized fun open(): Long {
        pending.clear(); generation++; enabled = true
        return generation
    }
    @Synchronized fun accepts(epoch: Long) = enabled && epoch == generation
    @Synchronized fun blockInput(block: Boolean) {
        if (blocked == block) return
        blocked = block
        if (block) resetQueue(discardText = true)
    }
    @Synchronized fun reset(epoch: Long? = null) {
        if (epoch != null && !accepts(epoch)) return
        resetQueue(discardText = blocked)
    }
    private fun resetQueue(discardText: Boolean) {
        // An explicit IME submission can move focus back to the game before the worker drains it.
        pending.removeAll { discardText || it.input !is StreamInput.Text }
        if (enabled) pending.addFirst(PendingInput(generation, StreamInput.Reset))
    }
    @Synchronized fun offer(epoch: Long, input: StreamInput) {
        if (blocked || !accepts(epoch)) return
        val previous = pending.lastOrNull()?.input
        val next = if (input is StreamInput.Mouse && previous is StreamInput.Mouse) {
            pending.removeLast()
            StreamInput.Mouse(
                (previous.dx + input.dx).coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()),
                (previous.dy + input.dy).coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()),
            )
        } else input
        // Once the buffer overflows, discard old deltas and explicitly release all remote controls.
        if (pending.size >= capacity) resetQueue(discardText = true)
        pending.addLast(PendingInput(epoch, next))
    }
    @Synchronized fun next(): PendingInput? = pending.removeFirstOrNull()
}
