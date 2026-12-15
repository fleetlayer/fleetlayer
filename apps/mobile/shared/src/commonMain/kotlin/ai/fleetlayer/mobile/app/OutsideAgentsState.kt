package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutsideAgentList
import ai.fleetlayer.mobile.core.OutsideAnswer
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.addOutsideAgent
import ai.fleetlayer.mobile.core.clearOutsideInbox
import ai.fleetlayer.mobile.core.newOutsideKey
import ai.fleetlayer.mobile.core.outsideAgents
import ai.fleetlayer.mobile.core.outsideInbox
import ai.fleetlayer.mobile.core.removeOutsideAgent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException

/** A key just made, shown once: for the agent at [address]. [added]: the agent was added with it, not given a new one. */
class MadeKey(val address: String, val key: String, val added: Boolean) {
    // Never in a log line.
    override fun toString(): String = "MadeKey($address)"
}

/**
 * Settings › Outside agents' state (sc-12803): the person's outside agents (an admin's: everyone's), adding one, a new
 * key, removing one, and one agent's answers. A key is held here only to be shown once, never kept anywhere else.
 * Refusals show in the control plane's own words.
 */
class OutsideAgentsState(private val client: Client<out Transport>) {
    var list: OutsideAgentList? by mutableStateOf(null)
        private set
    var loadFailed: String? by mutableStateOf(null)
        private set

    /** What the add form holds: `kiwi` and `muse` make `kiwi@muse`. */
    var name by mutableStateOf("")
    var app by mutableStateOf("")

    var busy by mutableStateOf(false)
        private set

    /** Why the last change didn't go through. */
    var failed: String? by mutableStateOf(null)
        private set

    /** What the last change did, for the line that says so. */
    var done: String? by mutableStateOf(null)
        private set

    var made: MadeKey? by mutableStateOf(null)
        private set

    /** The answers of the agent whose page is open. */
    var inboxOf: String? by mutableStateOf(null)
        private set
    var answers: List<OutsideAnswer>? by mutableStateOf(null)
        private set
    var inboxFailed: String? by mutableStateOf(null)
        private set

    /** The address the add form makes. */
    val address: String get() = "${name.trim().lowercase()}@${app.trim().lowercase()}"

    val canAdd: Boolean get() = !busy && PART.matches(name.trim()) && PART.matches(app.trim())

    suspend fun load() {
        try {
            list = client.outsideAgents()
            loadFailed = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (list == null) loadFailed = words(e, "Couldn't reach the fleet.")
        }
    }

    /** Adds the agent the form names; its key is [made]. True when it went through. */
    suspend fun add(): Boolean {
        if (!canAdd) return false
        val address = address
        return change {
            val key = client.addOutsideAgent(address)
            made = MadeKey(address, key, added = true)
            name = ""
            app = ""
            done = null
            load()
        }
    }

    /** Gives it a new key, [made]; the old one stops working. */
    suspend fun newKey(address: String): Boolean = change {
        made = try {
            MadeKey(address, client.newOutsideKey(address), added = false)
        } catch (e: APIError.Refused) {
            // A phone's passkey counts for ten minutes after it signed in, so later the plane refuses: say where it works.
            if (!e.reason.contains("passkey")) throw e
            throw APIError.Refused(PASSKEY_ELSEWHERE)
        }
        done = null
    }

    suspend fun remove(address: String): Boolean = change {
        client.removeOutsideAgent(address)
        if (made?.address == address) made = null
        done = "Removed $address. Its key no longer works."
        load()
    }

    /** Reads `address`'s answers, for its page. */
    suspend fun openInbox(address: String) {
        if (inboxOf != address) {
            inboxOf = address
            answers = null
        }
        inboxFailed = null
        try {
            val got = client.outsideInbox(address)
            if (inboxOf == address) answers = got
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (inboxOf == address) inboxFailed = words(e, "Couldn't read them.")
        }
    }

    suspend fun clearInbox(address: String): Boolean = change {
        client.clearOutsideInbox(address)
        if (inboxOf == address) answers = emptyList()
        done = "Answers for $address deleted."
        load()
    }

    /** Forgets the key shown, once the page showing it goes: it isn't shown again. */
    fun forgetKey() {
        made = null
    }

    /** Forgets what the last change said, for a page just opened. */
    fun settle() {
        failed = null
        done = null
    }

    private suspend fun change(work: suspend () -> Unit): Boolean {
        if (busy) return false
        busy = true
        failed = null
        try {
            work()
            return true
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError.NotFound) {
            failed = "That outside agent isn't there any more."
            load()
            return false
        } catch (e: Exception) {
            failed = words(e, "That didn't go through.")
            return false
        } finally {
            busy = false
        }
    }

    companion object {
        /** A new key refused for want of a recent passkey, which the dashboard asks for. */
        const val PASSKEY_ELSEWHERE = "A new key needs a passkey from the last ten minutes. Make it from the dashboard: People, then Outside agents."

        /** A name or an app, as the control plane takes them. */
        private val PART = Regex("[A-Za-z0-9][A-Za-z0-9._-]{0,63}")

        /** The control plane's words for a refusal, as a sentence. */
        internal fun words(e: Exception, otherwise: String): String = when (e) {
            is APIError.Refused -> sentence(e.reason)
            is APIError.Conflict -> sentence(e.reason)
            APIError.NotFound -> "This fleet doesn't have outside agents yet."
            APIError.Unreachable -> "Couldn't reach the fleet."
            APIError.TooManyRequests -> "Too many at once. Try again in a minute."
            else -> otherwise
        }

        private fun sentence(s: String): String {
            val t = s.trim().ifEmpty { return "Refused." }
            val first = t.replaceFirstChar { it.uppercaseChar() }
            return if (first.last() in ".!?") first else "$first."
        }
    }
}
