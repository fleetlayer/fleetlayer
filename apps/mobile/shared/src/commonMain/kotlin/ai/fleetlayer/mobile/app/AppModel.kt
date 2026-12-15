package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.SealedSays
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.JoinHost
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.SealedDirectory
import ai.fleetlayer.mobile.core.SealedTranscripts
import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.AccountUsage
import ai.fleetlayer.mobile.core.Backoff
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Fleet
import ai.fleetlayer.mobile.core.FleetView
import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.PushOpen
import ai.fleetlayer.mobile.core.PushPermission
import ai.fleetlayer.mobile.core.PushPlatform
import ai.fleetlayer.mobile.core.PushRequests
import ai.fleetlayer.mobile.core.SealedSummaries
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionSection
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.TranscriptSearch
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.arrange
import ai.fleetlayer.mobile.core.forgetPush
import ai.fleetlayer.mobile.core.iconRule
import ai.fleetlayer.mobile.core.refreshPush as refreshFleetPush
import ai.fleetlayer.mobile.core.search
import ai.fleetlayer.mobile.core.statusMark
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlin.random.Random
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.IO
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** How the link to the control plane is, for the one quiet line the lists show when it isn't fine. */
/** The connection to the fleet. OUTDATED: the app and the control plane speak no version in common ([AppModel.mismatch]). */
enum class Link { FINE, CONNECTING, WAITING, SIGNED_OUT, OUTDATED }

/** One fleet the phone is signed in to. */
data class Account(
    /** Empty for the first fleet ever connected. */
    val id: String,
    /** The control plane's address (`https://fleet.example.com`). */
    val address: String,
    val handle: String,
    /**
     * The pins of its control plane's TLS key ([Pins], sc-11359), from the QR code it was paired with: its requests go
     * only to a server presenting one of these keys. A list, so a key's successor can be pinned beside it. Kept
     * whenever the account changes; only pairing from a scanned link sets new ones.
     */
    val pins: List<String> = emptyList(),
) {
    val host: String get() = address.substringAfter("://").substringBefore('/').substringBefore(':').ifEmpty { address }

    /** What its device token is kept under: the address, and the fleet's ID when it isn't the first. */
    val tokenName: String get() = if (id.isEmpty()) address else "$address#$id"
}

/**
 * Where a fleet's requests go: its control plane's address, this phone's device token there, and the pins of its TLS
 * key when it has them ([Account.pins]): then they go over [Network.pinned].
 */
data class Endpoint(val address: String, val token: String, val pins: List<String> = emptyList())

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
 * goes through [PhoneStore] and [PictureStore] (`stores`, `pictures`): files in the phone's storage, or memory for the
 * made-up fleet's launch and tests (`app/Launch.kt` picks).
 *
 * What the platform gives it, through [Phone] (`app/Launch.kt`): the device tokens ([TokenStore], the Keychain or a
 * file sealed by the Android Keystore), the approver keys ([ApprovalSigner] over the Secure Enclave or the Android
 * Keystore), the sign-in sheet ([SignInSheet]) and the phone's lock ([DeviceLock]).
 */
class AppModel(
    private val scope: CoroutineScope,
    /** What carries a fleet's requests: the demo's server for now, the HTTP client from stage 4. */
    private val transport: (Endpoint) -> Transport,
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
    /** Each fleet's device token. */
    private val tokens: TokenStore = MemoryTokens.demo(accounts),
    /** Where the list of fleets is kept: called on every change. */
    private val keepAccounts: (List<Account>) -> Unit = {},
    /** This phone's approver keys for each fleet. */
    private val signers: (Account) -> ApprovalSigner = { DemoSigner() },
    /** Signing in at a fleet's sign-in service, and its pages. */
    val signIn: SignIn = DemoSignIn(),
    /** The pictures saved to use as icons. */
    val iconPictures: IconPictures = MemoryIconPictures(),
    /** What the control plane lists this phone as. */
    private val deviceName: String = "Phone",
    /** The fleet shown when the app last closed, by its ID: shown first again. */
    shownFirst: String? = null,
    /** Where the fleet shown is kept, by its ID: called each time another is shown. */
    private val keepShown: (String) -> Unit = {},
    /** Called once the fleet shown was signed out of, before another is shown: the images it showed and the place go. */
    private val forgotten: () -> Unit = {},
    /** The crash reports' switch, in builds that can send them. */
    val crashReports: CrashReports? = null,
    /**
     * Changes what the share sheet reads ([Handoff]): the fleets, their sessions and the one opened last. Called off
     * the main thread.
     */
    private val keepHandoff: (Handoff.() -> Handoff) -> Unit = {},
    /** Where the system hears which sessions the person opens, to suggest them when sharing ([Phone.suggestions]). */
    private val suggestions: ShareSuggestions? = null,
    /** Push notifications on this platform: null where the app doesn't get them (the demo, the screenshots). */
    private val push: PushPlatform? = null,
    /** Whether the person said Not now to the question about notifications ([pushNotNow]), and keeping that. */
    pushLater: Boolean = false,
    private val keepPushLater: (Boolean) -> Unit = {},
    /** Where the share sheet leaves the messages it sent ([SharedMessage]), for the conversations to show. */
    private val sharedSent: Folder? = null,
    /** A fleet's plane root, as this phone handles it: null where the phone can't hold an admin key (the demo). */
    private val planeRootsFor: (Client<*>, Account) -> PlaneRoots? = { _, _ -> null },
    /** This device's sealing key and the crypto to check senders: sealed summaries open where both are given (sc-9683). */
    private val sealingKey: SealingKey = NoSealingKey,
    private val summaryCrypto: PlaneRootCrypto? = null,
    /** Where each node's signing key is pinned the first time a sealed summary from it is opened. */
    private val senderPins: TokenStore = MemoryTokens(),
    /**
     * Sending a secret to a machine with the fleet's client and this phone's approver key (sc-10401): null where the
     * phone can't (no approver key that counts yet, no sign-in service, no sealing on this platform).
     */
    private val secretSenderFor: (Client<Transport>, Approver?) -> SecretSender? = { _, _ -> null },
    /** Reads from a fleet's sign-in service, to add this phone as a reader of the person's machines (sc-10382). */
    private val issuerReads: IssuerReads? = null,
    /**
     * Sealing what the person says for each session's node (sc-10486), with this fleet's client, the approver key that
     * counts and where a message goes: null where the phone can't (the demo, no secure hardware).
     */
    /** A fleet's sealer: who seals, where a message goes, and whether the fleet's list has come in yet. */
    private val saySealingFor: (Account, () -> Approver?, (String) -> SealTarget?, () -> Boolean) -> SaySealing? = { _, _, _, _ -> null },
    /** This phone's places on its person's chains (sc-10755): null where it can't hold chain keys (the demo). */
    private val chains: Chains? = null,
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

    /** Why the control plane refused this app's version, while it does (426): its sentence, and which side upgrades. */
    var mismatch: APIError.VersionMismatch? by mutableStateOf(null)
        private set

    /** The capabilities the fleet's control plane has beyond the app API's version: features ask [planeCan]. */
    var capabilities: Set<String> by mutableStateOf(emptySet())
        private set

    /**
     * Whether the control plane has a capability of the app API (`GET /v1/contracts`): a newer feature checks first, to
     * show or hide itself. Never a protection (sealing, signatures, what the app refuses): the answer is public and
     * unsigned, so anyone between the app and the plane can change it (docs/compatibility.md, "Pins").
     */
    fun planeCan(capability: String): Boolean = capability in capabilities

    /** Whether the control plane's capabilities were asked for, or are being: once it answers, after a failed try again. */
    private var askedCapabilities = false

    private fun askCapabilities(client: Client<Transport>) {
        if (askedCapabilities) return
        askedCapabilities = true
        scope.launch {
            try {
                val heard = client.capabilities()
                // Another fleet may have been opened meanwhile.
                if (this@AppModel.client === client) capabilities = heard
            } catch (e: CancellationException) {
                throw e
            } catch (e: APIError) {
                // Asked again only when another try may answer: a plane older than the list has no capabilities.
                if (e.isTemporary && this@AppModel.client === client) askedCapabilities = false
            }
        }
    }

    private var settingsState by mutableStateOf(settings)
    var settings: ViewSettings
        get() = settingsState
        set(value) {
            val old = settingsState
            if (value == old) return
            settingsState = value
            if (value.grouping != old.grouping || value.order != old.order || value.needsYouFirst != old.needsYouFirst) rearrange()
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

    /** What agents wait on the person for in the fleet shown, and this phone's key for answering. */
    var approvals: Approvals? by mutableStateOf(null)
        private set

    /** Whether this phone answers for the fleet: approvals come under Needs you then. */
    val approvalsShown: Boolean get() = approvals.let { it != null && (it.enrolment != null || it.chain != null) }

    /** Everything waiting for the person in the fleet shown: the Needs you tab and its badge. */
    var todos: Todos? by mutableStateOf(null)
        private set

    /** How many Claude accounts the fleet reads, once asked: the Usage tab shows from the second (sc-11020). */
    var claudeAccounts: Int by mutableStateOf(0)
        private set
    val usageShown: Boolean get() = claudeAccounts >= 2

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
        (accounts.firstOrNull { it.id == shownFirst } ?: accounts.firstOrNull())?.let { enter(it) }
        push?.listen(tokenChanged = ::pushTokenChanged, tapped = ::opened)
    }

    /** What a tapped notification asked to open, until the screens have opened it. */
    var opening: PushOpen? by mutableStateOf(null)

    /** A notification was tapped: its fleet is shown, and its session or approval opened. */
    fun opened(fleet: String, open: String?) {
        val account = accounts.firstOrNull { it.tokenName == fleet } ?: return
        if (account != current) show(account)
        opening = PushOpen.read(open)
    }

    /**
     * A fleet's address from a link ([ConnectLink]) that the phone isn't signed in to: the sign-in form (the first
     * screen, or the sheet that adds a fleet) fills it in and leaves signing in to the person.
     */
    var invited: Invite? by mutableStateOf(null)
        private set

    /**
     * A link named a fleet: shown when the phone is signed in to it, otherwise offered to sign in to. A link with a
     * pairing code is always offered, even for a fleet that's here (it adds this phone again, as a new device).
     */
    fun linked(invite: Invite) {
        val account = accounts.firstOrNull { it.address.equals(invite.fleet, ignoreCase = true) && tokens.token(it.tokenName) != null }
        if (account == null || invite.pair != null) {
            invited = invite
            return
        }
        invited = null
        show(account)
    }

    /** Whether the phone is signed in to the fleet at `address` already. */
    fun hasFleet(address: String): Boolean = accounts.any { it.address.equals(address, ignoreCase = true) && tokens.token(it.tokenName) != null }

    /** What a link offered, once: the form that fills it in takes it. */
    fun takeInvited(): Invite? = invited.also { invited = null }

    /** Shows another of the fleets the phone is signed in to. */
    fun show(account: Account) {
        if (account == current || tokens.token(account.tokenName) == null) return
        leave()
        enter(account)
    }

    /**
     * Checks an address and a device token, and keeps them when the control plane knows the device: that fleet is
     * shown. The problem in words when it isn't. `pins`: the pins of the control plane's TLS key from a scanned link
     * that was just paired with, which become the account's; null keeps the pins the phone has for that address, so a
     * pinned fleet never quietly becomes unpinned (signing in again, a device token typed in).
     */
    suspend fun connect(address: String, token: String, pins: List<String>? = null, beforeShown: (Account) -> Unit = {}): String? {
        val url = fleetURL(address) ?: return "That isn't an address."
        val key = token.trim()
        val pinned = pins ?: pinsAt(url)
        val me = try {
            Client(transport(Endpoint(url, key, pinned))).me()
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError) {
            return when (e) {
                APIError.SignedOut -> "That token isn't one of this fleet's devices."
                APIError.Unreachable -> "No answer from that address."
                is APIError.VersionMismatch -> e.reason
                else -> "That address didn't answer as a Fleetlayer control plane."
            }
        }
        // Signing in again to a fleet that's here already replaces its token, and its pins only when they came with it.
        val found = accounts.firstOrNull { it.address == url && it.handle == me.person.handle }
        val account = found?.copy(pins = pins ?: found.pins)
            ?: Account(id = if (accounts.isEmpty()) "" else newID(), address = url, handle = me.person.handle, pins = pinned)
        tokens.set(key, account.tokenName)
        if (account != found) {
            accounts = if (found == null) accounts + account else accounts.map { if (it == found) account else it }
            keepAccounts(accounts)
        }
        beforeShown(account)
        leave()
        enter(account)
        return null
    }

    /**
     * Every pin the phone keeps for the fleets at `address`'s host ([Account.pins]): none when none of them is pinned.
     * By host, whatever the scheme or port, so `http://` or another port for a pinned host still goes over the pinned
     * client, which refuses anything but https ([Network.pinned]).
     */
    fun pinsAt(address: String): List<String> {
        val host = hostOf(address) ?: return emptyList()
        return accounts.filter { hostOf(it.address) == host }.flatMap { it.pins }.distinct()
    }

    private fun hostOf(address: String): String? = runCatching { io.ktor.http.Url(address).host.lowercase() }.getOrNull()?.ifEmpty { null }

    /** An address as typed, as the fleet's URL (`https://` when it has none, no trailing slash); null when it isn't one. */
    private fun fleetURL(address: String): String? {
        var text = address.trim()
        if ("://" !in text) text = "https://$text"
        val host = text.substringAfter("://").takeWhile { it != '/' && it != '?' && it != '#' }.substringBefore(':')
        if (host.isEmpty() || host.any { it.isWhitespace() }) return null
        return text.trimEnd('/')
    }

    /** Why this phone can't join a chain with a code; null when it can. */
    val joinUnavailable: String? get() = chains.let { if (it == null) "This phone can't hold the keys a chain needs." else it.unavailable() }

    /**
     * Joins the person's chain at a fleet with the code a device that's already theirs shows (sc-10755), then keeps the
     * fleet as [connect] does, with the device token the new chain key signed in for: that fleet is shown. The problem
     * in words when it didn't join.
     */
    suspend fun join(address: String, code: String, host: JoinHost): String? {
        val url = fleetURL(address) ?: return "That isn't an address."
        val chains = chains ?: return joinUnavailable
        return when (val out = chains.join(url, code, deviceName, host, accounts)) {
            is JoinResult.NotJoined -> out.words
            is JoinResult.Joined -> {
                // The record is kept before the fleet is shown, so its approvals are signed with the chain key at once.
                val problem = connect(url, out.token, beforeShown = { account -> chains.keep(account, out.record) })
                problem?.let { "This phone joined your chain, and then the fleet didn't let it in: $it" }
            }
        }
    }

    /**
     * Signs out of a fleet (the one shown when none is named) and forgets what the phone kept of it. When it was the
     * one shown, another fleet, if there is one, is shown in its place.
     */
    /** The session opened last in the shown fleet, which the share sheet picks first. */
    private var lastOpened: String? = null
    private var handingOff: Job? = null

    /** A session was opened: the share sheet offers it first from now on. */
    fun opened(session: Session) {
        lastOpened = session.address
        handOff(at = 0.seconds)
        current?.let { fleet ->
            val icon = icon(session)
            suggestions?.opened(fleet, HandoffSession.of(session), icon?.icon, icon?.image?.let { iconPictures.read(it) })
        }
    }

    /** Tells the share sheet the shown fleet's sessions, a moment after they stop changing. */
    private fun handOff(at: Duration = 2.seconds) {
        val account = current ?: return
        val now = DisplayClock.now
        val sessions = fleet.sessions.filter { it.running }.map { HandoffSession.of(it, now) }
        val last = lastOpened
        val look = settings
        val sealing = approvals?.takeIf { it.enrolment?.active == true }?.approver?.let { HandoffSealing(it.keyID, it.fleet?.issuer) }
        handingOff?.cancel()
        handingOff = scope.launch {
            delay(at)
            withContext(Dispatchers.IO) {
                keepHandoff {
                    val before = fleets.firstOrNull { it.account.id == account.id && it.account.address == account.address }
                    with(HandoffFleet(account, sessions, last ?: before?.last, sealing)).keeping(accounts).copy(look = look)
                }
            }
        }
    }

    fun disconnect(which: Account? = null) {
        val account = which ?: current ?: return
        val shown = account == current
        if (shown) leave()
        push?.let { push ->
            val token = tokens.token(account.tokenName)
            scope.launch {
                // The control plane stops pushing, then the relay forgets the phone. Either may be unreachable.
                if (token != null) {
                    try {
                        Client(transport(Endpoint(account.address, token, account.pins))).raw(PushRequests.takeBack)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                    }
                }
                forgetPush(account.tokenName, push) { address, key -> Client(transport(Endpoint(address, key ?: ""))) }
            }
        }
        tokens.set(null, account.tokenName)
        chains?.forget(account, accounts)
        Approvals.forget(signers(account), stores(account))
        stores(account).clear()
        pictures(account).forget()
        if (shown) forgotten()
        accounts = accounts.filter { it.id != account.id }
        keepAccounts(accounts)
        val left = accounts
        scope.launch(Dispatchers.IO) { keepHandoff { keeping(left) } }
        suggestions?.forget(account)
        if (!shown) {
            // Its follower stops with the rest, and starts again for the fleets still here.
            watchOthers()
            return
        }
        accounts.firstOrNull { tokens.token(it.tokenName) != null }?.let { enter(it) }
    }

    @OptIn(kotlin.uuid.ExperimentalUuidApi::class)
    private fun newID(): String = kotlin.uuid.Uuid.random().toString().lowercase().take(8)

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
        approvals?.stop()
        approvals = null
        todos?.stop()
        todos = null
        pendingView = null
        viewProblem = null
        reach = null
        current = null
        client = null
        senderKeys = null
        received = null
        keysAsked.clear()
        fleet = Fleet()
        loaded = false
        claudeAccounts = 0
        sections = emptyList()
    }

    /**
     * A recovery kit the plane root page made, until the person closes it: held here, in memory only, so a screen that
     * goes (rotated, left) doesn't take the only copy with it.
     */
    var rootKit: RecoveryKit? by mutableStateOf(null)

    /** Plane root work, in the app's scope: leaving the page doesn't cancel a version on its way or lose its kit. */
    fun rootWork(work: suspend () -> Unit) = scope.launch { work() }

    private var outside: Pair<Client<Transport>, OutsideAgentsState>? = null

    /**
     * The shown fleet's outside agents (sc-12803), one state for Settings' list and each agent's page, so a key just
     * made or a change shows on both; null when no fleet is shown.
     */
    fun outsideAgents(): OutsideAgentsState? {
        val client = client ?: return null
        outside?.takeIf { it.first === client }?.let { return it.second }
        return OutsideAgentsState(client).also { outside = client to it }
    }

    /** The shown fleet's plane root ([PlaneRoots]); null when none is shown or this phone can't hold its key. */
    fun planeRoots(): PlaneRoots? {
        val client = client ?: return null
        return planeRootsFor(client, current ?: return null)
    }

    /**
     * Sending a secret to `session`'s machine and telling the session; null where this phone can't, or the machine isn't
     * one of the person's own (a session shared with them, a node shared with them): its node takes secrets only from its
     * owner, and checks that itself.
     */
    fun secretSender(session: Session): SecretSender? {
        val client = client ?: return null
        if (session.sharedBy != null || fleet.nodes.none { it.name == session.node && it.shared != true }) return null
        val approvals = approvals
        return secretSenderFor(client, approvals?.approver?.takeIf { approvals.enrolment?.active == true })
    }

    /** Where a message to `to` (`<tab or ID>@<node>`, a follow-up's always the ID) goes, as the fleet lists it now; null when it isn't listed. */
    private fun sealTarget(to: String): SealTarget? {
        val session = fleet.sessions.firstOrNull { it.address == to || "${it.sessionId}@${it.node}" == to } ?: return null
        val node = fleet.nodes.firstOrNull { it.name == session.node }
        return SealTarget(session.node, session.sessionId, node?.linkCapabilities?.contains(SealedSays.CAPABILITY) == true)
    }

    /** What the composer says about sealing a message to `session`; null where this phone doesn't seal at all. */
    fun sealMark(session: Session): SealMark? = chats?.sealing?.mark(session.address)

    /** Making this phone a reader of the shown fleet's sealed summaries; null where it has no sealing key or root. */
    fun sealingKeyBinding(): SealingKeyBinding? {
        if (sealingKey === NoSealingKey) return null
        val client = client ?: return null
        val roots = planeRoots() ?: return null
        return SealingKeyBinding(client, roots, sealingKey) { kotlin.time.Clock.System.now().epochSeconds }
    }

    private fun enter(account: Account) {
        val token = tokens.token(account.tokenName) ?: return
        current = account
        lastOpened = null
        keepShown(account.id)
        val client = Client(transport(Endpoint(account.address, token, account.pins)))
        this.client = client
        val store = stores(account)
        chats = Chats(scope, client, store, pictures(account), fleet = { fleet }, settings = { settings }, jitter = jitter, me = account.handle)
        val reading = issuerReads?.takeIf { sealingKey !== NoSealingKey }?.let { reads ->
            SummaryReading(reads, sealingKey, signIn, store, deviceName) { kotlin.time.Clock.System.now().toEpochMilliseconds() }
        }
        approvals = Approvals(
            scope, client, signers(account), store, account.address, account.handle, signIn, deviceName, reading,
            chain = chains?.approver(client, account),
        )
        val approving = approvals
        val waiting = Todos(scope, client, store, approver = { approving?.approver?.takeIf { approving.enrolment?.active == true } }, sealing = { chats?.sealing }) {
            // The display clock, so a frozen demo's snoozes hold still with its badge.
            ai.fleetlayer.mobile.core.DisplayClock.now.toEpochMilliseconds()
        }
        chats?.sealing = saySealingFor(account, { approving?.approver?.takeIf { approving.enrolment?.active == true } }, ::sealTarget) { loaded }
        // Needs you starts reading once the fleet has loaded (follow), so a removed device asks nothing more.
        todos = waiting
        // The app icon's badge follows Needs you while the app is open, set again at every read even when the count
        // didn't change here: a notification may have changed it meanwhile (sc-12464). Badge updates set it while it
        // isn't open.
        watching = watching + scope.launch { snapshotFlow { waiting.count to waiting.reads }.collect { push?.badge(it.first) } }
        // Transcript pages and hits a node sealed to this phone open here, with node keys from the sign-in service.
        val reads = issuerReads?.takeIf { reading != null }
        val approvals = approvals
        senderKeys = summaryCrypto?.takeIf { reads != null }?.let { crypto ->
            IssuerSenderKeys(reads!!, { approvals?.approver?.takeIf { approvals.enrolment?.active == true } }, crypto)
        }
        // The fleet's sealed names come only for the sealing key it names.
        client.reader = senderKeys?.let { sealingKey.recipient() }?.let { PlaneRoot.kid(it.encodeToByteArray()) }
        client.sealed = senderKeys?.let { keys ->
            SealedTranscripts(
                recipient = sealingKey::recipient,
                open = sealingKey::open,
                keys = keys,
                seen = StoreSealedSeen(store),
                crypto = summaryCrypto!!,
            )
        }
        link = Link.CONNECTING
        mismatch = null
        capabilities = emptySet()
        askedCapabilities = false
        following = scope.launch { follow(client) }
        watchOthers()
        refreshPush()
        takeShared()
    }

    /** The app came to the front: what the share sheet sent meanwhile, and push, are brought up to date. */
    fun resumed() {
        takeShared()
        refreshPush()
        // What a notification set while the app was away is put right at once; the read that follows corrects the rest.
        todos?.let { push?.badge(it.count) }
    }

    /**
     * The app is in use again after something covered it without sending it to the background: the share sheet over
     * the screenshot editor, say. What that share sheet sent is taken then, so its pictures show in the chat (sc-12641).
     */
    fun active() {
        takeShared()
    }

    /** The app went to the background, where it may be ended without a word: what's typed is written now. */
    fun paused() {
        chats?.keepDrafts()
    }

    /** One take at a time: starting and coming to the front both take, and two at once took a message twice. */
    private val taking = kotlinx.coroutines.sync.Mutex()

    private fun takeShared() {
        val folder = sharedSent ?: return
        val account = current ?: return
        val chats = chats ?: return
        scope.launch {
            taking.withLock {
                val taken = withContext(Dispatchers.IO) { SharedMessage.take(folder, account) }
                for ((message, pictures) in taken) chats.adopt(message, pictures)
            }
        }
    }

    private var pushing: Job? = null
    /** The person said Not now to the question about notifications: Settings offers it instead. */
    var pushLater: Boolean by mutableStateOf(pushLater)
        private set

    /**
     * Whether to ask the person about notifications now (sc-11101): a fleet offers them, the system hasn't asked yet,
     * and the person hasn't said Not now. The question gives the reason first; only its Allow brings up the system's.
     */
    var asksPush: Boolean by mutableStateOf(false)
        private set

    /**
     * Whether the question shows now: [asksPush], once the fleet shown has a session (sc-12894). On a fleet just set up
     * it would come between pairing and starting the first session, before there's anything to notify about.
     */
    val asksPushNow: Boolean get() = asksPush && fleet.sessions.isNotEmpty()

    /** What the system says about this app's notifications, as last read; null where the app doesn't get them. */
    var pushPermission: PushPermission? by mutableStateOf(null)
        private set

    /**
     * Makes every fleet's push registration current: on start, on signing in, and when the system gives a new push
     * token ([pushTokenChanged]). A fleet that can't be reached now is tried again the next time. Until the person is
     * allowed notifications, nothing here asks the system ([PushPlatform.token] would): a fleet that offers them sets
     * [asksPush] instead, unless `ask` (the person just said yes to [asksPush]'s question).
     */
    fun refreshPush(ask: Boolean = false) {
        val push = push ?: return
        if (pushing?.isActive == true) {
            if (!ask) return
            pushing?.cancel()
        }
        val fleets = accounts.mapNotNull { account -> tokens.token(account.tokenName)?.let { account to it } }
        pushing = scope.launch {
            val permission = push.permission()
            pushPermission = permission
            for ((account, token) in fleets) {
                val plane = Client(transport(Endpoint(account.address, token, account.pins)))
                try {
                    val offer = plane.me().push ?: continue
                    if (permission != PushPermission.ALLOWED && !ask) {
                        val offered = offer.relays.isNotEmpty() && push.platform != null
                        if (permission == PushPermission.NOT_ASKED && offered && !pushLater) asksPush = true
                        continue
                    }
                    refreshFleetPush(account.tokenName, offer, push, plane) { address, key -> Client(transport(Endpoint(address, key ?: ""))) }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Unreachable, refused or unreadable: the next refresh tries again.
                }
            }
            // What the person said to the system's question, for Settings.
            if (ask) pushPermission = push.permission()
        }
    }

    /** The person said yes to the question about notifications: the system's own question comes now. */
    fun allowPush() {
        asksPush = false
        pushLater = false
        keepPushLater(false)
        refreshPush(ask = true)
    }

    /** The person said Not now: not asked again by itself, only from Settings ([allowPush] there). */
    fun pushNotNow() {
        asksPush = false
        pushLater = true
        keepPushLater(true)
    }

    /** Notifications the person refused at the system's question are turned back on in the system's settings. */
    fun openPushSettings() {
        push?.openSettings()
    }

    /** The system gave a new push token: every fleet's relay is told. */
    fun pushTokenChanged() {
        pushing?.cancel()
        refreshPush()
    }

    /** Holds one request open with the control plane; it answers when this person's fleet changes. */
    private suspend fun follow(client: Client<Transport>) {
        val backoff = Backoff()
        while (true) {
            try {
                val next = if (loaded) client.fleet(after = fleet) else client.fleet()
                if (next != null) {
                    take(next)
                    // The first answer: how many accounts there are, once, for the Usage tab.
                    if (!loaded) usage()
                    loaded = true
                    chats?.prefetch()
                    todos?.start()
                }
                link = Link.FINE
                mismatch = null
                askCapabilities(client)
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
                // Asked again after a wait, as when offline: the control plane may be upgraded meanwhile.
                mismatch = e as? APIError.VersionMismatch
                link = if (e is APIError.VersionMismatch) Link.OUTDATED else Link.WAITING
                delay(backoff.next(jitter()))
            }
        }
    }

    /** Follows the other fleets just enough to say how many of their sessions wait on the person. */
    private fun watchOthers() {
        for (job in watching) job.cancel()
        waiting = waiting.filterKeys { id -> accounts.any { it.id == id } && id != current?.id }
        watching = accounts.filter { it.id != current?.id }.mapNotNull { account ->
            val token = tokens.token(account.tokenName) ?: return@mapNotNull null
            val client = Client(transport(Endpoint(account.address, token, account.pins)))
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

    /**
     * A session's Share sheet, for one the person may be able to share: not one shared with them (on a node they can't
     * see), which is never theirs to share. The control plane has the last word ([Sharing.mayShare]).
     */
    fun sharing(session: Session): Sharing? {
        val client = client ?: return null
        val account = current ?: return null
        if (session.sharedBy != null || fleet.nodes.none { it.name == session.node && it.shared != true }) return null
        return Sharing(client, signIn, account.address, session)
    }

    /** The account that runs a session's node, whose home folder is shown as `~`. */
    fun user(of: Session): String? = fleet.nodes.firstOrNull { it.name == of.node }?.user

    /** The fleet as just heard. Nothing is set that hasn't changed: every screen that reads it would be drawn again. */
    private fun take(received: Fleet) {
        this.received = received
        val next = opened(received)
        if (next == fleet) return
        fleet = next
        rearrange()
        handOff()
        chats?.settle(next.sessions)
    }

    /** The newest sealed summary opened for each fleet's sessions, so an older one served again isn't shown. */
    private val newestSummaries = mutableMapOf<String, MutableMap<String, Pair<Long, String>>>()

    /** The fleet as last heard, before anything sealed in it was opened. */
    private var received: Fleet? = null

    /** Each node's signing key as the shown fleet's sign-in service vouches for it; null until this phone is a reader. */
    private var senderKeys: IssuerSenderKeys? = null

    /** The newest sealed names opened for each fleet's sessions, and the nodes that seal them. */
    private val newestNames = mutableMapOf<String, MutableMap<String, SealedDirectory.Opened>>()
    private val sealingNames = mutableMapOf<String, MutableSet<String>>()

    /** When each node's key was last asked for and not had: asked again only after a minute. */
    private val keysAsked = mutableMapOf<String, kotlin.time.TimeMark>()

    /** The fleet with what this device can open of it opened: summaries, and session names (sc-10459). */
    private fun opened(f: Fleet): Fleet = named(summarised(f))

    /**
     * The fleet with each session's sealed names opened; a session whose node seals them shows none in the clear. A key
     * the sign-in service hasn't been asked for yet is fetched, and the fleet as last heard opened again once it's in.
     */
    private fun named(f: Fleet): Fleet {
        val address = current?.address ?: return f
        val sealing = sealingNames.getOrPut(address) { mutableSetOf() }
        if (sealing.isEmpty() && f.sessions.none { it.sealedDirectory != null }) return f
        val keys = senderKeys
        val opener = SealedDirectory(
            recipient = sealingKey::recipient,
            open = sealingKey::open,
            keyOf = { node -> keys?.cached(node) },
            crypto = summaryCrypto,
            newest = newestNames.getOrPut(address) { mutableMapOf() },
            sealing = sealing,
        )
        val next = f.copy(sessions = opener.open(f.sessions))
        if (keys != null) {
            val now = kotlin.time.TimeSource.Monotonic.markNow()
            val ask = opener.keysWanted.filter { node -> keysAsked[node]?.let { it.elapsedNow() < 1.minutes } != true }
            if (ask.isNotEmpty()) {
                ask.forEach { keysAsked[it] = now }
                scope.launch {
                    val got = ask.count { node -> keys.of(node) != null }
                    if (got > 0 && senderKeys === keys) received?.let(::take)
                }
            }
        }
        return next
    }

    /** The fleet with each sealed summary this device can open shown as its sentence; the rest show no line. */
    private fun summarised(f: Fleet): Fleet {
        val crypto = summaryCrypto ?: return f
        if (f.sessions.none { it.sealedSummary != null }) return f
        val address = current?.address ?: return f
        val keys = f.nodes.associate { it.name to it.signKey }
        val opener = SealedSummaries(
            recipient = sealingKey::recipient,
            open = sealingKey::open,
            signKey = { keys[it] },
            pinned = { node, key ->
                val name = "sender:$address:$node"
                val held = senderPins.token(name)
                if (held == null) senderPins.set(key, name)
                (held ?: key) == key
            },
            crypto = crypto,
            newest = newestSummaries.getOrPut(address) { mutableMapOf() },
        )
        return f.copy(
            sessions = f.sessions.map { s ->
                val line = s.sealedSummary?.let { opener.sentence(s.node, s.sessionId, it) }
                if (line == null) s else s.copy(summary = line)
            },
        )
    }

    private fun rearrange() {
        val next = arrange(fleet.sessions.filter { it.running }, fleet.nodes, settings.grouping, settings.order, view, settings.needsYouFirst)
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
    suspend fun usage(): List<AccountUsage>? =
        client?.let { runCatching { it.usage() }.getOrNull() }?.also { claudeAccounts = it.size }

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

    /**
     * Gives these sessions an icon of their own, or takes it away. A picture stays on this phone; the rest is kept
     * with the fleet.
     */
    fun setIcon(choice: IconChoice?, addresses: List<String>) {
        val images = settings.imageIcons.toMutableMap()
        for (address in addresses) {
            val image = choice?.image
            if (image == null) images.remove(address) else images[address] = image
        }
        settings = settings.copy(imageIcons = images)
        val kept = if (choice?.image == null) choice?.icon else null
        changeView { view ->
            val icons = view.icons.toMutableMap()
            for (address in addresses) if (kept == null) icons.remove(address) else icons[address] = kept
            view.copy(icons = icons)
        }
    }

    /** These sessions drop their own icons, so the rules give them theirs. */
    fun followRules(addresses: List<String>) = setIcon(null, addresses)

    /** Keeps a picture to use as an icon: its name, or null when it isn't one. */
    suspend fun addPicture(bytes: ByteArray): String? {
        val name = iconPictures.keep(bytes) ?: return null
        settings = settings.copy(pictures = settings.pictures + name)
        return name
    }

    /** Forgets a saved picture, and every icon and rule that used it. */
    fun removePicture(name: String) {
        settings = settings.copy(
            pictures = settings.pictures - name,
            imageIcons = settings.imageIcons.filterValues { it != name },
            iconRules = settings.iconRules.filter { it.icon.image != name },
        )
        iconPictures.remove(name)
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
