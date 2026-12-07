package dev.rustylight.client

import android.content.Context
import android.hardware.input.InputManager
import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.util.Log
import android.view.*
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

internal fun virtualKey(code: Int): Int? = when (code) {
    in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> 0x41 + code - KeyEvent.KEYCODE_A
    in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> 0x30 + code - KeyEvent.KEYCODE_0
    in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> 0x70 + code - KeyEvent.KEYCODE_F1
    in KeyEvent.KEYCODE_F13..KeyEvent.KEYCODE_F24 -> 0x7c + code - KeyEvent.KEYCODE_F13
    in KeyEvent.KEYCODE_NUMPAD_0..KeyEvent.KEYCODE_NUMPAD_9 -> 0x60 + code - KeyEvent.KEYCODE_NUMPAD_0
    KeyEvent.KEYCODE_SPACE -> 0x20
    KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER, KeyEvent.KEYCODE_DPAD_CENTER -> 0x0d
    KeyEvent.KEYCODE_ESCAPE -> 0x1b; KeyEvent.KEYCODE_DEL -> 0x08; KeyEvent.KEYCODE_FORWARD_DEL -> 0x2e
    KeyEvent.KEYCODE_TAB -> 0x09; KeyEvent.KEYCODE_SHIFT_LEFT -> 0xa0; KeyEvent.KEYCODE_SHIFT_RIGHT -> 0xa1
    KeyEvent.KEYCODE_CTRL_LEFT -> 0xa2; KeyEvent.KEYCODE_CTRL_RIGHT -> 0xa3
    KeyEvent.KEYCODE_ALT_LEFT -> 0xa4; KeyEvent.KEYCODE_ALT_RIGHT -> 0xa5
    KeyEvent.KEYCODE_META_LEFT -> 0x5b; KeyEvent.KEYCODE_META_RIGHT -> 0x5c
    KeyEvent.KEYCODE_DPAD_UP -> 0x26; KeyEvent.KEYCODE_DPAD_DOWN -> 0x28
    KeyEvent.KEYCODE_DPAD_LEFT -> 0x25; KeyEvent.KEYCODE_DPAD_RIGHT -> 0x27
    KeyEvent.KEYCODE_MOVE_HOME -> 0x24; KeyEvent.KEYCODE_MOVE_END -> 0x23
    KeyEvent.KEYCODE_PAGE_UP -> 0x21; KeyEvent.KEYCODE_PAGE_DOWN -> 0x22
    KeyEvent.KEYCODE_INSERT -> 0x2d; KeyEvent.KEYCODE_CAPS_LOCK -> 0x14
    KeyEvent.KEYCODE_MINUS -> 0xbd; KeyEvent.KEYCODE_EQUALS -> 0xbb; KeyEvent.KEYCODE_COMMA -> 0xbc
    KeyEvent.KEYCODE_PERIOD -> 0xbe; KeyEvent.KEYCODE_SLASH -> 0xbf; KeyEvent.KEYCODE_BACKSLASH -> 0xdc
    KeyEvent.KEYCODE_LEFT_BRACKET -> 0xdb; KeyEvent.KEYCODE_RIGHT_BRACKET -> 0xdd
    KeyEvent.KEYCODE_APOSTROPHE -> 0xde; KeyEvent.KEYCODE_SEMICOLON -> 0xba; KeyEvent.KEYCODE_GRAVE -> 0xc0
    // The rest of a full keyboard, as the desktop client maps it.
    KeyEvent.KEYCODE_NUMPAD_DIVIDE -> 0x6f; KeyEvent.KEYCODE_NUMPAD_MULTIPLY -> 0x6a
    KeyEvent.KEYCODE_NUMPAD_SUBTRACT -> 0x6d; KeyEvent.KEYCODE_NUMPAD_ADD -> 0x6b; KeyEvent.KEYCODE_NUMPAD_DOT -> 0x6e
    KeyEvent.KEYCODE_NUM_LOCK -> 0x90; KeyEvent.KEYCODE_SCROLL_LOCK -> 0x91; KeyEvent.KEYCODE_BREAK -> 0x13
    KeyEvent.KEYCODE_SYSRQ -> 0x2c; KeyEvent.KEYCODE_MENU -> 0x5d
    else -> null
}

private val padButtons = mapOf(
    KeyEvent.KEYCODE_DPAD_UP to 1, KeyEvent.KEYCODE_DPAD_DOWN to 2,
    KeyEvent.KEYCODE_DPAD_LEFT to 4, KeyEvent.KEYCODE_DPAD_RIGHT to 8,
    KeyEvent.KEYCODE_BUTTON_START to 0x10, KeyEvent.KEYCODE_BUTTON_SELECT to 0x20,
    KeyEvent.KEYCODE_BUTTON_THUMBL to 0x40, KeyEvent.KEYCODE_BUTTON_THUMBR to 0x80,
    KeyEvent.KEYCODE_BUTTON_L1 to 0x100, KeyEvent.KEYCODE_BUTTON_R1 to 0x200,
    KeyEvent.KEYCODE_BUTTON_MODE to 0x400, KeyEvent.KEYCODE_BUTTON_A to 0x1000,
    KeyEvent.KEYCODE_BUTTON_B to 0x2000, KeyEvent.KEYCODE_BUTTON_X to 0x4000,
    KeyEvent.KEYCODE_BUTTON_Y to 0x8000,
)

/** How long one rumble level is held; the desktop client holds it for the same 30 s. */
private const val RUMBLE_HOLD_MS = 30_000L

internal class StreamView(context: Context, private val model: SessionModel) :
    SurfaceView(context), SurfaceHolder.Callback, InputManager.InputDeviceListener {
    private val inputs = context.getSystemService(Context.INPUT_SERVICE) as InputManager
    private var lastX = 0f; private var lastY = 0f
    private var mouseX: Float? = null; private var mouseY = 0f
    private var travel = 0.0; private var multi = false; private var held = false
    private data class Pad(
        var buttons: Int = 0, var hat: Int = 0, var lt: Int = 0, var rt: Int = 0,
        var lx: Int = 0, var ly: Int = 0, var rx: Int = 0, var ry: Int = 0,
    )
    private var slots = ControllerSlots(1)
    var padDeadzone = 0.07f
    var swapPadFaceButtons = false
    var usbXboxOverride = false
    private var maxControllers = 1
    private val pads = mutableMapOf<Int, Pad>()
    /** Per slot: when the battery was last looked at and the report the host has. */
    private val batteries = mutableMapOf<Int, Pair<Long, Pair<Int, Int>?>>()
    private var inputEpoch = 0L
    private var inputEnabled = false
    private var directPointer = false
    private var nativePen = false
    private var penContact: Int? = null
    private var penTracked = false
    private var suppressFingerGesture = false
    private var fallbackPenTip = 0
    private val pointerButtons = PointerButtons(::button)
    private var grabInput = true
    private var cursorVisible = false
    var showKeyboard: () -> Unit = {}
    var disconnect: () -> Unit = {}
    private var lastShortcut = KeyEvent.KEYCODE_UNKNOWN
    private var maxFingers = 0
    private var directTouch = false
    private val vibrating = mutableSetOf<Vibrator>()
    private val rumbleCallback: (Int, Int, Int) -> Unit = ::rumble
    private val triggerRumbleCallback: (Int, Int, Int) -> Unit = ::triggerRumble
    private val xboxUsb = XboxUsbInput(context, ::usbPadState, ::onInputDeviceRemoved, ::onInputDeviceRemoved)
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val holdTask = Runnable { if (inputEnabled && !multi && travel <= slop) { held = true; pointerButtons.touch(1) } }
    /** A TV remote's arrows and OK drive the host cursor instead of arrow keys and Enter. */
    var remoteCursor = false
        set(value) { if (field != value) { field = value; stopRemote() } }
    var remoteScale: Float
        get() = remote.scale
        set(value) { remote.scale = value.takeIf { it.isFinite() && it > 0f } ?: 1f }
    private val remote = RemotePointer({ x, y -> move(x.toFloat(), y.toFloat()) }, ::button)
        .apply { longPressMs = ViewConfiguration.getLongPressTimeout().toLong() }
    private var remoteFrames = false
    private val remoteFrame = object : Runnable {
        override fun run() {
            remoteFrames = inputEnabled && remote.tick(SystemClock.uptimeMillis())
            if (remoteFrames) postOnAnimation(this)
        }
    }
    /** Devices whose D-pad role is already in the log. */
    private val loggedRemotes = mutableSetOf<Int>()
    init {
        holder.addCallback(this)
        isFocusable = true
        isFocusableInTouchMode = true
        keepScreenOn = true
    }
    override fun surfaceCreated(holder: SurfaceHolder) {
        model.attach(holder.surface)
        if (inputEnabled) requestFocus()
    }
    override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) { model.attach(holder.surface) }
    override fun surfaceDestroyed(holder: SurfaceHolder) { model.detach(holder.surface) }
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (Build.VERSION.SDK_INT >= 30) requestUnbufferedDispatch(InputDevice.SOURCE_CLASS_POINTER)
        inputs.registerInputDeviceListener(this, null)
        model.rumbleInput = rumbleCallback
        model.triggerRumbleInput = triggerRumbleCallback
        updateUsbBinding()
    }
    override fun onDetachedFromWindow() {
        xboxUsb.bind(active = false, focused = false)
        removeCallbacks(holdTask); inputs.unregisterInputDeviceListener(this); releaseInput()
        if (model.rumbleInput === rumbleCallback) model.rumbleInput = null
        if (model.triggerRumbleInput === triggerRumbleCallback) model.triggerRumbleInput = null
        super.onDetachedFromWindow()
    }
    override fun onFocusChanged(gain: Boolean, direction: Int, rect: android.graphics.Rect?) {
        super.onFocusChanged(gain, direction, rect)
        if (!gain) releaseInput()
        updateUsbBinding()
    }
    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (!hasWindowFocus) releaseInput()
        updateUsbBinding()
    }
    override fun onWindowVisibilityChanged(visibility: Int) {
        super.onWindowVisibilityChanged(visibility)
        updateUsbBinding()
    }
    private fun updateUsbBinding() = xboxUsb.bind(
        active = isAttachedToWindow && windowVisibility == VISIBLE && inputEpoch != 0L && usbXboxOverride,
        focused = inputEnabled && hasFocus() && hasWindowFocus(),
    )
    fun bindInput(epoch: Long, enabled: Boolean, absolute: Boolean, controllerLimit: Int, nativePen: Boolean) {
        val changed = epoch != inputEpoch
        val nextEnabled = enabled && epoch != 0L
        val rebind = changed || nextEnabled != inputEnabled || absolute != directPointer ||
            controllerLimit != maxControllers || nativePen != this.nativePen
        if (rebind) {
            releaseInput(notify = !changed)
            inputEpoch = epoch
            directPointer = absolute
            this.nativePen = nativePen
            inputEnabled = nextEnabled
            isFocusable = inputEnabled
            isFocusableInTouchMode = inputEnabled
            if (changed || controllerLimit != maxControllers) {
                maxControllers = controllerLimit
                slots = ControllerSlots(controllerLimit)
            }
        }
        updateUsbBinding()
        if (inputEnabled && !hasFocus()) requestFocus()
        if (!inputEnabled && hasFocus()) clearFocus()
        if (rebind && inputEnabled) xboxUsb.replayState()
    }
    private fun stopRemote() {
        remote.reset()
        removeCallbacks(remoteFrame)
        remoteFrames = false
    }
    private fun releaseInput(notify: Boolean = true) {
        if (hasPointerCapture()) releasePointerCapture()
        stopRemote()
        removeCallbacks(holdTask); held = false; mouseX = null
        penContact = null
        penTracked = false
        suppressFingerGesture = false
        fallbackPenTip = 0
        pointerButtons.forget()
        xboxUsb.clearFeedback()
        vibrating.forEach(Vibrator::cancel)
        vibrating.clear()
        pads.clear()
        batteries.clear()
        if (notify) model.focusLost(inputEpoch)
    }
    override fun onInputDeviceAdded(id: Int) {}
    override fun onInputDeviceChanged(id: Int) {}
    override fun onInputDeviceRemoved(id: Int) {
        slots.remove(id)?.let {
            pads.remove(it)
            batteries.remove(it)
            model.input(inputEpoch, StreamInput.GamepadDisconnect(it))
        }
    }
    private fun button(id: Int, down: Boolean) = model.input(inputEpoch, StreamInput.Button(id, down))
    private fun move(dx: Float, dy: Float) {
        val x = dx.roundToInt().coerceIn(-32768,32767); val y = dy.roundToInt().coerceIn(-32768,32767)
        if (x != 0 || y != 0) model.input(inputEpoch, StreamInput.Mouse(x, y))
    }
    private fun absolute(x: Float, y: Float) {
        val frameWidth = width.coerceIn(1, 32767)
        val frameHeight = height.coerceIn(1, 32767)
        model.input(inputEpoch, StreamInput.AbsoluteMouse(
            x.roundToInt().coerceIn(0, frameWidth - 1), y.roundToInt().coerceIn(0, frameHeight - 1),
            frameWidth, frameHeight))
    }
    private fun scroll(amount: Float, horizontal: Boolean = false) {
        val distance = amount.roundToInt().coerceIn(-32768,32767)
        if (distance != 0) model.input(inputEpoch, StreamInput.Scroll(distance, horizontal))
    }
    private fun pad(slot: Int, state: Pad) = model.input(inputEpoch, StreamInput.Gamepad(slot,
        state.buttons or state.hat, state.lt, state.rt, state.lx, state.ly, state.rx, state.ry))

    private fun usbPadState(id: Int, family: XboxUsbFamily, report: XboxUsbState) {
        if (!inputEnabled || !hasWindowFocus() || !hasFocus()) return
        val slot = slots.slotFor(id) ?: return
        fun stick(value: Int) = if (abs(value) <= padDeadzone * 32767) 0 else value
        var buttons = report.buttons and 0xf000.inv()
        for (face in 12..15) if (report.buttons and (1 shl face) != 0) {
            buttons = buttons or mappedPadButton(1 shl face, swapPadFaceButtons)
        }
        val state = Pad(buttons = buttons, lt = report.lt, rt = report.rt,
            lx = stick(report.lx), ly = stick(report.ly), rx = stick(report.rx), ry = stick(report.ry))
        val previous = pads.put(slot, state)
        if (previous == null) model.input(inputEpoch, StreamInput.GamepadArrival(
            slot, family.kind, family.capabilities, family.supportedButtons))
        if (previous != state) pad(slot, state)
    }
    /** Sends the controller's battery when it changed, looking at most every five seconds. */
    private fun reportBattery(slot: Int, device: InputDevice?) {
        if (Build.VERSION.SDK_INT < 31 || device == null) return
        val now = android.os.SystemClock.uptimeMillis()
        val last = batteries[slot]
        if (last != null && now - last.first < 5000) return
        val battery = device.batteryState
        val report = gamepadBattery(battery.isPresent, battery.status, battery.capacity)
        batteries[slot] = now to report
        if (report != null && report != last?.second) {
            model.input(inputEpoch, StreamInput.GamepadBattery(slot, report.first, report.second))
        }
    }
    @Suppress("DEPRECATION") // InputDevice.vibrator on Android 10 and 11.
    private fun openPad(slot: Int, device: InputDevice?): Pad {
        val hasVibrator = device?.let {
            if (Build.VERSION.SDK_INT >= 31) it.vibratorManager.vibratorIds.isNotEmpty()
            else it.vibrator.hasVibrator()
        } ?: false
        val keys = padButtons.keys.toIntArray()
        val supported = device?.hasKeys(*keys)?.foldIndexed(0) { index, flags, available ->
            if (available) flags or mappedPadButton(padButtons.getValue(keys[index]), swapPadFaceButtons) else flags
        } ?: 0
        model.input(inputEpoch, StreamInput.GamepadArrival(slot, 0, if (hasVibrator) 2 else 0, supported))
        return Pad()
    }
    @Suppress("DEPRECATION") // InputDevice.vibrator on Android 10 and 11.
    private fun rumble(slot: Int, low: Int, high: Int) {
        if (!inputEnabled || !hasWindowFocus() || !hasFocus()) return
        val id = slots.deviceFor(slot) ?: return
        if (id < 0) { xboxUsb.rumble(id, low, high); return }
        val device = inputs.getInputDevice(id) ?: return
        fun pulse(vibrator: Vibrator, intensity: Int) {
            if (!vibrator.hasVibrator()) return
            if (intensity <= 0) {
                vibrator.cancel()
                vibrating.remove(vibrator)
            } else {
                val amplitude = if (vibrator.hasAmplitudeControl()) (intensity / 257).coerceIn(1, 255)
                    else VibrationEffect.DEFAULT_AMPLITUDE
                // The host sends rumble only when it changes, so a level lasts until the next one
                // (or the stop at 0); a short pulse would end sustained rumble after half a second.
                vibrator.vibrate(VibrationEffect.createOneShot(RUMBLE_HOLD_MS, amplitude))
                vibrating.add(vibrator)
            }
        }
        if (Build.VERSION.SDK_INT >= 31) {
            val manager = device.vibratorManager
            val ids = manager.vibratorIds
            if (ids.size >= 2) {
                pulse(manager.getVibrator(ids[0]), low)
                pulse(manager.getVibrator(ids[1]), high)
            } else pulse(manager.defaultVibrator, maxOf(low, high))
        } else pulse(device.vibrator, maxOf(low, high))
    }
    private fun triggerRumble(slot: Int, left: Int, right: Int) {
        if (!inputEnabled || !hasWindowFocus() || !hasFocus()) return
        val id = slots.deviceFor(slot) ?: return
        if (id < 0) xboxUsb.rumbleTriggers(id, left, right)
    }
    private fun shortcut(event: KeyEvent): Boolean {
        if (lastShortcut == event.keyCode && event.action == KeyEvent.ACTION_UP) {
            lastShortcut = KeyEvent.KEYCODE_UNKNOWN
            return true
        }
        if (!event.isCtrlPressed || !event.isAltPressed || !event.isShiftPressed || event.isMetaPressed) return false
        val special = event.keyCode == KeyEvent.KEYCODE_Z || event.keyCode == KeyEvent.KEYCODE_Q || event.keyCode == KeyEvent.KEYCODE_C
        if (!special) return false
        if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
            lastShortcut = event.keyCode
            releaseInput()
            when (event.keyCode) {
                KeyEvent.KEYCODE_Q -> disconnect()
                KeyEvent.KEYCODE_C -> {
                    cursorVisible = !cursorVisible
                    pointerIcon = PointerIcon.getSystemIcon(context, if (cursorVisible) PointerIcon.TYPE_ARROW else PointerIcon.TYPE_NULL)
                }
                KeyEvent.KEYCODE_Z -> grabInput = !grabInput
            }
        }
        return true
    }
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (!inputEnabled) return super.dispatchKeyEvent(event)
        if (event.action != KeyEvent.ACTION_DOWN && event.action != KeyEvent.ACTION_UP) return super.dispatchKeyEvent(event)
        val down = event.action == KeyEvent.ACTION_DOWN
        if (event.isFromSource(InputDevice.SOURCE_GAMEPAD) || event.isFromSource(InputDevice.SOURCE_JOYSTICK)) {
            if (xboxUsb.handlesNative(event.deviceId)) return true
            val slot = slots.slotFor(event.deviceId) ?: return true
            val state = pads.getOrPut(slot) { openPad(slot, event.device) }
            reportBattery(slot, event.device)
            val before = state.copy()
            val mask = padButtons[event.keyCode]?.let { mappedPadButton(it, swapPadFaceButtons) }
            if (mask != null) state.buttons = if (down) state.buttons or mask else state.buttons and mask.inv()
            else when (event.keyCode) {
                KeyEvent.KEYCODE_BUTTON_L2 -> state.lt = if (down) 255 else 0
                KeyEvent.KEYCODE_BUTTON_R2 -> state.rt = if (down) 255 else 0
                else -> return super.dispatchKeyEvent(event)
            }
            if (state != before) pad(slot, state)
            return true
        }
        if (shortcut(event)) return true
        if (!grabInput) return super.dispatchKeyEvent(event)
        remoteKeyOf(event)?.let { key ->
            if (event.repeatCount == 0) {
                remote.press(key, down, event.eventTime, event.isCanceled)
                if (!remoteFrames) { remoteFrames = true; postOnAnimation(remoteFrame) }
            }
            return true
        }
        val code = virtualKey(event.keyCode) ?: return super.dispatchKeyEvent(event)
        if (event.repeatCount == 0) model.input(inputEpoch, StreamInput.Key(code, down))
        return true
    }
    /** The remote role of a D-pad key, or null when it goes to the host as a key. */
    private fun remoteKeyOf(event: KeyEvent): RemoteKey? {
        if (!remoteCursor) return null
        val key = remoteKeyFor(event.keyCode) ?: return null
        val device = event.device
        val alphabetic = device?.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC
        val virtual = device?.isVirtual ?: (event.deviceId < 0)
        val pointer = fromRemote(alphabetic, virtual, event.isFromSource(InputDevice.SOURCE_KEYBOARD),
            event.isFromSource(InputDevice.SOURCE_DPAD))
        if (loggedRemotes.add(event.deviceId)) {
            Log.i(SESSION_LOG_TAG, "D-pad of '${device?.name}' (id ${event.deviceId}, alphabetic=$alphabetic, " +
                "virtual=$virtual, source=0x${Integer.toHexString(event.source)}) drives the ${if (pointer) "cursor" else "keys"}")
        }
        return key.takeIf { pointer }
    }
    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (!inputEnabled) return super.onGenericMotionEvent(event)
        if (event.isFromSource(InputDevice.SOURCE_JOYSTICK)) {
            if (xboxUsb.handlesNative(event.deviceId)) return true
            val slot = slots.slotFor(event.deviceId) ?: return true
            val state = pads.getOrPut(slot) { openPad(slot, event.device) }
            reportBattery(slot, event.device)
            val before = state.copy()
            fun axis(id: Int) = event.getAxisValue(id).coerceIn(-1f,1f)
            fun stick(id: Int): Int {
                val deadzone = maxOf(event.device?.getMotionRange(id, event.source)?.flat ?: 0f, padDeadzone)
                val value = axis(id)
                return if (abs(value) <= deadzone) 0 else (value * 32767).roundToInt()
            }
            fun trigger(id: Int, fallback: Int) = (maxOf(axis(id), axis(fallback), 0f) * 255).roundToInt()
            state.lx = stick(MotionEvent.AXIS_X); state.ly = -stick(MotionEvent.AXIS_Y)
            state.rx = stick(MotionEvent.AXIS_Z); state.ry = -stick(MotionEvent.AXIS_RZ)
            state.lt = trigger(MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_BRAKE)
            state.rt = trigger(MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS)
            val x = axis(MotionEvent.AXIS_HAT_X); val y = axis(MotionEvent.AXIS_HAT_Y)
            state.hat = (if (y < -0.5f) 1 else if (y > 0.5f) 2 else 0) or (if (x < -0.5f) 4 else if (x > 0.5f) 8 else 0)
            if (state != before) pad(slot, state)
            return true
        }
        if (isPenInput(event) && pen(event)) return true
        if (event.isFromSource(InputDevice.SOURCE_MOUSE) && grabInput) return mouse(event)
        return super.onGenericMotionEvent(event)
    }
    override fun onCapturedPointerEvent(event: MotionEvent): Boolean = inputEnabled && mouse(event, captured = true)
    private var padX: Float? = null
    private var padY = 0f
    private fun mouse(event: MotionEvent, captured: Boolean = false): Boolean {
        if (!captured && directPointer && event.actionMasked != MotionEvent.ACTION_HOVER_EXIT) absolute(event.x, event.y)
        val flags = listOf(MotionEvent.BUTTON_PRIMARY to 1, MotionEvent.BUTTON_TERTIARY to 2, MotionEvent.BUTTON_SECONDARY to 3,
            MotionEvent.BUTTON_BACK to 4, MotionEvent.BUTTON_FORWARD to 5)
        var buttons = 0
        for ((flag, id) in flags) if (event.buttonState and flag != 0) buttons = buttons or (1 shl (id - 1))
        pointerButtons.mouse(buttons)
        if (event.actionMasked == MotionEvent.ACTION_SCROLL) {
            scroll(120 * event.getAxisValue(MotionEvent.AXIS_VSCROLL))
            scroll(120 * event.getAxisValue(MotionEvent.AXIS_HSCROLL), horizontal = true)
        }
        if (captured) {
            if (event.isFromSource(InputDevice.SOURCE_TOUCHPAD)) {
                // A captured touchpad reports where the finger is, not how far it moved.
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> { padX = event.x; padY = event.y }
                    MotionEvent.ACTION_MOVE -> {
                        padX?.let { move(event.x - it, event.y - padY) }
                        padX = event.x; padY = event.y
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> padX = null
                }
            } else if (event.actionMasked == MotionEvent.ACTION_MOVE) {
                var dx = event.x; var dy = event.y
                for (i in 0 until event.historySize) { dx += event.getHistoricalX(i); dy += event.getHistoricalY(i) }
                move(dx, dy)
            }
        } else if (event.actionMasked == MotionEvent.ACTION_HOVER_EXIT) mouseX = null
        else if (!directPointer) { mouseX?.let { move(event.x - it, event.y - mouseY) }; mouseX = event.x; mouseY = event.y }
        return true
    }

    private fun pen(event: MotionEvent): Boolean {
        val action = when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> PenAction.HOVER
            MotionEvent.ACTION_HOVER_EXIT -> PenAction.LEAVE
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> PenAction.DOWN
            MotionEvent.ACTION_MOVE -> PenAction.MOVE
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP ->
                if (event.flags and MotionEvent.FLAG_CANCELED != 0) PenAction.CANCEL else PenAction.UP
            MotionEvent.ACTION_CANCEL -> PenAction.CANCEL_ALL
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> PenAction.BUTTONS
            else -> return false
        }
        if (action == PenAction.CANCEL_ALL) {
            if (!penTracked) return false
            if (nativePen) model.input(inputEpoch, StreamInput.Pen(action))
            pointerButtons.pen(0)
            fallbackPenTip = 0
            penContact = null
            penTracked = false
            suppressFingerGesture = false
            return true
        }
        val pointer = if (action == PenAction.MOVE) {
            penContact?.let(event::findPointerIndex)?.takeIf { it >= 0 }
                ?: (0 until event.pointerCount).firstOrNull { penTool(event.getToolType(it)) != 0 }
        } else event.actionIndex.takeIf { it in 0 until event.pointerCount }
        val tool = pointer?.let { penTool(event.getToolType(it)) } ?: 0
        if (pointer == null || tool == 0) {
            if (penContact != null && event.pointerCount > 1) suppressFingerGesture = true
            return penContact != null
        }
        val id = event.getPointerId(pointer)
        if (penContact != null && penContact != id || action == PenAction.MOVE && penContact == null) return true
        if (action == PenAction.DOWN) {
            removeCallbacks(holdTask)
            if (held) {
                held = false
                pointerButtons.touch(0)
            }
            suppressFingerGesture = event.pointerCount > 1
            penContact = id
            requestFocus()
        }
        val barrel = event.buttonState
        val buttons = (if (barrel and MotionEvent.BUTTON_STYLUS_PRIMARY != 0) 1 else 0) or
            (if (barrel and MotionEvent.BUTTON_STYLUS_SECONDARY != 0) 2 else 0)
        if (nativePen) sendPenReport(event, pointer, action, tool, buttons)
        else {
            if (action != PenAction.LEAVE && action != PenAction.CANCEL) absolute(event.getX(pointer), event.getY(pointer))
            when (action) {
                PenAction.DOWN -> fallbackPenTip = if (tool == 2) 4 else 1
                PenAction.UP, PenAction.CANCEL, PenAction.LEAVE -> fallbackPenTip = 0
            }
            val barrelButtons = (if (buttons and 1 != 0) 4 else 0) or (if (buttons and 2 != 0) 2 else 0)
            pointerButtons.pen(if (action == PenAction.CANCEL || action == PenAction.LEAVE) 0 else fallbackPenTip or barrelButtons)
        }
        if (action == PenAction.UP || action == PenAction.CANCEL || action == PenAction.LEAVE) penContact = null
        penTracked = action != PenAction.LEAVE && action != PenAction.CANCEL
        return true
    }

    private fun sendPenReport(event: MotionEvent, pointer: Int, action: Int, tool: Int, buttons: Int) {
        val hovering = action == PenAction.HOVER || action == PenAction.LEAVE
        fun range(axis: Int) = event.device?.getMotionRange(axis, event.source)
        val pressure = if (hovering) range(MotionEvent.AXIS_DISTANCE)?.let {
            penAxis(event.getAxisValue(MotionEvent.AXIS_DISTANCE, pointer), it.min, it.max)
        } ?: 0f else penAxis(event.getPressure(pointer))
        val orientation = range(MotionEvent.AXIS_ORIENTATION)?.let { event.getOrientation(pointer) }
        val inclination = range(MotionEvent.AXIS_TILT)?.let { event.getAxisValue(MotionEvent.AXIS_TILT, pointer) }
        val major = if (hovering) event.getToolMajor(pointer) else event.getTouchMajor(pointer)
        val minor = if (hovering) event.getToolMinor(pointer) else event.getTouchMinor(pointer)
        val (contactMajor, contactMinor) = penContactAreas(major, minor, orientation, width, height)
        model.input(inputEpoch, StreamInput.Pen(action, tool, buttons,
            penAxis(event.getX(pointer), 0f, width.toFloat()), penAxis(event.getY(pointer), 0f, height.toFloat()),
            pressure, contactMajor, contactMinor, penRotation(orientation), penTilt(inclination)))
    }

    private fun penTool(tool: Int): Int = when (tool) {
        MotionEvent.TOOL_TYPE_STYLUS -> 1
        MotionEvent.TOOL_TYPE_ERASER -> 2
        else -> 0
    }

    private fun isPenInput(event: MotionEvent): Boolean = event.isFromSource(InputDevice.SOURCE_STYLUS) ||
        (0 until event.pointerCount).any { penTool(event.getToolType(it)) != 0 }
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!inputEnabled) return false
        if (!isPenInput(event) && event.isFromSource(InputDevice.SOURCE_MOUSE)) {
            if (!grabInput) return false
            if (!directPointer && !cursorVisible && event.actionMasked == MotionEvent.ACTION_DOWN && !hasPointerCapture()) {
                requestFocus(); requestPointerCapture()
            }
            return mouse(event)
        }
        if (pen(event)) return true
        if (suppressFingerGesture) {
            if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) suppressFingerGesture = false
            return true
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                requestFocus(); multi = false; held = false; travel = 0.0; lastX = event.x; lastY = event.y
                maxFingers = 1
                directTouch = directPointer
                if (directTouch) absolute(event.x, event.y)
                postDelayed(holdTask, ViewConfiguration.getLongPressTimeout().toLong())
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                maxFingers = maxOf(event.pointerCount, maxFingers)
                removeCallbacks(holdTask); multi = true
                if (held) { pointerButtons.touch(0); held = false }
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = event.x - lastX; val dy = event.y - lastY
                travel += hypot(dx.toDouble(), dy.toDouble()); lastX = event.x; lastY = event.y
                if (!multi) {
                    if (directTouch) absolute(event.x, event.y) else move(dx, dy)
                } else if (event.pointerCount == 2) {
                    scroll(-dy * 3)
                    scroll(-dx * 3, horizontal = true)
                }
            }
            MotionEvent.ACTION_POINTER_UP -> {
                val next = if (event.actionIndex == 0) 1 else 0
                lastX = event.getX(next); lastY = event.getY(next)
            }
            MotionEvent.ACTION_UP -> {
                removeCallbacks(holdTask)
                if (held) pointerButtons.touch(0)
                else if (travel <= slop) {
                    if (maxFingers >= 3) showKeyboard()
                    else {
                        pointerButtons.touch(if (multi) 4 else 1)
                        pointerButtons.touch(0)
                    }
                }
                held = false; performClick()
            }
            MotionEvent.ACTION_CANCEL -> releaseInput()
        }
        return true
    }
    override fun performClick(): Boolean { super.performClick(); return true }
}
