package dev.rustylight.client

import java.util.concurrent.Executor
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.atomic.AtomicBoolean

/** Several producers share one queued drain. A wake during that drain schedules its successor. */
internal class SessionWake(private val worker: Executor, private val drain: () -> Unit) : Runnable {
    private val queued = AtomicBoolean()

    override fun run() {
        if (!queued.compareAndSet(false, true)) return
        try {
            worker.execute {
                queued.set(false)
                drain()
            }
        } catch (_: RejectedExecutionException) {
            queued.set(false)
        }
    }
}

/** The synchronous Java codec exposes no callback for a ready output buffer. */
internal class CodecDrainBudget {
    private var video = 0
    private var audio = 0
    private var lastInput: Long? = null

    fun queued(isVideo: Boolean, now: Long) {
        if (isVideo) video++ else audio++
        lastInput = now
    }

    fun output(isVideo: Boolean) {
        if (isVideo && video > 0) video--
        if (!isVideo && audio > 0) audio--
    }

    fun awaitingOutput(now: Long, pendingPcm: Boolean): Boolean =
        (video != 0 || audio != 0 || pendingPcm) &&
            lastInput?.let { withinDrainBudget(it, now) } == true
}

internal fun withinDrainBudget(start: Long, now: Long): Boolean = now - start in 0L until 48_000_000L
