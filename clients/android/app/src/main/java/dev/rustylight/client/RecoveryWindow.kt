package dev.rustylight.client

/** Deadlines are monotonic milliseconds. Failures never extend the host resume window. */
internal class RecoveryWindow {
    private var deadline = 0L
    private var retryAt = 0L
    private var backoff = 400L
    fun failed(now: Long) {
        if (deadline == 0L) { deadline = now + 60_000; backoff = 400L }
        retryAt = now + backoff
        backoff = (backoff * 2).coerceAtMost(4000L)
    }
    fun canRetry(now: Long) = deadline != 0L && now >= retryAt && now < deadline
    fun expired(now: Long) = deadline != 0L && now >= deadline
    fun reset() { deadline = 0L }
}
