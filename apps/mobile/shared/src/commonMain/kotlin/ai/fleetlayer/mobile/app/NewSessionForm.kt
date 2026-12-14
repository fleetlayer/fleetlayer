package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Copy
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
    /** The fleet's sessions as the app has them now: where a start whose answer was lost is looked for. */
    private val listed: () -> List<Session> = { emptyList() },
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
        private set
    var manager: String? by mutableStateOf(null)
    /** Blank: the harness's own default. */
    var model by mutableStateOf("")
    /** The model is typed rather than picked from the harness's list. */
    var typesModel by mutableStateOf(false)
    /** One of the node's presets, which brings its own harness and model. */
    var preset: String? by mutableStateOf(null)
        private set
    var folder by mutableStateOf("")
    var prompt by mutableStateOf("")
    var tier: Int? by mutableStateOf(null)

    var starting by mutableStateOf(false)
        private set
    var failed: String? by mutableStateOf(null)
        private set
    /** The start opened its session, which waits at a screen only someone at the computer can answer: [failed] says which. */
    var opened: Started? by mutableStateOf(null)
        private set

    /**
     * What the sheet says about [opened] in the phone's own words, when the computer named the screen it waits at
     * (sc-12892): the [failed] text is written for agents (the user, the files to change). Null to show that text.
     */
    var waits: Waits? by mutableStateOf(null)
        private set

    val chosen: StartNode? get() = options?.node(node)

    /** Why the chosen node has no room; it can still be chosen. */
    val warning: String? get() = chosen?.full

    /**
     * The harness the start runs: the preset's, else the one chosen.
     */
    private val runs: String? get() = preset?.let { p -> chosen?.presets?.firstOrNull { it.name == p }?.harness } ?: harness

    /** The name the computer gives a start with none typed (sc-12517), shown in the empty Name field. */
    val defaultName: String? get() = runs?.let { chosen?.defaultTabs?.get(it) }

    /** The folder the computer makes for a start with none chosen: under the name typed, else the default name. */
    val defaultFolder: String? get() {
        val node = chosen?.takeIf { it.namesItself } ?: return null
        val named = name.trim().ifEmpty { defaultName } ?: return null
        return node.folderFor(named)
    }

    /**
     * A folder typed is a path on the computer (`/…` or `~/…`). A computer that names its own sessions takes a start
     * with no name and no folder; an older control plane needs both.
     */
    val canStart: Boolean get() {
        val node = chosen ?: return false
        if (starting) return false
        val typed = folder.trim()
        val folderOk = if (typed.isEmpty()) node.namesItself else typed.startsWith("/") || typed.startsWith("~/")
        return folderOk && (name.isNotBlank() || node.namesItself)
    }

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
        // The fleet's suggestion, else one of the person's own or nobody's with room. Never a team's or the
        // organisation's on its own: others read sessions there, so the person picks that themselves (sc-10303).
        if (got.node(node) == null) choose(got.suggested ?: got.nodes.firstOrNull { it.full == null && it.sharedWith == null }?.node)
    }

    /** The models the chosen harness may pick from; empty when the node doesn't know them, so one is typed. */
    val models: List<String> get() = harness?.let { chosen?.models?.get(it) }.orEmpty()

    /** Picks a harness; the model goes back to the harness's default. */
    fun chooseHarness(next: String?) {
        if (next == harness) return
        harness = next
        model = ""
        typesModel = false
    }

    /** Picks one of the node's presets, or none (null). */
    fun choosePreset(next: String?) {
        preset = next?.takeIf { name -> chosen?.presets?.any { it.name == name } == true }
    }

    /** Picks a node, and its defaults for what depends on it. */
    fun choose(next: String?) {
        node = next
        val n = options?.node(next)
        preset = null
        chooseHarness(n?.harnesses?.let { h -> if ("claude" in h) "claude" else h.firstOrNull() })
        manager = n?.managers?.firstOrNull()
        if (folder.isBlank() || n?.folders?.contains(folder) != true) folder = n?.folders?.firstOrNull() ?: ""
    }

    fun request(): NewSession = NewSession(
        tab = name, cwd = folder, node = node,
        // A preset brings its own harness and model.
        harness = harness.takeIf { preset == null }, model = model.takeIf { preset == null }, preset = preset,
        // The node's own default when the first is chosen: nothing to name.
        manager = manager?.takeIf { it != chosen?.managers?.firstOrNull() },
        prompt = prompt, tier = tier,
    )

    /**
     * Starts it: what started, or null with [failed] saying why. An answer that never came may still have started it,
     * so the fleet's list is looked at for a while before that's called a failure (sc-12521).
     */
    suspend fun start(): Started? {
        if (!canStart) return null
        starting = true
        failed = null
        opened = null
        waits = null
        val asked = request()
        try {
            return client.start(asked)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (e == APIError.Unreachable) lookFor(asked)?.let { return it }
            opened = (e as? APIError.Refused)?.opened
            waits = opened?.let { Waits.of(it, runs, folder.trim().ifEmpty { defaultFolder }) }
            failed = (e as? APIError)?.let(::words) ?: "Couldn't start it."
            return null
        } finally {
            starting = false
        }
    }

    /** The session `asked` would have made, if the fleet lists it within [LOOK_FOR] tries. */
    private suspend fun lookFor(asked: NewSession): Started? {
        // With no name typed, the computer named it: nothing to know it by.
        if (asked.tab.isBlank()) return null
        repeat(LOOK_FOR) { attempt ->
            listed().firstOrNull { it.node == asked.node && it.tab == asked.tab && it.running }?.let { return Started(it.node, asked.tab, it.sessionId) }
            if (attempt < LOOK_FOR - 1) wait(LOOK_EVERY)
        }
        return null
    }

    companion object {
        /** The waits before each new try at loading: about 3.5 seconds in all, enough for a control plane to restart. */
        val LOAD_RETRIES = listOf(500.milliseconds, 1000.milliseconds, 2000.milliseconds)

        /** How often, and how many times, a start whose answer was lost is looked for in the list: about 10 seconds. */
        val LOOK_EVERY = 500.milliseconds
        const val LOOK_FOR = 20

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

/** A started session that waits at a screen only someone at the computer can answer: what to say, and [command] to reach it. */
data class Waits(val words: String, val command: String) {
    /**
     * The command as the sheet shows it: its spaces don't break, so it wraps as one piece, never "fleetlayer" at the end
     * of a line and "attach" at the start of the next (craftsman, 14 Dec). Copy takes [command], with plain spaces.
     */
    val shown: String get() = command.replace(' ', '\u00A0')

    companion object {
        /** Null for a screen the phone has no words for, or none named (an older computer). */
        fun of(opened: Started, harness: String?, folder: String?): Waits? {
            val name = when (harness) {
                null -> return null
                "claude" -> "Claude Code"
                else -> harness.replaceFirstChar { it.uppercase() }
            }
            val command = Copy.NewSession.Setup.command(shellWord(opened.tab))
            val words = when (opened.screen) {
                "first-run" -> Copy.NewSession.Setup.firstRun(name, opened.node, command)
                "login" -> Copy.NewSession.Setup.login(name, opened.node, command)
                "trust" -> Copy.NewSession.Setup.trust(name, folder ?: return null, opened.node, command)
                else -> return null
            }
            return Waits(words, command)
        }

        /** A name as a shell reads it: bare when it's plain, else in single quotes. */
        internal fun shellWord(name: String): String =
            if (name.isNotEmpty() && name.all { it.isLetterOrDigit() || it in "-_.@:/" }) name else "'" + name.replace("'", "'\\''") + "'"
    }
}
