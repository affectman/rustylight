package dev.rustylight.client

import android.view.Surface

internal class StreamInterrupted(message: String) : IllegalStateException(message)
internal class NativeMediaFailure(message: String) : IllegalStateException(message)
internal open class HostRejected(message: String) : IllegalStateException(message)
internal class PairingRequired(message: String) : HostRejected(message)
internal class TrustChanged(message: String) : HostRejected(message)

internal object Native {
    init { System.loadLibrary("rustylight_android") }
    external fun init(state: ByteArray?)
    external fun snapshot(): ByteArray
    /** [snapshot] laid over a profile another writer saved since: theirs, with this session's record. */
    external fun snapshotOver(newer: ByteArray): ByteArray
    external fun command(request: String): String
    /**
     * Hands a session report to the saved computer [hostId] with a client read from [profile];
     * "sent", or "unsupported" when that computer does not keep reports. Not the session's
     * client: call it from a launcher thread while no stream runs.
     */
    external fun sendSessionReport(profile: ByteArray, hostId: String, report: ByteArray): String
    /** After every connect: wakes the executor for stream events, and points input at the new stream. */
    external fun setStreamWake(wake: Runnable)
    external fun pump(output: MediaPipeline, mediaHandle: Long): Boolean
    external fun createMedia(surface: Surface, name: String, mime: String, profile: IntArray, wake: Runnable): Long
    /** Video and audio go from the stream's receiving threads straight to the native pipeline,
     *  and decoded frames to the screen from the codec's callback; [pump] then carries the rest. */
    external fun attachMediaSinks(mediaHandle: Long, output: MediaPipeline)
    external fun startMediaVsync(mediaHandle: Long)
    external fun drainMedia(mediaHandle: Long): Boolean
    external fun mediaStat(mediaHandle: Long, kind: Int): Long
    /** The output format the native decoder announced last, as the system prints it. */
    external fun mediaOutputFormat(mediaHandle: Long): String?
    external fun closeMedia(mediaHandle: Long)
    external fun sendMicrophone(samples: ShortArray)
    private external fun inputKey(code: Int, down: Boolean)
    private external fun inputMouse(dx: Int, dy: Int)
    private external fun inputAbsoluteMouse(x: Int, y: Int, width: Int, height: Int)
    private external fun inputButton(button: Int, down: Boolean)
    private external fun inputScroll(amount: Int, horizontal: Boolean)
    private external fun inputText(value: String)
    private external fun inputPen(action: Int, tool: Int, buttons: Int, x: Float, y: Float,
        pressure: Float, major: Float, minor: Float, rotation: Int, tilt: Int)
    private external fun inputGamepad(slot: Int, buttons: Int, lt: Int, rt: Int, lx: Int, ly: Int, rx: Int, ry: Int)
    private external fun inputGamepadDisconnect(slot: Int)
    private external fun inputGamepadArrival(slot: Int, kind: Int, capabilities: Int, supportedButtons: Int)
    private external fun inputGamepadBattery(slot: Int, state: Int, percent: Int)
    private external fun inputReset()

    /** Any thread may call this, unlike the rest of [Native]: input goes to the stream set by [setStreamWake]. */
    fun sendInput(input: StreamInput) {
        when (input) {
            is StreamInput.Key -> inputKey(input.code, input.down)
            is StreamInput.Mouse -> inputMouse(input.dx, input.dy)
            is StreamInput.AbsoluteMouse -> inputAbsoluteMouse(input.x, input.y, input.width, input.height)
            is StreamInput.Button -> inputButton(input.button, input.down)
            is StreamInput.Scroll -> inputScroll(input.amount, input.horizontal)
            is StreamInput.Text -> inputText(input.value)
            is StreamInput.Pen -> inputPen(input.action, input.tool, input.buttons, input.x, input.y,
                input.pressure, input.major, input.minor, input.rotation, input.tilt)
            is StreamInput.Gamepad -> inputGamepad(input.slot, input.buttons, input.lt, input.rt,
                input.lx, input.ly, input.rx, input.ry)
            is StreamInput.GamepadDisconnect -> inputGamepadDisconnect(input.slot)
            is StreamInput.GamepadArrival -> inputGamepadArrival(input.slot, input.kind, input.capabilities, input.supportedButtons)
            is StreamInput.GamepadBattery -> inputGamepadBattery(input.slot, input.state, input.percent)
            StreamInput.Reset -> inputReset()
        }
    }
    external fun close()
    /** Returns whether the launcher received the result. A normal end has no error. */
    external fun sessionFinished(id: Long, error: String?): Boolean
    /** System back for the launcher; it closes the activity itself when there is nothing to go back to. */
    external fun launcherBack()
    /** Remote buttons which Android's Slint backend leaves unhandled. */
    external fun launcherKey(command: Int)
}
