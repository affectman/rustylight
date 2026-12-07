package dev.rustylight.client

internal sealed interface StreamRequest {
    data class Direct(val address: String, val app: Int, val mode: String, val overrides: String) : StreamRequest
    data class Shortcut(val token: String) : StreamRequest

    fun savedState(): ArrayList<String> = when (this) {
        is Direct -> arrayListOf("direct", address, app.toString(), mode, overrides)
        is Shortcut -> arrayListOf("shortcut", token)
    }

    companion object {
        private fun restoredMode(mode: String) = if (mode == "takeover" || mode.startsWith("switch:")) "resume" else mode

        fun restore(state: List<String>?): StreamRequest? = when {
            // After process death the session may belong to another device by now, or the app it
            // replaced may be running again: only resuming is safe without asking.
            state?.size == 5 && state[0] == "direct" -> state[2].toIntOrNull()?.let { app ->
                Direct(state[1], app, restoredMode(state[3]), state[4])
            }
            state?.size == 2 && state[0] == "shortcut" -> Shortcut(state[1])
            else -> null
        }
    }
}
