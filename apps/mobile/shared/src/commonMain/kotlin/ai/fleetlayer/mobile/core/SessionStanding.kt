package ai.fleetlayer.mobile.core

import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant

/**
 * Where an open chat's session stands. The plane's list of sessions can come back without a live one while its node or
 * the plane itself reconnects (a restart, a deploy, a network change), so a missing row means "reconnecting", and the
 * chat keeps showing the session as it was last heard. Only the session's own word (it stopped running), or its node
 * being back a while without it, says it has ended.
 */
sealed interface Standing {
    /** The fleet hasn't been heard yet. */
    data object Loading : Standing

    /** Not in the fleet, and never seen since the chat opened. */
    data object Unknown : Standing

    data class Live(val session: Session) : Standing

    /** Not heard right now: shown as last heard. */
    data class Reconnecting(val session: Session, val why: Why) : Standing

    /** It went on as another session in the same place (resumed, moved to another account): the chat follows it. */
    data class Moved(val from: Session, val to: Session) : Standing

    data class Ended(val session: Session) : Standing

    enum class Why {
        /** The plane can't be reached from the phone. */
        PLANE,

        /** Its node is offline. */
        MACHINE,

        /** The plane's list doesn't have it for now. */
        LIST,
    }

    /** The session to show: the live one or the last heard. */
    val shown: Session?
        get() = when (this) {
            is Live -> session
            is Reconnecting -> session
            is Moved -> from
            is Ended -> session
            Loading, Unknown -> null
        }
}

/** Follows one chat's session through the fleet's answers, remembering it as last heard. */
class SessionWatch(val id: String, private val grace: Duration = GRACE) {
    var last: Session? = null
        private set
    private var missingSince: Instant? = null

    /** When its node, offline, was first seen so here, and when that counts as away (sc-10532). */
    private var offlineSince: Instant? = null
    private var awayAt: Instant? = null

    /**
     * When a missing session's grace runs out, or its offline node counts as away, and it should be looked at again;
     * null while nothing waits on time.
     */
    val recheckAt: Instant? get() = listOfNotNull(missingSince?.plus(grace), awayAt).minOrNull()

    /**
     * Where it stands in `fleet`. `reachable`: the plane's latest answer came through (a failed one makes the phone
     * wait and try again).
     */
    fun standing(fleet: Fleet, loaded: Boolean, reachable: Boolean, now: Instant): Standing {
        val found = fleet.sessions.firstOrNull { it.id == id }
        if (found != null) last = found
        val known = last ?: return if (loaded) Standing.Unknown else Standing.Loading
        val node = fleet.nodes.firstOrNull { it.name == known.node }
        // An offline node is only reconnecting until it's been away a while: a deploy of the plane unlinks every node
        // for a few seconds, which mustn't read as each machine going offline.
        offlineSince = if (node?.online == false) offlineSince ?: now else null
        val at = node?.awayAt(offlineSince)
        awayAt = at?.takeIf { it > now }
        val away = at != null && at <= now
        if (found != null && found.running && found.reconnecting != true) {
            missingSince = null
            return when {
                !reachable -> Standing.Reconnecting(found, Standing.Why.PLANE)
                away -> Standing.Reconnecting(found, Standing.Why.MACHINE)
                node?.online == false -> Standing.Reconnecting(found, Standing.Why.LIST)
                else -> Standing.Live(found)
            }
        }
        // Gone on as another session in the same place: in its tab on its node.
        fleet.sessions.firstOrNull { it.running && it.id != id && it.address == known.address }?.let {
            missingSince = null
            return Standing.Moved(known, it)
        }
        if (found != null && !found.running) {
            missingSince = null
            return Standing.Ended(found)
        }
        if (!reachable || !loaded) return Standing.Reconnecting(known, Standing.Why.PLANE)
        // Its node is away: the session may well come back with it, and the wait starts again once it's back.
        if (away || (node == null && known.sharedBy == null)) {
            missingSince = null
            return Standing.Reconnecting(known, Standing.Why.MACHINE)
        }
        if (node?.online == false) {
            missingSince = null
            return Standing.Reconnecting(known, Standing.Why.LIST)
        }
        if (found?.reconnecting == true) {
            missingSince = null
            return Standing.Reconnecting(known, Standing.Why.LIST)
        }
        val since = missingSince ?: now.also { missingSince = it }
        return if (now - since < grace) Standing.Reconnecting(known, Standing.Why.LIST) else Standing.Ended(known)
    }

    companion object {
        /** How long a session can be missing from the list, with its node there, before it counts as ended. */
        val GRACE: Duration = 45.seconds
    }
}
