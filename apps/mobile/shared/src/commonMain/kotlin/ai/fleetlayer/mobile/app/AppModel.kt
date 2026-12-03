package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.AccountUsage
import ai.fleetlayer.mobile.core.Backoff
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Fleet
import ai.fleetlayer.mobile.core.FleetView
import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionSection
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.TranscriptSearch
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.arrange
import ai.fleetlayer.mobile.core.iconRule
import ai.fleetlayer.mobile.core.search
import ai.fleetlayer.mobile.core.statusMark
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlin.random.Random
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** How the link to the control plane is, for the one quiet line the lists show when it isn't fine. */
enum class Link { FINE, CONNECTING, WAITING, SIGNED_OUT }

/** One fleet the phone is signed in to. */
data class Account(
    /** Empty for the first fleet ever connected. */
    val id: String,
    /** The control plane's address (`https://fleet.example.com`). */
    val address: String,
    val handle: String,
) {
    val host: String get() = address.substringAfter("://").substringBefore('/').substringBefore(':').ifEmpty { address }
}

/** Where a search's hit is: a session (by its ID in the fleet), the subagent it's in, and the line's offset. */
data class Reach(val session: String, val agent: String?, val offset: Long)

/**
 * Everything the screens show, and the work behind it: following the fleet. The port of the iPhone app's `AppModel`
 * as far as the shell and the Sessions screen need it.
 *
 * Its state is Compose snapshot state (`mutableStateOf`), read as plain properties: the same shape as the Swift
 * `@Observable` it replaces, so each screen redraws only for what it read, with no flows to collect, and a test reads
 * it directly. Its work runs in [scope]: the app's main dispatcher, or a test's.
 *
 * A session's conversation, saying and the outbox are in [chats], one for the fleet shown. What it keeps on the phone
 * goes through [PhoneStore] and [PictureStore] (`stores`, `pictures`): in memory until stage 4 writes them to the
 * phone's storage.
 *
 * Seams for the parts still to come:
 * - Approvals, Settings, Usage and sign-in (part 3): [approvalsShown] and [approvalsPending] drive the Approvals tab;
 *   [usage] and [usageTrend] are ready for the Usage screen; [connect] takes the place of the demo once there's a
 *   network transport (stage 4).
 */
class AppModel(
    private val scope: CoroutineScope,
    /** What carries a fleet's requests: the demo's server for now, the HTTP client from stage 4. */
    private val transport: (Account) -> Transport,
    accounts: List<Account>,
    settings: ViewSettings = ViewSettings(),
    /** Where the settings are kept: called on every change. */
    private val keepSettings: (ViewSettings) -> Unit = {},
    /** The pictures of the app (`-frozen`): every pulse is caught at the same point, so it doesn't move. */
    val frozen: Boolean = false,
    private val jitter: () -> Double = { Random.nextDouble() },
    /** Where each fleet's outbox, sent messages, drafts and conversations are kept. */
    private val stores: (Account) -> PhoneStore = memoryStores(),
    /** Where each fleet's picked pictures are kept, made small enough to send. */
    private val pictures: (Account) -> PictureStore = memoryPictures { bytes, _ -> bytes },
) {
    /** Every fleet the phone is signed in to, and the one being shown. */
    var accounts: List<Account> by mutableStateOf(accounts)
        private set
    var current: Account? by mutableStateOf(null)
        private set

    /** How many sessions wait on the person in each of the other fleets, by the fleet's ID. */
    var waiting: Map<String, Int> by mutableStateOf(emptyMap())
        private set
    var fleet: Fleet by mutableStateOf(Fleet())
        private set

    /** Sessions as the list shows them, worked out when the fleet or the view's settings change, not on every draw. */
    var sections: List<SessionSection> by mutableStateOf(emptyList())
        private set
    var loaded: Boolean by mutableStateOf(false)
        private set
    var link: Link by mutableStateOf(Link.CONNECTING)
        private set

    private var settingsState by mutableStateOf(settings)
    var settings: ViewSettings
        get() = settingsState
        set(value) {
            val old = settingsState
            if (value == old) return
            settingsState = value
            if (value.grouping != old.grouping || value.order != old.order) rearrange()
            keepSettings(value)
        }

    /** Why the last change to icons or groups wasn't saved, to show once. */
    var viewProblem: String? by mutableStateOf(null)

    /**
     * A change to the person's view that the control plane hasn't confirmed yet: shown at once, whatever the fleet's
     * next answer still says.
     */
    private var pendingView: FleetView? by mutableStateOf(null)

    /** How the person likes their fleet shown: icons and their own groups, the same on all their devices. */
    val view: FleetView get() = pendingView ?: fleet.view ?: FleetView()

    /** A place in a session to show on opening it, from a search's hit (part 2 scrolls there). */
    var reach: Reach? by mutableStateOf(null)

    /** Whether this phone answers for the fleet, so the Approvals tab shows (part 3), and how many requests wait. */
    var approvalsShown: Boolean by mutableStateOf(false)
    var approvalsPending: Int by mutableStateOf(0)

    /** The current fleet's client, for the screens still to come. */
    var client: Client<Transport>? = null
        private set

    /** The shown fleet's conversations, outbox and drafts. */
    var chats: Chats? by mutableStateOf(null)
        private set

    private var following: Job? = null
    private var watching: List<Job> = emptyList()
    private var savingView: Job? = null

    init {
        accounts.firstOrNull()?.let { enter(it) }
    }

    /** Shows another of the fleets the phone is signed in to. */
    fun show(account: Account) {
        if (account == current) return
        leave()
        enter(account)
    }

    /** Stops everything it runs. */
    fun close() {
        leave()
        scope.cancel()
    }

    private fun leave() {
        following?.cancel()
        savingView?.cancel()
        for (job in watching) job.cancel()
        watching = emptyList()
        chats?.close()
        chats = null
        pendingView = null
        viewProblem = null
        reach = null
        current = null
        client = null
        fleet = Fleet()
        loaded = false
        sections = emptyList()
    }

    private fun enter(account: Account) {
        current = account
        val client = Client(transport(account))
        this.client = client
        chats = Chats(scope, client, stores(account), pictures(account), fleet = { fleet }, settings = { settings }, jitter = jitter)
        link = Link.CONNECTING
        following = scope.launch { follow(client) }
        watchOthers()
    }

    /** Holds one request open with the control plane; it answers when this person's fleet changes. */
    private suspend fun follow(client: Client<Transport>) {
        val backoff = Backoff()
        while (true) {
            try {
                val next = if (loaded) client.fleet(after = fleet) else client.fleet()
                if (next != null) {
                    take(next)
                    loaded = true
                    chats?.prefetch()
                }
                link = Link.FINE
                backoff.succeeded()
                // Back online: anything waiting in the outbox goes now.
                chats?.send()
            } catch (e: CancellationException) {
                throw e
            } catch (e: APIError) {
                if (e == APIError.SignedOut) {
                    link = Link.SIGNED_OUT
                    return
                }
                link = Link.WAITING
                delay(backoff.next(jitter()))
            }
        }
    }

    /** Follows the other fleets just enough to say how many of their sessions wait on the person. */
    private fun watchOthers() {
        for (job in watching) job.cancel()
        waiting = waiting.filterKeys { id -> accounts.any { it.id == id } && id != current?.id }
        watching = accounts.filter { it.id != current?.id }.map { account ->
            val client = Client(transport(account))
            scope.launch {
                var held = Fleet()
                val backoff = Backoff()
                while (true) {
                    try {
                        val next = if (held.etag == null) client.fleet() else client.fleet(after = held)
                        if (next != null) {
                            held = next
                            val count = next.sessions.count { statusMark(it, DisplayClock.now, justFinished = null) == StatusMark.NEEDS_YOU }
                            if (waiting[account.id] != count) waiting = waiting + (account.id to count)
                        }
                        backoff.succeeded()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: APIError) {
                        if (e == APIError.SignedOut) return@launch
                        delay(backoff.next(jitter()))
                    }
                }
            }
        }
    }

    // Sessions

    fun session(id: String): Session? = fleet.sessions.firstOrNull { it.id == id }

    /** The account that runs a session's node, whose home folder is shown as `~`. */
    fun user(of: Session): String? = fleet.nodes.firstOrNull { it.name == of.node }?.user

    /** The fleet as just heard. Nothing is set that hasn't changed: every screen that reads it would be drawn again. */
    private fun take(next: Fleet) {
        if (next == fleet) return
        fleet = next
        rearrange()
    }

    private fun rearrange() {
        val next = arrange(fleet.sessions.filter { it.running }, fleet.nodes, settings.grouping, settings.order, view)
        if (next != sections) sections = next
    }

    /** Marks a session read or unread, or (un)muted: shown at once; the fleet's next answer confirms it. */
    fun mark(session: Session, read: Boolean? = null, muted: Boolean? = null) {
        val client = client ?: return
        val i = fleet.sessions.indexOfFirst { it.id == session.id }
        if (i >= 0) {
            val s = fleet.sessions[i]
            val marked = s.copy(mark = s.mark.copy(unread = read?.let { !it } ?: s.mark.unread, muted = muted ?: s.mark.muted))
            fleet = fleet.copy(sessions = fleet.sessions.toMutableList().also { it[i] = marked })
            rearrange()
        }
        scope.launch {
            // Not said when it fails: the fleet's next answer puts the mark back as it was.
            try {
                client.mark(session, read = read, muted = muted)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
            }
        }
    }

    /**
     * Changes the person's view: on screen at once, then saved; when another device changed it meanwhile, the change
     * is made again on top of theirs.
     */
    fun changeView(change: (FleetView) -> FleetView) {
        val new = change(view)
        if (new == view) return
        pendingView = new
        rearrange()
        val previous = savingView
        savingView = scope.launch {
            previous?.join()
            val client = client ?: return@launch
            var sending = new
            for (attempt in 0 until 3) {
                try {
                    val kept = client.putView(sending, rev = fleet.viewRev ?: 0)
                    fleet = fleet.copy(view = kept.view, viewRev = kept.rev)
                    break
                } catch (e: CancellationException) {
                    throw e
                } catch (e: APIError) {
                    // Refused as it stands (a name the control plane won't keep): said, not dropped silently.
                    if (e is APIError.Refused) viewProblem = e.reason
                    if (e !is APIError.Conflict) break
                    val theirs = runCatching { client.view() }.getOrNull() ?: break
                    fleet = fleet.copy(view = theirs.view, viewRev = theirs.rev)
                    sending = change(theirs.view)
                }
            }
            // A later change is still on its way: it keeps showing until its own save ends.
            if (pendingView == new) pendingView = null
            rearrange()
        }
    }

    /** Searches every transcript the person may read. The text is asked for and shown, never kept. */
    suspend fun search(text: String): TranscriptSearch = (client ?: throw APIError.SignedOut).search(text)

    /** Each Claude account's usage, or null when the fleet couldn't be asked. */
    suspend fun usage(): List<AccountUsage>? = client?.let { runCatching { it.usage() }.getOrNull() }

    /** Burn rates and forecasts, or null when the fleet has none to give or can't be asked. */
    suspend fun usageTrend(): UsageTrend? = client?.let { runCatching { it.usageTrend() }.getOrNull() }

    // Icons

    /**
     * A session's icon: its own (a saved picture, or the one kept with the fleet), else the first rule its name
     * matches. None while icons are turned off.
     */
    fun icon(of: Session): IconChoice? {
        if (!settings.showIcons) return null
        settings.imageIcons[of.address]?.let { return IconChoice(image = it) }
        view.icons[of.address]?.let { return IconChoice(icon = it) }
        return iconRule(of.name, settings.iconRules)?.icon
    }

    /** Counts of the sessions that need the person, are working, or have finished since they looked. */
    fun counts(now: kotlin.time.Instant): Counts {
        val marks = fleet.sessions.filter { it.running }.map { statusMark(it, now, settings.justFinished?.seconds) }
        return Counts(
            needYou = marks.count { it == StatusMark.NEEDS_YOU },
            working = marks.count { it == StatusMark.WORKING },
            finished = marks.count { it == StatusMark.UNREAD || it == StatusMark.JUST_FINISHED },
        )
    }

    data class Counts(val needYou: Int, val working: Int, val finished: Int)
}

/** How long a finished session shows as just finished, as the core's rules take it. */
val ViewSettings.justFinishedFor get() = justFinished?.seconds
