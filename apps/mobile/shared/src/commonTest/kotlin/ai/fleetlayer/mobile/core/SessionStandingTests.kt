package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant

/** An open chat's session through reconnects, restarts and real endings (the chat never blanks on a blip). */
class SessionStandingTests {
    private val t0 = Instant.parse("2026-12-06T00:00:00Z")
    private val mac = Node("mac", online = true)
    private val live = Session(node = "mac", sessionId = "s1", tab = "review")
    private fun fleet(vararg sessions: Session, nodes: List<Node> = listOf(mac)) = Fleet(sessions = sessions.toList(), nodes = nodes)

    @Test
    fun aSessionMissingFromOneAnswerIsReconnectingNotGone() {
        val watch = SessionWatch(live.id)
        assertIs<Standing.Live>(watch.standing(fleet(live), loaded = true, reachable = true, now = t0))
        val missing = watch.standing(fleet(), loaded = true, reachable = true, now = t0 + 1.seconds)
        assertEquals(Standing.Reconnecting(live, Standing.Why.LIST), missing)
        assertIs<Standing.Live>(watch.standing(fleet(live), loaded = true, reachable = true, now = t0 + 2.seconds))
    }

    @Test
    fun itCountsAsEndedOnlyAfterItsNodeHasBeenBackAWhileWithoutIt() {
        val watch = SessionWatch(live.id)
        watch.standing(fleet(live), loaded = true, reachable = true, now = t0)
        // The node restarts: offline, so the wait doesn't start.
        val away = watch.standing(fleet(nodes = listOf(Node("mac", online = false))), loaded = true, reachable = true, now = t0 + 10.seconds)
        assertEquals(Standing.Reconnecting(live, Standing.Why.MACHINE), away)
        assertEquals(null, watch.recheckAt)
        // Back, without the session: the grace starts now.
        assertIs<Standing.Reconnecting>(watch.standing(fleet(), loaded = true, reachable = true, now = t0 + 100.seconds))
        assertEquals(t0 + 100.seconds + SessionWatch.GRACE, watch.recheckAt)
        assertIs<Standing.Reconnecting>(watch.standing(fleet(), loaded = true, reachable = true, now = t0 + 100.seconds + SessionWatch.GRACE - 1.seconds))
        assertEquals(Standing.Ended(live), watch.standing(fleet(), loaded = true, reachable = true, now = t0 + 100.seconds + SessionWatch.GRACE))
    }

    @Test
    fun anUnreachablePlaneKeepsTheSessionAsLastHeard() {
        val watch = SessionWatch(live.id)
        watch.standing(fleet(live), loaded = true, reachable = true, now = t0)
        assertEquals(Standing.Reconnecting(live, Standing.Why.PLANE), watch.standing(fleet(live), loaded = true, reachable = false, now = t0 + 1.seconds))
        // However long it lasts, an unreachable plane never ends a session.
        assertEquals(Standing.Reconnecting(live, Standing.Why.PLANE), watch.standing(fleet(), loaded = true, reachable = false, now = t0 + 600.seconds))
    }

    @Test
    fun theSessionsOwnWordEndsItAtOnce() {
        val watch = SessionWatch(live.id)
        watch.standing(fleet(live), loaded = true, reachable = true, now = t0)
        val stopped = live.copy(running = false)
        assertEquals(Standing.Ended(stopped), watch.standing(fleet(stopped), loaded = true, reachable = true, now = t0 + 1.seconds))
    }

    @Test
    fun aSessionThatGoesOnInItsPlaceIsFollowed() {
        val watch = SessionWatch(live.id)
        watch.standing(fleet(live), loaded = true, reachable = true, now = t0)
        val next = Session(node = "mac", sessionId = "s2", tab = "review")
        val stopped = live.copy(running = false)
        assertEquals(Standing.Moved(stopped, next), watch.standing(fleet(stopped, next), loaded = true, reachable = true, now = t0 + 1.seconds))
        assertEquals(Standing.Moved(stopped, next), watch.standing(fleet(next), loaded = true, reachable = true, now = t0 + 2.seconds))
    }

    @Test
    fun aRowThePlaneKeepsWhileReconnectingIsShownAsLastHeard() {
        val watch = SessionWatch(live.id)
        val kept = live.copy(reconnecting = true)
        assertEquals(Standing.Reconnecting(kept, Standing.Why.LIST), watch.standing(fleet(kept), loaded = true, reachable = true, now = t0))
        assertEquals(null, watch.recheckAt)
    }

    @Test
    fun beforeTheFleetIsHeardNothingIsSaid() {
        val watch = SessionWatch(live.id)
        assertEquals(Standing.Loading, watch.standing(Fleet(), loaded = false, reachable = false, now = t0))
        assertEquals(Standing.Unknown, watch.standing(fleet(), loaded = true, reachable = true, now = t0))
    }
}
