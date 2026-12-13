package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.memoryStores
import ai.fleetlayer.mobile.app.ANSWER_DRAFTS_FILE
import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.app.Account
import ai.fleetlayer.mobile.app.Chains
import ai.fleetlayer.mobile.app.Endpoint
import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.app.ApprovalSigner
import ai.fleetlayer.mobile.app.Approver
import ai.fleetlayer.mobile.app.Folder
import ai.fleetlayer.mobile.app.Handoff
import ai.fleetlayer.mobile.app.ApproverHardware
import ai.fleetlayer.mobile.app.CrashReports
import ai.fleetlayer.mobile.app.DemoLock
import ai.fleetlayer.mobile.app.DemoSecretSender
import ai.fleetlayer.mobile.app.DemoSigner
import ai.fleetlayer.mobile.app.Fetch
import ai.fleetlayer.mobile.app.FileIconPictures
import ai.fleetlayer.mobile.app.HardwareSigner
import ai.fleetlayer.mobile.app.HttpTransport
import ai.fleetlayer.mobile.app.IssuerReads
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.app.SealedNodes
import ai.fleetlayer.mobile.app.SealTarget
import ai.fleetlayer.mobile.app.SaySealer
import ai.fleetlayer.mobile.app.SealingAs
import ai.fleetlayer.mobile.app.MessagesKey
import ai.fleetlayer.mobile.app.IssuerPosts
import ai.fleetlayer.mobile.app.Lock
import ai.fleetlayer.mobile.app.MemoryIconPictures
import ai.fleetlayer.mobile.app.MemoryTokens
import ai.fleetlayer.mobile.app.Network
import ai.fleetlayer.mobile.app.NetworkSignIn
import ai.fleetlayer.mobile.app.OpenLock
import ai.fleetlayer.mobile.app.Phone
import ai.fleetlayer.mobile.app.PlaneRoots
import ai.fleetlayer.mobile.app.Preferences
import ai.fleetlayer.mobile.app.RefusingSigner
import ai.fleetlayer.mobile.app.Saved
import ai.fleetlayer.mobile.app.SecretPutter
import ai.fleetlayer.mobile.app.SecretSender
import ai.fleetlayer.mobile.app.HandoffSession
import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.ui.ShareInPage
import ai.fleetlayer.mobile.demo.DemoPicture
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.HandoffFleet
import ai.fleetlayer.mobile.app.ShareSuggestions
import ai.fleetlayer.mobile.app.TokenStore
import ai.fleetlayer.mobile.app.addingGroup
import ai.fleetlayer.mobile.app.approverTag
import ai.fleetlayer.mobile.app.deviceName
import ai.fleetlayer.mobile.app.filePictures
import ai.fleetlayer.mobile.app.fileStores
import ai.fleetlayer.mobile.app.memoryPictures
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.platformNodeSealer
import ai.fleetlayer.mobile.core.platformPlaneRootCrypto
import ai.fleetlayer.mobile.core.Grouping
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoPlane
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import ai.fleetlayer.mobile.ui.ImageShelf
import ai.fleetlayer.mobile.ui.shrinkIcon
import ai.fleetlayer.mobile.ui.shrinkPicture
import androidx.compose.runtime.snapshotFlow
import io.ktor.client.HttpClient
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/** What the app runs on, picked at launch: the made-up fleet, or the network and the phone's storage. */
class Launched(val options: DemoOptions, val model: AppModel, val lock: Lock)

/** The made-up fleets' addresses: the network transport never carries their requests, the made-up server answers them. */
val DEMO_ADDRESSES = setOf(DemoOptions.ADDRESS, DemoOptions.SECOND)

/**
 * Picks what the app runs on. A debug build launched with `-demo` (the simulator, the pictures of the app), or a host
 * with nowhere to keep things (`phone` null), runs on the made-up fleet with nothing kept: the iPhone app's `Demo.on`.
 * Otherwise it's the real thing: the fleets and settings saved on the phone, each fleet's outbox, drafts and
 * conversations in its storage, and the network, with the made-up fleet still there for anyone who picks "Look around
 * a demo fleet" (its addresses are answered inside the app, as the iPhone app's `DemoServer` answers them).
 *
 * Each fleet's device token is kept where the phone keeps secrets ([Phone.tokens]: the Keychain, the Android
 * Keystore), its approver keys in its secure hardware ([Phone.approverKeys]), signing in goes through the system's
 * sheet ([Phone.sheet]) and the app is covered by the phone's lock ([Phone.lock]). The made-up fleets keep nothing
 * there: no token on disk, no key in the hardware.
 */
fun launch(
    arguments: List<String>,
    phone: Phone?,
    scope: CoroutineScope,
    http: () -> HttpClient = { Network.client },
    pinnedHttp: (address: String, pins: List<String>) -> HttpClient = Network::pinned,
): Launched {
    val options = DemoOptions.from(arguments)
    if (phone == null || (options.on && phone.debug)) return demo(options, scope, phone?.handoff?.takeIf { options.share })
    val crashReports = CrashReports(phone.preferences, phone.sentryDsn, phone.release, phone.debug)
    crashReports.start()
    crashReports.crashIfAsked(arguments)

    val files = phone.files
    val preferences = phone.preferences
    ImageShelf.disk = phone.cache.folder("images")
    // Someone looking around the made-up fleet gets the conversation without the tests' numbers.
    val server by lazy { DemoServer(DemoOptions(numbered = false)) }
    val fetch = Fetch(http())
    // The model, once made: joining a chain at a fleet pinned here goes over its pins too.
    var made: AppModel? = null
    val model = AppModel(
        scope = scope,
        transport = { endpoint -> if (endpoint.address in DEMO_ADDRESSES) DemoTransport(server, endpoint.address) else fleetTransport(http, pinnedHttp, endpoint) },
        accounts = Saved.accounts(files),
        settings = Saved.settings(files) ?: ViewSettings(),
        keepSettings = { Saved.keepSettings(files, it) },
        stores = fileStores(files),
        pictures = filePictures(files, ::shrinkPicture),
        tokens = LaunchTokens(phone.tokens),
        keepAccounts = { Saved.keepAccounts(files, it) },
        signers = signers(phone.approverKeys),
        signIn = NetworkSignIn(fetch, phone.sheet, deviceName()) { address, pins -> Fetch(pinnedHttp(address, pins), pinned = true) },
        iconPictures = FileIconPictures(files.folder("icon-pictures"), ::shrinkIcon, fetch),
        deviceName = deviceName(),
        shownFirst = preferences.string(Preferences.FLEET),
        keepShown = { preferences.set(Preferences.FLEET, it) },
        forgotten = {
            ImageShelf.forget()
            preferences.set(Preferences.FLEET, null)
        },
        crashReports = crashReports,
        push = phone.push,
        pushLater = preferences.bool(Preferences.PUSH_LATER) ?: false,
        keepPushLater = { preferences.set(Preferences.PUSH_LATER, it.takeIf { later -> later }) },
        sharedSent = phone.handoff?.folder(SHARED_SENT),
        planeRootsFor = planeRoots(phone.approverKeys, preferences, phone.secrets),
        sealingKey = phone.sealingKey,
        summaryCrypto = platformPlaneRootCrypto(),
        senderPins = phone.secrets,
        secretSenderFor = { client, approver -> secretPutter(fetch, client, approver) },
        issuerReads = issuerReads(fetch),
        saySealingFor = { account, approver, target, listed ->
            saySealer(fetch, phone.approverKeys, phone.messagesKeys, preferences, account, { approver()?.let(SealingAs::of) }, target, listed)
        },
        chains = chains(phone.approverKeys, preferences, phone.secrets) { address ->
            fleetTransport(http, pinnedHttp, Endpoint(address, "", made?.pinsAt(address).orEmpty()))
        },
        keepHandoff = { change ->
            phone.handoff?.let { folder ->
                val changed = Handoff.read(folder).change()
                Handoff.keep(folder, Handoff(changed.fleets.filterNot { madeUp(it.account.tokenName) }))
            }
        },
        suggestions = phone.suggestions?.let { real ->
            object : ShareSuggestions {
                override fun opened(fleet: Account, session: HandoffSession, icon: SessionIcon?, picture: ByteArray?) {
                    if (!madeUp(fleet.tokenName)) real.opened(fleet, session, icon, picture)
                }

                override fun forget(fleet: Account) = real.forget(fleet)
            }
        },
    )
    made = model
    return Launched(options, model, Lock(phone.lock))
}

/**
 * A real fleet's requests: over a client pinned to its control plane's key when it has pins ([Endpoint.pins],
 * sc-11359), over the app's one client otherwise.
 */
private fun fleetTransport(http: () -> HttpClient, pinnedHttp: (String, List<String>) -> HttpClient, endpoint: Endpoint): Transport =
    HttpTransport(if (endpoint.pins.isEmpty()) http() else pinnedHttp(endpoint.address, endpoint.pins), endpoint)

/**
 * The share sheet's model, for an iOS share extension or Android's share activity: the [Handoff] the app left in
 * `handoff` (none when it's null: the screen asks the person to sign in), the device tokens in `tokens`, the network,
 * and `suggested` (a session the system suggested, by address) picked to start with.
 */
fun launchShareIn(
    handoff: Folder?,
    tokens: TokenStore,
    suggested: String? = null,
    http: () -> HttpClient = { Network.client },
    pinnedHttp: (address: String, pins: List<String>) -> HttpClient = Network::pinned,
    /** Where the app keeps the messages key the share sheet can use ([Phone.messagesKeys]); null: it sends in the clear. */
    messagesKeys: ApproverHardware? = null,
    /** Where the share sheet keeps the machines it has sealed to, so it never sends them anything in the clear again. */
    preferences: Preferences? = null,
): ShareIn {
    // The made-up fleet is in the handoff only when a debug build's `-demoShare` left it there, and answers itself.
    val server by lazy { DemoServer(DemoOptions(numbered = false, extras = true)) }
    val fetch by lazy { Fetch(http()) }
    return ShareIn(
        handoff?.let(Handoff::read) ?: Handoff(),
        LaunchTokens(tokens),
        { endpoint -> if (endpoint.address in DEMO_ADDRESSES) DemoTransport(server, endpoint.address) else fleetTransport(http, pinnedHttp, endpoint) },
        ::shrinkPicture,
        suggested,
        sentFolder = handoff?.folder(SHARED_SENT),
        // Sealed as the app seals, with the key the app set up; nothing here vouches for one (sc-12541).
        sealingFor = { fleet, target ->
            val sealing = fleet.sealing
            if (messagesKeys == null || preferences == null || sealing == null) {
                null
            } else {
                saySealer(fetch, messagesKeys, null, preferences, fleet.account, { SealingAs(sealing.keyID, sealing.issuer) }, target)
            }
        },
    )
}

/** Whether `arguments` open the made-up share sheet on its own (`-demo -demoPage sharein`), for the pictures. */
fun demoShareInPage(arguments: List<String>): Boolean =
    "-demo" in arguments && arguments.getOrNull(arguments.indexOf("-demoPage") + 1) == "sharein"

/**
 * The share sheet over the made-up fleet, for both apps' pictures (`-demoPage sharein`): a screenshot shared, the
 * session `-place.sessions` names picked, and `-demoTyped` typed (`over`: past the length limit; `link`: a web page
 * shared, with no screenshot; `file`: a voice memo and a PDF, with no screenshot). `-fresh`: no fleet
 * signed in. Nothing leaves the phone, and nothing is left for the app.
 */
fun demoShareIn(arguments: List<String>, scope: CoroutineScope, done: (Boolean) -> Unit): ShareInPage {
    val options = DemoOptions.from(arguments)
    if (options.frozen) DisplayClock.fixed = options.launched
    val server = DemoServer(options)
    val fleets = if (options.fresh) emptyList() else listOf(HandoffFleet(Account(id = "", address = DemoOptions.ADDRESS, handle = "sam"), emptyList(), last = options.session))
    // The pictures (`-frozen`) catch every square at the same point: a working one doesn't breathe, as in the app. The
    // iPhone's SwiftUI square caught it at a different point in each run (main's builds 5479 to 5492).
    val look = if (options.frozen) ViewSettings(still = true) else null
    val share = ShareIn(Handoff(fleets, look), MemoryTokens.demo(fleets.map { it.account }), { DemoTransport(server, it.address) }, ::shrinkPicture, options.session)
    // `link`: a web page shared from another app (sc-12757), its title above the link and nothing else with them.
    val link = options.typed == "link"
    val words = when (options.typed) {
        "over" -> "All of the build log, pasted. ".repeat(360)
        "link" -> "Release checklist\nhttps://docs.example.com/release-checklist"
        "file" -> "Notes from this morning's call."
        else -> options.typed.orEmpty()
    }
    val screenshot = DemoPicture.png
    return ShareInPage(share, words, scope, done).also { page ->
        page.items = when {
            link -> emptyList()
            // `file`: files of any kind arrive by name and size (sc-12757); their bytes don't matter here.
            options.typed == "file" -> listOf(
                SharedItem("Standup.m4a", ByteArray(1_843_200), 1_843_200),
                SharedItem("Q3 plan.pdf", ByteArray(412_000), 412_000),
            )
            else -> listOf(SharedItem("Screenshot.png", screenshot, screenshot.size.toLong(), image = true))
        }
    }
}

/** The handoff folder's folder of messages the share sheet sent ([SharedMessage]), for the app to take. */
internal const val SHARED_SENT = "sent"

/** Whether a token's or an account's name is one of the made-up fleets'. */
private fun madeUp(name: String): Boolean = DEMO_ADDRESSES.any { name == it || name.startsWith("$it#") }

/**
 * The device tokens: a real fleet's in `kept` (the Keychain, the sealed file), and held in memory too, so a token the
 * phone couldn't keep still works until the app closes. The made-up fleets' (`demo`, no secret) never go to `kept`:
 * theirs is always there, so a person looking around it finds it again next time.
 */
class LaunchTokens(private val kept: TokenStore = MemoryTokens()) : TokenStore {
    private val held = MemoryTokens()

    override fun token(name: String): String? {
        if (madeUp(name)) return held.token(name) ?: "demo"
        return held.token(name) ?: kept.token(name)?.also { held.set(it, name) }
    }

    override fun set(token: String?, name: String) {
        held.set(token, name)
        if (!madeUp(name)) kept.set(token, name)
    }
}

/**
 * Each fleet's approver keys: in the phone's secure hardware, named as the iPhone app named them ([approverTag]), or
 * refused with why when it has none. The made-up fleets get [DemoSigner]: no key is made for them.
 */
internal fun signers(hardware: ApproverHardware?): (Account) -> ApprovalSigner = { account ->
    when {
        madeUp(account.address) -> DemoSigner()
        hardware == null -> RefusingSigner("This phone has nowhere safe to keep a key that approves.")
        else -> HardwareSigner(hardware, approverTag(account))
    }
}

/**
 * Each fleet's plane root: its admin key in the phone's secure hardware, the pins in the app's preferences. None for
 * the made-up fleets, or on a phone without secure hardware or the root's cryptography.
 */
internal fun planeRoots(hardware: ApproverHardware?, preferences: Preferences, secrets: TokenStore): (Client<*>, Account) -> PlaneRoots? = { client, account ->
    val crypto = platformPlaneRootCrypto()
    if (madeUp(account.address) || hardware == null || crypto == null) {
        null
    } else {
        PlaneRoots(
            client, account.address, crypto, hardware, preferences,
            now = { kotlin.time.Clock.System.now().epochSeconds },
            today = { kotlin.time.Clock.System.now().toString().take(10) },
            secrets = secrets,
        )
    }
}

/**
 * This phone's places on its person's chains (sc-10755): the chain keys in the phone's secure hardware, beside the
 * approver keys; the records and the roots' pins in the app's preferences. None on a phone without secure hardware or
 * the root's cryptography.
 */
internal fun chains(hardware: ApproverHardware?, preferences: Preferences, secrets: TokenStore, transport: (String) -> Transport): Chains? {
    val crypto = platformPlaneRootCrypto() ?: return null
    if (hardware == null) return null
    val roots = planeRoots(hardware, preferences, secrets)
    return Chains(
        hardware, crypto, preferences,
        roots = { address -> roots(Client(transport(address)), Account(id = "", address = address, handle = "")) },
        transport = transport,
        now = { kotlin.time.Clock.System.now().epochSeconds },
    )
}

/**
 * The made-up fleet, with nothing read from or kept on the phone: the simulator's and the pictures' launch. With
 * `handoff` (`-demoShare`), the share sheet is offered the made-up fleet, and what it sends shows in the conversation.
 */
private fun demo(options: DemoOptions, scope: CoroutineScope, handoff: Folder? = null): Launched {
    if (options.frozen) DisplayClock.fixed = options.launched
    val server = DemoServer(options)
    val accounts = if (options.fresh) {
        emptyList()
    } else {
        buildList {
            add(Account(id = "", address = DemoOptions.ADDRESS, handle = "sam"))
            if (options.two) add(Account(id = "work", address = DemoOptions.SECOND, handle = "sam"))
        }
    }
    val settings = options.theme?.let { ViewSettings(theme = it) } ?: ViewSettings()
    val model = AppModel(
        scope = scope,
        // Only the made-up fleets answer: nothing leaves the phone.
        transport = { endpoint ->
            when {
                endpoint.address == DemoOptions.ADDRESS && options.root ->
                    DemoPlane(DemoTransport(server, endpoint.address), options.launched.epochSeconds, rootless = options.page == "planeroot.new", vouched = options.page == "planeroot.vouched")
                endpoint.address in DEMO_ADDRESSES -> DemoTransport(server, endpoint.address)
                else -> NoNetwork
            }
        },
        accounts = accounts,
        settings = settings,
        frozen = options.frozen,
        // The pictures picked for messages, made small enough to send by the platform's own code.
        pictures = memoryPictures(::shrinkPicture),
        tokens = MemoryTokens.demo(accounts),
        iconPictures = MemoryIconPictures(::shrinkIcon),
        deviceName = deviceName(),
        sharedSent = handoff?.folder(SHARED_SENT),
        keepHandoff = { change -> handoff?.let { Handoff.keep(it, Handoff.read(it).change()) } },
        planeRootsFor = { client, account ->
            if (options.root && account.address == DemoOptions.ADDRESS) DemoPlane.roots(client, account.address, rootless = options.page == "planeroot.new") { options.launched.epochSeconds } else null
        },
        secretSenderFor = { _, _ -> DemoSecretSender() },
        // A question typed into and withdrawn: its draft on the phone before the fleet is first read, stamped by the real
        // clock, which drafts are let go by (a week), not the frozen one.
        stores = memoryStores().let { make ->
            { account ->
                make(account).also { store ->
                    if (options.withdrawn && account.id.isEmpty() && store.read(ANSWER_DRAFTS_FILE) == null) {
                        store.write(ANSWER_DRAFTS_FILE, AnswerDraft.mapToJson(mapOf(DemoOptions.WITHDRAWN_ID to DemoOptions.WITHDRAWN.copy(at = kotlin.time.Clock.System.now().toEpochMilliseconds()))).toString())
                    }
                }
            }
        },
    )
    if (options.approver) scope.launch { model.approvals?.setUp() }
    if (options.page == "planeroot.kit") model.rootKit = DemoPlane.kit(DemoOptions.ADDRESS)
    // The pictures of the Custom grouping and its Groups page, with one group in it.
    if (options.page == "view.custom" || options.page == "groups") model.settings = model.settings.copy(grouping = Grouping.CUSTOM)
    if (options.page == "groups") {
        scope.launch {
            snapshotFlow { model.loaded }.first { it }
            model.changeView { it.addingGroup("Release", id = "g-release") }
        }
    }
    val lock = Lock(if (options.locked) DemoLock() else OpenLock())
    return Launched(options, model, lock)
}

/**
 * Sending secrets from this phone, with its approver key once it counts, to a fleet with a sign-in service (an
 * `https` one), where the platform can seal to a node's keys.
 */
private fun secretPutter(fetch: Fetch, client: Client<*>, approver: Approver?): SecretSender? {
    val issuer = approver?.fleet?.issuer?.takeIf { it.startsWith("https://") } ?: return null
    val sealer = platformNodeSealer() ?: return null
    val crypto = platformPlaneRootCrypto() ?: return null
    return SecretPutter(issuerReads(fetch), client, approver, issuer, sealer, crypto) { kotlin.time.Clock.System.now().toEpochMilliseconds() }
}

/**
 * Sealing what the person says for each session's node (sc-10486), with this phone's messages key beside its approver
 * keys: none for the made-up fleets, or on a phone without secure hardware or the cryptography to check node keys.
 */
private fun saySealer(
    fetch: Fetch,
    hardware: ApproverHardware?,
    messagesHardware: ApproverHardware?,
    preferences: Preferences,
    account: Account,
    who: () -> SealingAs?,
    target: (String) -> SealTarget?,
    listed: () -> Boolean = { true },
): SaySealing? {
    if (madeUp(account.address)) return null
    val hardware = hardware ?: return null
    val crypto = platformPlaneRootCrypto() ?: return null
    val posts = IssuerPosts { url, body -> fetch.postJson(url, body, most = 64_000).let { it.status to it.body.decodeToString() } }
    // Kept where the share sheet can use it too, when the platform has such a place; an older app's goes when it's made.
    val key = messagesHardware?.let { MessagesKey(it, approverTag(account), previous = hardware) } ?: MessagesKey(hardware, approverTag(account))
    return SaySealer(
        issuerReads(fetch), posts, who, key, platformNodeSealer(), crypto, target, SealedNodes(preferences, account.address), listed,
    ) { kotlin.time.Clock.System.now().toEpochMilliseconds() }
}

/** Reads from a fleet's sign-in service: at most 64 KB, within 15 seconds. */
private fun issuerReads(fetch: Fetch): IssuerReads =
    IssuerReads { url -> fetch.get(url, timeoutMillis = 15_000, most = 64_000).let { it.status to it.body.decodeToString() } }

/** Any address but the made-up fleets' in the made-up fleet's launch: no answer. */
private object NoNetwork : ai.fleetlayer.mobile.core.Transport {
    override suspend fun send(request: ai.fleetlayer.mobile.core.APIRequest): ai.fleetlayer.mobile.core.TransportResponse =
        throw IllegalStateException("the made-up fleet's launch has no network")
}
