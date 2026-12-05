package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.NewSession
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.StartNode
import ai.fleetlayer.mobile.core.StartOptions
import ai.fleetlayer.mobile.core.Started
import ai.fleetlayer.mobile.core.Transport
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.delay

/**
 * The New Session pane's state (sc-9584): what the fleet offers ([StartOptions]), what the person chose, and the
 * start itself. The node starts as the one with the most room; each choice that depends on the node (its harnesses,
 * session managers, folders) goes back to that node's default when the node changes.
 */
class NewSessionForm(
    private val client: Client<out Transport>,
    /** How long it waits before asking again after a failed load. */
    private val wait: suspend (Duration) -> Unit = { delay(it) },
) {
    var options: StartOptions? by mutableStateOf(null)
        private set
    var loadFailed: String? by mutableStateOf(null)
        private set
    var loading by mutableStateOf(false)
        private set

    var name by mutableStateOf("")
    var node: String? by mutableStateOf(null)
        private set
    var harness: String? by mutableStateOf(null)
    var manager: String? by mutableStateOf(null)
    var model by mutableStateOf("")
    var folder by mutableStateOf("")
    var prompt by mutableStateOf("")
    var tier: Int? by mutableStateOf(null)

    var starting by mutableStateOf(false)
        private set
    var failed: String? by mutableStateOf(null)
        private set

    val chosen: StartNode? get() = options?.node(node)

    /** Why the chosen node has no room; it can still be chosen. */
    val warning: String? get() = chosen?.full

    val canStart: Boolean get() = !starting && chosen != null && name.isNotBlank() && folder.trim().startsWith("/")

    /**
     * Asks the fleet what it offers. A failure that may pass (the control plane restarting, a dropped connection) is
     * asked again a few times, a little later each time, before anything is said.
     */
    suspend fun load() {
        loading = true
        loadFailed = null
        val got: StartOptions = try {
            var attempt = 0
            var answer: StartOptions? = null
            while (answer == null) {
                try {
                    answer = client.startOptions()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    val temporary = e !is APIError || e.isTemporary
                    if (!temporary || attempt >= LOAD_RETRIES.size) {
                        loadFailed = loadWords(e)
                        return
                    }
                    wait(LOAD_RETRIES[attempt])
                    attempt += 1
                }
            }
            checkNotNull(answer)
        } finally {
            loading = false
        }
        loadFailed = null
        options = got
        if (got.node(node) == null) choose(got.suggested ?: got.nodes.firstOrNull { it.full == null }?.node ?: got.nodes.firstOrNull()?.node)
    }

    /** Picks a node, and its defaults for what depends on it. */
    fun choose(next: String?) {
        node = next
        val n = options?.node(next)
        harness = n?.harnesses?.let { h -> if ("claude" in h) "claude" else h.firstOrNull() }
        manager = n?.managers?.firstOrNull()
        if (folder.isBlank() || n?.folders?.contains(folder) != true) folder = n?.folders?.firstOrNull() ?: ""
    }

    fun request(): NewSession = NewSession(
        tab = name, cwd = folder, node = node, harness = harness, model = model,
        // The node's own default when the first is chosen: nothing to name.
        manager = manager?.takeIf { it != chosen?.managers?.firstOrNull() },
        prompt = prompt, tier = tier,
    )

    /** Starts it: what started, or null with [failed] saying why. */
    suspend fun start(): Started? {
        if (!canStart) return null
        starting = true
        failed = null
        try {
            return client.start(request())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            failed = (e as? APIError)?.let(::words) ?: "Couldn't start it."
            return null
        } finally {
            starting = false
        }
    }

    companion object {
        /** The waits before each new try at loading: about 3.5 seconds in all, enough for a control plane to restart. */
        val LOAD_RETRIES = listOf(500.milliseconds, 1000.milliseconds, 2000.milliseconds)

        /** Why loading failed: about reaching the fleet, never about one machine, since no machine was asked. */
        private fun loadWords(e: Exception): String = when (e) {
            is APIError.Refused -> e.reason
            APIError.NotFound -> "This fleet can't start sessions from the app yet."
            else -> "Couldn't reach the fleet."
        }

        private fun words(e: APIError): String = when (e) {
            is APIError.Refused -> e.reason
            is APIError.Conflict -> e.reason
            APIError.NodeOffline -> "That machine is offline."
            APIError.Unreachable -> "Couldn't reach the fleet."
            APIError.TooManyRequests -> "Too many at once. Try again in a minute."
            APIError.NotFound -> "This fleet can't start sessions from the app yet."
            else -> e.message ?: "Couldn't start it."
        }

        /** The session a start made, once the fleet lists it. */
        fun find(sessions: List<Session>, started: Started): Session? = sessions.firstOrNull {
            it.node == started.node && (it.sessionId == started.sessionId || (started.sessionId == null && it.tab == started.tab && it.running))
        }
    }
}
