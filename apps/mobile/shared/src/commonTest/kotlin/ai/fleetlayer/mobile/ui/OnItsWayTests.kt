package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.Node
import ai.fleetlayer.mobile.core.SendOutcome
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant

/** The word under a message still on its way (sc-10512). */
class OnItsWayTests {
    private val now = Instant.parse("2026-12-07T10:00:00Z")

    @Test
    fun anOfflineMachineIsSaidAtOnceWithHowLong() {
        val laptop = Node("laptop", online = false, lastSeenAt = now - 4.minutes)
        assertEquals("laptop has been offline for 4 min. It goes once it's back.", onItsWay(laptop, sending = false, why = null, waited = 1.seconds, now = now))
        assertEquals("laptop went offline just now", offline(laptop.copy(lastSeenAt = now - 20.seconds), now))
        assertEquals("laptop has been offline for 3 h", offline(laptop.copy(lastSeenAt = now - 3.hours), now))
        assertEquals("laptop is offline", offline(laptop.copy(lastSeenAt = null), now))
    }

    @Test
    fun otherwiseAWordComesOnlyAfterAFewSeconds() {
        val laptop = Node("laptop", online = true)
        assertNull(onItsWay(laptop, sending = true, why = null, waited = 3.seconds, now = now))
        assertEquals("Waiting for its machine to answer", onItsWay(laptop, sending = true, why = null, waited = 10.seconds, now = now))
        assertNull(onItsWay(laptop, sending = false, why = null, waited = 10.seconds, now = now))
        assertEquals(
            "Not delivered yet: api is waiting on a prompt: answer it first",
            onItsWay(laptop, sending = false, why = "api is waiting on a prompt: answer it first", waited = 10.seconds, now = now),
        )
        // Unlinked for a moment (a deploy of the plane): reconnecting, not offline (sc-10532).
        val blip = Node("laptop", online = false, lastSeenAt = now - 10.seconds)
        assertNull(onItsWay(blip, sending = false, why = SendOutcome.OFFLINE, waited = 3.seconds, now = now))
        assertEquals(
            "Not delivered yet: its machine is reconnecting",
            onItsWay(blip, sending = false, why = SendOutcome.OFFLINE, waited = 10.seconds, now = now),
        )
        // The control plane said its machine is offline while the fleet still lists it (a link that flaps).
        assertEquals(
            "Not delivered yet: its machine is offline. It goes once it's back.",
            onItsWay(laptop, sending = false, why = SendOutcome.OFFLINE, waited = 10.seconds, now = now),
        )
    }

    @Test
    fun aMessageBeingCheckedSaysSo() {
        // sc-10645: it may have gone, and the control plane asks its machine.
        val laptop = Node("laptop", online = true)
        assertEquals("Checking whether it went", onItsWay(laptop, sending = true, why = SendOutcome.CHECKING, waited = 10.seconds, now = now))
        val away = Node("laptop", online = false, lastSeenAt = now - 4.minutes)
        assertEquals(
            "laptop has been offline for 4 min. Whether it went is checked once it's back.",
            onItsWay(away, sending = false, why = SendOutcome.CHECKING, waited = 10.seconds, now = now),
        )
    }
}
