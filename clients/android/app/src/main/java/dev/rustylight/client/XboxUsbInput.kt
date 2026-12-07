package dev.rustylight.client

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.input.InputManager
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean

internal enum class XboxUsbBinding(val receivesEvents: Boolean, val canClaim: Boolean) {
    STOPPED(false, false),
    UNFOCUSED(true, false),
    FOCUSED(true, true);

    companion object {
        fun forWindow(active: Boolean, focused: Boolean) = when {
            !active -> STOPPED
            focused -> FOCUSED
            else -> UNFOCUSED
        }
    }
}

/** Owns a USB claim only while the streaming view has requested the override. Call on the main thread. */
internal class XboxUsbInput(
    context: Context,
    private val onState: (Int, XboxUsbFamily, XboxUsbState) -> Unit,
    private val onRemoved: (Int) -> Unit,
    private val onNativeClaimed: (Int) -> Unit,
) {
    private val app = context.applicationContext
    private val usb = app.getSystemService(UsbManager::class.java)
    private val inputs = app.getSystemService(InputManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val permissionAction = "${app.packageName}.XBOX_USB.${UUID.randomUUID()}"
    private val resultPermission = "${app.packageName}.permission.USB_RESULT"
    private var binding = XboxUsbBinding.STOPPED
    private var nextId = Int.MIN_VALUE
    private var pending: PermissionRequest? = null
    private var candidates: Map<Identity, Controller> = emptyMap()
    private val unavailable = mutableSetOf<Identity>()
    private val readers = mutableMapOf<Identity, Reader>()

    private data class Model(val vendor: Int, val product: Int)
    private data class Identity(val address: String, val busId: Int, val model: Model)
    private data class Controller(
        val device: UsbDevice, val family: XboxUsbFamily, val interfaceInfo: UsbInterface,
        val input: UsbEndpoint, val output: UsbEndpoint,
    )
    private data class PermissionRequest(val id: Identity, val nonce: String, val result: PendingIntent)

    private val devices = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            // Enumerate through UsbManager after system events instead of trusting extras as devices.
            scan()
        }
    }

    private val permissions = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val request = pending ?: return
            if (!binding.receivesEvents || intent.action != permissionAction || intent.getStringExtra("request") != request.nonce) return
            val device = intent.usbDevice() ?: return
            if (device.identity() != request.id) return
            pending = null
            request.result.cancel()
            if (!intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false) || usb?.hasPermission(device) != true) {
                unavailable.add(request.id)
            }
            // The platform permission is independently checked in scan before opening the device.
            scan()
        }
    }

    fun bind(active: Boolean, focused: Boolean) {
        val next = XboxUsbBinding.forWindow(active, focused)
        val previous = binding
        if (usb == null || previous == next) return
        if (!previous.receivesEvents && next.receivesEvents) {
            val events = IntentFilter().apply {
                addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
                addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
            }
            if (Build.VERSION.SDK_INT >= 33) {
                app.registerReceiver(devices, events, null, main, Context.RECEIVER_NOT_EXPORTED)
            } else app.registerReceiver(devices, events, null, main)
            try {
                val result = IntentFilter(permissionAction)
                if (Build.VERSION.SDK_INT >= 33) {
                    app.registerReceiver(permissions, result, resultPermission, main, Context.RECEIVER_NOT_EXPORTED)
                } else app.registerReceiver(permissions, result, resultPermission, main)
            } catch (error: SecurityException) {
                app.unregisterReceiver(devices)
                Log.w(TAG, "USB permission receiver is unavailable", error)
                return
            }
        }
        binding = next
        if (!next.canClaim) readers.values.forEach(::retire)
        if (next.receivesEvents) {
            scan()
        } else {
            app.unregisterReceiver(devices)
            app.unregisterReceiver(permissions)
            pending?.result?.cancel()
            pending = null
            candidates = emptyMap()
        }
    }

    private fun scan() {
        if (!binding.receivesEvents) return
        val manager = usb ?: return
        candidates = manager.deviceList.values.asSequence()
            .mapNotNull { device -> controller(device)?.let { device.identity() to it } }
            .sortedBy { (identity, _) -> identity.busId }
            .toMap()
        unavailable.retainAll(candidates.keys)
        pending?.takeIf { it.id !in candidates }?.let {
            it.result.cancel()
            pending = null
        }
        readers.values.filter { it.identity !in candidates }.forEach(::retire)
        if (!binding.canClaim || pending != null) return
        for ((id, controller) in candidates) {
            if (readers.size >= MAX_CONTROLLERS) break
            if (id in readers || id in unavailable) continue
            if (manager.hasPermission(controller.device)) {
                val reader = Reader(id, nextId++, controller, nativeInputIds(id.model))
                readers[id] = reader
                Thread(reader, "Rustylight Xbox USB").start()
            } else {
                requestPermission(manager, id, controller.device)
                if (pending != null) break
            }
        }
    }

    private fun requestPermission(manager: UsbManager, id: Identity, device: UsbDevice) {
        val nonce = UUID.randomUUID().toString()
        val intent = Intent(permissionAction).setPackage(app.packageName)
            .addFlags(Intent.FLAG_RECEIVER_REGISTERED_ONLY)
            .putExtra("request", nonce)
        val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
        val result = PendingIntent.getBroadcast(app, device.deviceId, intent, mutable or PendingIntent.FLAG_ONE_SHOT)
        pending = PermissionRequest(id, nonce, result)
        try {
            manager.requestPermission(device, result)
        } catch (error: SecurityException) {
            pending = null
            result.cancel()
            unavailable.add(id)
            Log.w(TAG, "USB controller permission is unavailable", error)
        }
    }

    private fun controller(device: UsbDevice): Controller? {
        if (device.interfaceCount == 0) return null
        val iface = device.getInterface(0)
        val family = XboxUsbFamily.identify(device.vendorId, iface.interfaceClass, iface.interfaceSubclass,
            iface.interfaceProtocol) ?: return null
        if (iface.alternateSetting != 0) return null
        val endpoints = (0 until iface.endpointCount).map(iface::getEndpoint).filter {
            it.type == UsbConstants.USB_ENDPOINT_XFER_INT || it.type == UsbConstants.USB_ENDPOINT_XFER_BULK
        }
        val input = endpoints.singleOrNull { it.direction == UsbConstants.USB_DIR_IN } ?: return null
        val output = endpoints.singleOrNull { it.direction == UsbConstants.USB_DIR_OUT } ?: return null
        if (input.maxPacketSize !in 14..1024 || output.maxPacketSize !in 8..1024) return null
        return Controller(device, family, iface, input, output)
    }

    private fun nativeInputIds(model: Model): Set<Int> {
        val manager = inputs ?: return emptySet()
        return manager.inputDeviceIds.asSequence().mapNotNull(manager::getInputDevice)
            .filter { it.vendorId == model.vendor && it.productId == model.product && it.isGamepad() }
            .map { it.id }.toSet()
    }

    fun handlesNative(deviceId: Int): Boolean {
        // The exclusive USB claim disconnects the kernel driver. A queued event can still carry
        // the old InputDevice ID. Never consume an active InputDevice by matching its VID/PID.
        if (!binding.canClaim || inputs?.getInputDevice(deviceId) != null) return false
        val owner = readers.values.firstOrNull { it.claimed && deviceId in it.previouslyNativeIds } ?: return false
        owner.notifyNativeRemoved(deviceId)
        return true
    }

    fun replayState() = readers.values.filter { it.claimed }.forEach { it.deliver(replay = true) }

    fun clearFeedback() = readers.values.forEach { it.motors = XboxUsbMotors() }

    fun rumble(id: Int, low: Int, high: Int): Boolean {
        val reader = readers.values.firstOrNull { it.id == id && it.claimed } ?: return false
        reader.motors = reader.motors.copy(low = low, high = high)
        return true
    }

    fun rumbleTriggers(id: Int, left: Int, right: Int): Boolean {
        val reader = readers.values.firstOrNull { it.id == id && it.claimed } ?: return false
        if (reader.controller.family == XboxUsbFamily.GIP) reader.motors = reader.motors.copy(left = left, right = right)
        return true
    }

    private fun retire(reader: Reader) {
        reader.running.set(false)
        if (reader.claimed) {
            reader.claimed = false
            onRemoved(reader.id)
        }
    }

    private fun finish(reader: Reader) {
        if (!readers.remove(reader.identity, reader)) return
        if (reader.running.get()) unavailable.add(reader.identity)
        retire(reader)
        scan()
    }

    private inner class Reader(
        val identity: Identity, val id: Int, val controller: Controller, val previouslyNativeIds: Set<Int>,
    ) : Runnable {
        val running = AtomicBoolean(true)
        var claimed = false // Main thread only.
        @Volatile var motors = XboxUsbMotors()
        private val reports = XboxUsbReports(controller.family)
        private val updates = ArrayDeque<XboxUsbState>()
        private var latest: XboxUsbState? = null
        private var outputFailed = false
        private val reportedNativeRemovals = mutableSetOf<Int>()

        override fun run() {
            try {
                if (!running.get()) return
                val connection = usb?.openDevice(controller.device) ?: throw IllegalStateException("USB device could not be opened")
                try {
                    val iface = controller.interfaceInfo
                    if (!running.get()) return
                    check(connection.claimInterface(iface, true)) { "USB gamepad interface could not be claimed" }
                    try {
                        read(connection)
                    } finally {
                        try {
                            write(connection, reports.rumble(XboxUsbMotors()))
                        } finally {
                            connection.releaseInterface(iface)
                        }
                    }
                } finally {
                    connection.close()
                }
            } catch (error: RuntimeException) {
                if (running.get()) Log.w(TAG, "USB gamepad I/O failed", error)
            } finally {
                main.post { finish(this) }
            }
        }

        private fun read(connection: UsbDeviceConnection) {
            val init = reports.initialization(identity.model.vendor, identity.model.product, id - Int.MIN_VALUE)
            for (packet in init) {
                if (!running.get()) return
                val written = write(connection, packet)
                check(written || controller.family == XboxUsbFamily.XUSB) { "USB gamepad initialization failed" }
            }
            val settle = if (previouslyNativeIds.isEmpty()) 0L else 250L
            main.postDelayed({
                if (running.get() && binding.canClaim) {
                    claimed = true
                    previouslyNativeIds.filter { inputs?.getInputDevice(it) == null }.forEach(::notifyNativeRemoved)
                    deliver()
                }
            }, settle)
            var errors = 0
            var sent = XboxUsbMotors()
            val buffer = ByteArray(controller.input.maxPacketSize)
            while (running.get()) {
                val next = motors
                if (next != sent && write(connection, reports.rumble(next))) sent = next
                val start = SystemClock.uptimeMillis()
                val count = connection.bulkTransfer(controller.input, buffer, buffer.size, READ_TIMEOUT_MS)
                if (count <= 0) {
                    // Android reports both an idle timeout and a disconnected pipe as -1.
                    if (SystemClock.uptimeMillis() - start < READ_TIMEOUT_MS / 2) {
                        if (++errors == 3) throw IllegalStateException("USB gamepad stopped responding")
                        SystemClock.sleep(READ_TIMEOUT_MS.toLong())
                    } else errors = 0
                    continue
                }
                errors = 0
                reports.read(buffer, count)?.let { update ->
                    update.reply?.let { write(connection, it) }
                    update.state?.let(::enqueue)
                }
            }
        }

        private fun enqueue(state: XboxUsbState) {
            val schedule = synchronized(updates) {
                latest = state
                val wasEmpty = updates.isEmpty()
                if (updates.size == MAX_QUEUED_STATES) {
                    updates.clear()
                    updates.add(XboxUsbState())
                }
                updates.add(state)
                wasEmpty
            }
            if (schedule) main.post { deliver() }
        }

        fun deliver(replay: Boolean = false) {
            if (!running.get() || !claimed || !binding.canClaim) return
            val batch = synchronized(updates) {
                val output = if (replay) listOfNotNull(latest) else updates.toList()
                updates.clear()
                output
            }
            batch.forEach { onState(id, controller.family, it) }
        }

        fun notifyNativeRemoved(deviceId: Int) {
            if (reportedNativeRemovals.add(deviceId)) onNativeClaimed(deviceId)
        }

        private fun write(connection: UsbDeviceConnection, data: ByteArray): Boolean {
            val success = connection.bulkTransfer(controller.output, data, data.size, 100) == data.size
            if (!success && !outputFailed && running.get()) Log.w(TAG, "USB gamepad output was not accepted")
            outputFailed = !success
            return success
        }
    }

    private fun UsbDevice.identity() = Identity(deviceName, deviceId, Model(vendorId, productId))

    private fun InputDevice.isGamepad() = sources and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD ||
        sources and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK

    @Suppress("DEPRECATION") // Typed parcelables require API 33.
    private fun Intent.usbDevice(): UsbDevice? = if (Build.VERSION.SDK_INT >= 33) {
        getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java)
    } else getParcelableExtra(UsbManager.EXTRA_DEVICE)

    private companion object {
        const val TAG = "RustylightXboxUsb"
        const val MAX_CONTROLLERS = 16
        const val MAX_QUEUED_STATES = 64
        const val READ_TIMEOUT_MS = 40
    }
}
