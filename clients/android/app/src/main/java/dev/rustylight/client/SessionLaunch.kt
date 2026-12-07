package dev.rustylight.client

/**
 * Where the player's session stands. The player closes only at [ENDED]. `busy` and `streaming`
 * alone cannot tell "connecting" from "over": the activity asks for a launch on the main thread,
 * while the worker reports that it began only later, so for a moment both flags are false.
 */
internal enum class SessionPhase {
    IDLE, CONNECTING, STREAMING, ENDED;

    /** A launch failed. Once the stream is up, the error belongs to the stream, not the launch. */
    fun launchFailed() = if (this == CONNECTING) ENDED else this

    /** Allow a brief stop, such as an activity covering the player, to clear before suspending. */
    fun backgroundDelayMillis(): Long? = if (this == STREAMING) 750L else null
}

/** Rust may accept the host's launch before RTSP fails. Capture its authoritative state in both cases. */
internal inline fun launchWithSnapshot(start: () -> Unit, persist: () -> Unit) {
    try {
        start()
    } catch (startError: Exception) {
        try { persist() } catch (saveError: Exception) {
            val reported = IllegalStateException("Не удалось сохранить сеанс: ${saveError.message}", startError)
            reported.addSuppressed(saveError)
            throw reported
        }
        throw startError
    }
    persist()
}
