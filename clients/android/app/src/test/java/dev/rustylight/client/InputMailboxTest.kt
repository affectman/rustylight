package dev.rustylight.client

import org.junit.Assert.*
import org.junit.Test

class InputMailboxTest {
    @Test fun typedRelativeMotionClipsAtBothWireLimits() {
        val queue = InputMailbox()
        val epoch = queue.open()
        queue.offer(epoch, StreamInput.Mouse(Short.MAX_VALUE.toInt(), Short.MIN_VALUE.toInt()))
        queue.offer(epoch, StreamInput.Mouse(200, -200))
        assertEquals(StreamInput.Mouse(Short.MAX_VALUE.toInt(), Short.MIN_VALUE.toInt()), queue.next()!!.input)
    }

    @Test fun submittedImeTextSurvivesFocusResetButNotObserverMode() {
        val queue = InputMailbox()
        val epoch = queue.open()
        queue.offer(epoch, StreamInput.Key(65, true))
        queue.reset(epoch)
        queue.offer(epoch, StreamInput.Text("Привет 🧪"))
        queue.reset(epoch)
        assertEquals(StreamInput.Reset, queue.next()!!.input)
        assertEquals(StreamInput.Text("Привет 🧪"), queue.next()!!.input)
        assertNull(queue.next())

        queue.offer(epoch, StreamInput.Text("discard"))
        queue.blockInput(true)
        assertEquals(StreamInput.Reset, queue.next()!!.input)
        assertNull(queue.next())
    }

    @Test fun observerReleasesControlsAndRejectsInputAcrossReconnect() {
        val queue = InputMailbox()
        val first = queue.open()
        queue.offer(first, StreamInput.Key(65, true))
        queue.blockInput(true)
        queue.offer(first, StreamInput.Key(66, true))
        assertEquals(StreamInput.Reset, queue.next()!!.input)
        assertNull(queue.next())

        queue.close()
        val second = queue.open()
        queue.offer(second, StreamInput.Button(1, true))
        assertNull(queue.next())
        queue.blockInput(false)
        queue.offer(first, StreamInput.Key(66, true))
        queue.offer(second, StreamInput.Button(1, true))
        assertEquals(StreamInput.Button(1, true), queue.next()!!.input)
        assertNull(queue.next())
    }

    @Test fun reconnectRejectsPendingOfflineAndLateCallbacksFromOldSurface() {
        val queue = InputMailbox()
        val before = queue.open()
        queue.offer(before, StreamInput.Key(65, true))
        queue.close()
        queue.offer(before, StreamInput.Button(1, true))
        val after = queue.open()
        queue.offer(before, StreamInput.Text("stale"))
        assertNull(queue.next())
        queue.offer(after, StreamInput.Key(66, true))
        queue.reset(before)
        assertEquals(after, queue.next()!!.epoch)
        assertNull(queue.next())
    }
    @Test fun adjacentMotionCoalescesWithoutCrossingButtonTransitions() {
        val queue = InputMailbox(3)
        val epoch = queue.open()
        repeat(100) { queue.offer(epoch, StreamInput.Mouse(2, -1)) }
        queue.offer(epoch, StreamInput.Button(1, true))
        queue.offer(epoch, StreamInput.Mouse(1, 1))
        assertEquals(StreamInput.Mouse(200, -100), queue.next()!!.input)
        assertEquals(StreamInput.Button(1, true), queue.next()!!.input)
        assertEquals(StreamInput.Mouse(1, 1), queue.next()!!.input)
    }
    @Test fun overflowReleasesHeldControlsBeforeNextState() {
        val queue = InputMailbox(2)
        val epoch = queue.open()
        repeat(3) { queue.offer(epoch, StreamInput.Key(it, true)) }
        assertEquals(StreamInput.Reset, queue.next()!!.input)
        assertEquals(StreamInput.Key(2, true), queue.next()!!.input)
        assertNull(queue.next())
    }
}
