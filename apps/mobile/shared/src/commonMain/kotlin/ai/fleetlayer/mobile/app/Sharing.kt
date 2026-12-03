package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionShare
import ai.fleetlayer.mobile.core.ShareLength
import ai.fleetlayer.mobile.core.ShareLevel
import ai.fleetlayer.mobile.core.SharePeople
import ai.fleetlayer.mobile.core.Shared
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.endShare
import ai.fleetlayer.mobile.core.share
import ai.fleetlayer.mobile.core.sharePeople
import ai.fleetlayer.mobile.core.shareTarget
import ai.fleetlayer.mobile.core.shares
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException

/**
 * A session's Share sheet: whom it's shared with, and sharing it with a person or a team, to read or to chat, as the
 * dashboard's Share pane does. Everything goes through the control plane as the person this device acts for, which
 * decides it and records it as theirs; Share shows only when it says they may share the session.
 *
 * Chat lets whoever it's shared with approve the session's prompts as the person, so the control plane takes a chat
 * share only with the person's passkey used in the last ten minutes. The app asks for it first ([SignIn.passkeyAgain])
 * and sends nothing when that didn't happen.
 */
@Stable
class Sharing internal constructor(
    private val client: Client<Transport>,
    private val signIn: SignIn,
    /** The fleet's address, for its sign-in service. */
    private val fleet: String,
    session: Session,
) {
    /** `session:<id>@<node>`: by ID, so a renamed tab keeps its shares. */
    val target: String = session.shareTarget

    /** Whether the control plane says the person may share it: Share shows only then. */
    var mayShare: Boolean by mutableStateOf(false)
        private set
    var shares: List<SessionShare> by mutableStateOf(emptyList())
        private set
    var people: SharePeople by mutableStateOf(SharePeople())
        private set

    /** Whom: a handle, or `team:<name>`. */
    var to: String by mutableStateOf("")
    var level: ShareLevel by mutableStateOf(ShareLevel.READ)
    var length: ShareLength by mutableStateOf(ShareLength.DAY)

    var busy: Boolean by mutableStateOf(false)
        private set

    /** Why the last press didn't go through, in words for the screen. */
    var problem: String? by mutableStateOf(null)
        private set

    /** A share that waits for someone's approval, said once. */
    var waiting: String? by mutableStateOf(null)
        private set

    val canShare: Boolean get() = !busy && to.isNotBlank()

    /** Whether it may be shared, its shares, and whom it may go to. Says nothing when the fleet can't be asked. */
    suspend fun load() {
        try {
            val read = client.shares(target)
            mayShare = read.mayShare
            shares = read.shares
            if (read.mayShare) people = client.sharePeople(target)
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError) {
        }
    }

    /** Shares it with [to] as chosen: for chat, only after the person's passkey. */
    suspend fun share() {
        val whom = to.trim()
        if (whom.isEmpty() || busy) return
        problem = null
        waiting = null
        busy = true
        try {
            if (level == ShareLevel.CHAT) {
                when (val asked = signIn.passkeyAgain(fleet)) {
                    PasskeyAgain.Done -> {}
                    PasskeyAgain.Cancelled -> return
                    is PasskeyAgain.Unavailable -> {
                        problem = asked.text
                        return
                    }
                }
            }
            when (val done = client.share(target, whom, level, length.until(DisplayClock.now))) {
                is Shared.Done -> {}
                is Shared.Pending -> waiting = "That share waits for an approval: ${done.reason ?: "it starts once someone approves it."}"
            }
            to = ""
            refresh()
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError) {
            problem = words(e)
        } finally {
            busy = false
        }
    }

    /** Stops a share. */
    suspend fun end(share: SessionShare) {
        if (busy) return
        problem = null
        waiting = null
        busy = true
        try {
            client.endShare(share.id)
            shares = shares.filter { it.id != share.id }
            refresh()
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError) {
            problem = words(e)
        } finally {
            busy = false
        }
    }

    private suspend fun refresh() {
        try {
            shares = client.shares(target).shares
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError) {
        }
    }

    private fun words(e: APIError): String = when (e) {
        // The control plane's own words: not theirs to share, nobody of that name, a chat share without a passkey.
        is APIError.Refused -> e.reason
        is APIError.Conflict -> e.reason
        APIError.Unreachable -> "No answer from the fleet. Try again."
        APIError.NotFound -> "This fleet can't share sessions yet."
        APIError.SignedOut -> "This phone is signed out of the fleet."
        else -> "That didn't work. Try again."
    }
}
