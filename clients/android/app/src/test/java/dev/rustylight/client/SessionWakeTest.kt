package dev.rustylight.client

import java.util.concurrent.Executor
import java.util.concurrent.RejectedExecutionException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionWakeTest {
    @Test fun coalescesReadySignalsButSchedulesAgainDuringDrain() {
        val tasks = ArrayDeque<Runnable>()
        var drains = 0
        lateinit var wake: SessionWake
        wake = SessionWake(Executor(tasks::addLast)) {
            drains++
            if (drains == 1) repeat(3) { wake.run() }
        }
        repeat(5) { wake.run() }
        assertEquals(1, tasks.size)
        tasks.removeFirst().run()
        assertEquals(1, tasks.size)
        tasks.removeFirst().run()
        assertEquals(2, drains)
        assertEquals(0, tasks.size)
    }

    @Test fun rejectedSubmissionDoesNotLeaveTheGateStuck() {
        var submissions = 0
        var drains = 0
        val wake = SessionWake(Executor { task ->
            if (++submissions == 1) throw RejectedExecutionException()
            task.run()
        }) { drains++ }
        wake.run()
        wake.run()
        assertEquals(2, submissions)
        assertEquals(1, drains)
    }

    @Test fun synchronousDrainRetriesOnlyWhileWorkIsOutstandingAndWithinBudget() {
        val budget = CodecDrainBudget()
        assertFalse(budget.awaitingOutput(0, false))
        budget.queued(true, 0)
        budget.queued(false, 1)
        budget.output(true)
        assertTrue(budget.awaitingOutput(10_000_000, false))
        budget.output(false)
        assertFalse(budget.awaitingOutput(10_000_000, false))
        assertTrue(budget.awaitingOutput(10_000_000, true))
        assertFalse(budget.awaitingOutput(50_000_000, true))
    }
}
