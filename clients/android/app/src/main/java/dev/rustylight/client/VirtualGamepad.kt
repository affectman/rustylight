package dev.rustylight.client

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.hypot
import kotlin.math.roundToInt

internal const val VirtualPadSlot = 15

internal data class PadLayout(val left: Offset = Offset(0f, 1f), val right: Offset = Offset(1f, 1f))

internal data class VirtualPadState(
    val buttons: Int = 0, val lt: Int = 0, val rt: Int = 0,
    val lx: Int = 0, val ly: Int = 0, val rx: Int = 0, val ry: Int = 0,
) {
    fun button(mask: Int, down: Boolean) = copy(buttons = if (down) buttons or mask else buttons and mask.inv())
    fun stick(left: Boolean, x: Float, y: Float): VirtualPadState {
        val length = hypot(x, y).coerceAtLeast(1f)
        val horizontal = (32767 * x / length).roundToInt()
        val vertical = (-32767 * y / length).roundToInt()
        return if (left) copy(lx = horizontal, ly = vertical) else copy(rx = horizontal, ry = vertical)
    }
}

@Composable
internal fun VirtualGamepad(
    model: SessionModel, epoch: Long, layout: PadLayout, opacity: Float, haptics: Boolean, editing: Boolean,
    onEdit: (PadLayout) -> Unit, modifier: Modifier = Modifier,
) {
    val state = remember(epoch) { mutableStateOf(VirtualPadState()) }
    val latestLayout by rememberUpdatedState(layout)
    val latestEdit by rememberUpdatedState(onEdit)
    val feedback = LocalHapticFeedback.current
    fun send(next: VirtualPadState) {
        val old = state.value
        if (old == next) return
        if (haptics && (next.buttons and old.buttons.inv() != 0 || next.lt > old.lt || next.rt > old.rt)) {
            feedback.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        }
        state.value = next
        model.input(epoch, StreamInput.Gamepad(VirtualPadSlot, next.buttons, next.lt, next.rt,
            next.lx, next.ly, next.rx, next.ry))
    }
    DisposableEffect(model, epoch, editing) {
        if (!editing) model.input(epoch, StreamInput.GamepadArrival(VirtualPadSlot, 0, 0, 0xf7ff))
        onDispose {
            if (!editing) model.input(epoch, StreamInput.GamepadDisconnect(VirtualPadSlot))
            state.value = VirtualPadState()
        }
    }
    val ink = Color.Black.copy(alpha = opacity)
    BoxWithConstraints(modifier) {
        val button = (minOf(maxWidth / 9, maxHeight / 6)).coerceIn(25.dp, 46.dp)
        val groupWidth = button * 3
        val groupHeight = button * 5.5f
        val travelX = (maxWidth - groupWidth).coerceAtLeast(0.dp)
        val travelY = (maxHeight - groupHeight).coerceAtLeast(0.dp)
        val density = LocalDensity.current
        fun cluster(left: Boolean): Modifier {
            val point = if (left) layout.left else layout.right
            val frame = Modifier.offset(travelX * point.x, travelY * point.y)
                .width(groupWidth).height(groupHeight)
            return if (!editing) frame else frame.background(Color.White.copy(alpha = 0.2f))
                .pointerInput(left, travelX, travelY, density) {
                    val maxX = with(density) { travelX.toPx() }.coerceAtLeast(1f)
                    val maxY = with(density) { travelY.toPx() }.coerceAtLeast(1f)
                    var position = Offset.Zero
                    detectDragGestures(onDragStart = { position = if (left) latestLayout.left else latestLayout.right }) { change, delta ->
                        change.consume()
                        position = Offset((position.x + delta.x / maxX).coerceIn(0f, 1f),
                            (position.y + delta.y / maxY).coerceIn(0f, 1f))
                        latestEdit(if (left) latestLayout.copy(left = position) else latestLayout.copy(right = position))
                    }
                }
        }
        Column(cluster(true), horizontalAlignment = Alignment.CenterHorizontally) {
            Row {
                PadButton("LB", button, ink, editing) { send(state.value.button(0x100, it)) }
                PadButton("LT", button, ink, editing) { send(state.value.copy(lt = if (it) 255 else 0)) }
                PadButton("Back", button, ink, editing) { send(state.value.button(0x20, it)) }
            }
            PadButtons(button, ink, editing, listOf("↑" to 1, "←" to 4, "→" to 8, "↓" to 2)) {
                mask, down -> send(state.value.button(mask, down))
            }
            PadStick(tr("Левый стик"), button * 1.5f, ink, editing) { x, y -> send(state.value.stick(true, x, y)) }
        }
        Column(cluster(false), horizontalAlignment = Alignment.CenterHorizontally) {
            Row {
                PadButton("Start", button, ink, editing) { send(state.value.button(0x10, it)) }
                PadButton("RT", button, ink, editing) { send(state.value.copy(rt = if (it) 255 else 0)) }
                PadButton("RB", button, ink, editing) { send(state.value.button(0x200, it)) }
            }
            PadButtons(button, ink, editing, listOf("Y" to 0x8000, "X" to 0x4000, "B" to 0x2000, "A" to 0x1000)) {
                mask, down -> send(state.value.button(mask, down))
            }
            PadStick(tr("Правый стик"), button * 1.5f, ink, editing) { x, y -> send(state.value.stick(false, x, y)) }
        }
        if (!editing) {
            Row(Modifier.align(Alignment.BottomCenter)) {
                PadButton("L3", button, ink, false) { send(state.value.button(0x40, it)) }
                PadButton("Guide", button, ink, false) { send(state.value.button(0x400, it)) }
                PadButton("R3", button, ink, false) { send(state.value.button(0x80, it)) }
            }
        }
    }
}

@Composable
private fun PadButtons(size: Dp, ink: Color, editing: Boolean, buttons: List<Pair<String, Int>>, set: (Int, Boolean) -> Unit) {
    PadButton(buttons[0].first, size, ink, editing) { set(buttons[0].second, it) }
    Row {
        PadButton(buttons[1].first, size, ink, editing) { set(buttons[1].second, it) }
        Spacer(Modifier.size(size))
        PadButton(buttons[2].first, size, ink, editing) { set(buttons[2].second, it) }
    }
    PadButton(buttons[3].first, size, ink, editing) { set(buttons[3].second, it) }
}

@Composable
private fun PadButton(name: String, size: Dp, ink: Color, editing: Boolean, onPress: (Boolean) -> Unit) {
    val press by rememberUpdatedState(onPress)
    val interaction = if (editing) Modifier else Modifier.pointerInput(Unit) {
        awaitEachGesture {
            awaitFirstDown().consume()
            press(true)
            try { waitForUpOrCancellation()?.consume() } finally { press(false) }
        }
    }
    Box(Modifier.size(size).padding(1.dp).background(ink, CircleShape).then(interaction),
        contentAlignment = Alignment.Center) {
        Text(name, color = Color.White, maxLines = 1)
    }
}

@Composable
private fun PadStick(name: String, size: Dp, ink: Color, editing: Boolean, onMove: (Float, Float) -> Unit) {
    val move by rememberUpdatedState(onMove)
    val interaction = if (editing) Modifier else Modifier.pointerInput(Unit) {
        awaitEachGesture {
            val down = awaitFirstDown()
            fun signal(position: Offset) {
                move(2 * position.x / this.size.width - 1, 2 * position.y / this.size.height - 1)
            }
            down.consume()
            signal(down.position)
            try {
                do {
                    val event = awaitPointerEvent()
                    val change = event.changes.firstOrNull { it.id == down.id } ?: break
                    change.consume()
                    if (change.pressed) signal(change.position)
                } while (change.pressed)
            } finally { move(0f, 0f) }
        }
    }
    Box(Modifier.size(size).padding(1.dp).background(ink, CircleShape)
        .semantics { contentDescription = name }.then(interaction), contentAlignment = Alignment.Center) {
        Text("●", color = Color.White)
    }
}
