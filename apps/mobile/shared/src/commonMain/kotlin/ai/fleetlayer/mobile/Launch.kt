package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.Account
import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.app.CrashReports
import ai.fleetlayer.mobile.app.DemoLock
import ai.fleetlayer.mobile.app.Fetch
import ai.fleetlayer.mobile.app.FileIconPictures
import ai.fleetlayer.mobile.app.HttpTransport
import ai.fleetlayer.mobile.app.Lock
import ai.fleetlayer.mobile.app.MemoryIconPictures
import ai.fleetlayer.mobile.app.MemoryTokens
import ai.fleetlayer.mobile.app.Network
import ai.fleetlayer.mobile.app.NetworkSignIn
import ai.fleetlayer.mobile.app.NoSheet
import ai.fleetlayer.mobile.app.OpenLock
import ai.fleetlayer.mobile.app.Phone
import ai.fleetlayer.mobile.app.Preferences
import ai.fleetlayer.mobile.app.Saved
import ai.fleetlayer.mobile.app.TokenStore
import ai.fleetlayer.mobile.app.addingGroup
import ai.fleetlayer.mobile.app.deviceName
import ai.fleetlayer.mobile.app.filePictures
import ai.fleetlayer.mobile.app.fileStores
import ai.fleetlayer.mobile.app.memoryPictures
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Grouping
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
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
 * `tokens` holds each fleet's device token: part 2 of stage 4 gives the keychain's; until then [LaunchTokens].
 */
fun launch(
    arguments: List<String>,
    phone: Phone?,
    scope: CoroutineScope,
    tokens: TokenStore = LaunchTokens(),
    http: () -> HttpClient = { Network.client },
): Launched {
    val options = DemoOptions.from(arguments)
    if (phone == null || (options.on && phone.debug)) return demo(options, scope)
    val crashReports = CrashReports(phone.preferences, phone.sentryDsn, phone.release, phone.debug)
    crashReports.start()
    crashReports.crashIfAsked(arguments)

    val files = phone.files
    val preferences = phone.preferences
    ImageShelf.disk = phone.cache.folder("images")
    // Someone looking around the made-up fleet gets the conversation without the tests' numbers.
    val server by lazy { DemoServer(DemoOptions(numbered = false)) }
    val fetch = Fetch(http())
    val model = AppModel(
        scope = scope,
        transport = { endpoint -> if (endpoint.address in DEMO_ADDRESSES) DemoTransport(server, endpoint.address) else HttpTransport(http(), endpoint) },
        accounts = Saved.accounts(files),
        settings = Saved.settings(files) ?: ViewSettings(),
        keepSettings = { Saved.keepSettings(files, it) },
        stores = fileStores(files),
        pictures = filePictures(files, ::shrinkPicture),
        tokens = tokens,
        keepAccounts = { Saved.keepAccounts(files, it) },
        signIn = NetworkSignIn(fetch, NoSheet, deviceName()),
        iconPictures = FileIconPictures(files.folder("icon-pictures"), ::shrinkIcon, fetch),
        deviceName = deviceName(),
        shownFirst = preferences.string(Preferences.FLEET),
        keepShown = { preferences.set(Preferences.FLEET, it) },
        forgotten = {
            ImageShelf.forget()
            preferences.set(Preferences.FLEET, null)
        },
        crashReports = crashReports,
    )
    // Part 2 of stage 4 brings the phone's own lock (Face ID, the passcode).
    return Launched(options, model, Lock(OpenLock()))
}

/**
 * The device tokens until part 2 of stage 4 keeps them in the keychain: held while the app runs, except the made-up
 * fleets' (`demo`, no secret), which is always there, so a person looking around it finds it again next time.
 */
class LaunchTokens(private val held: TokenStore = MemoryTokens()) : TokenStore {
    override fun token(name: String): String? =
        held.token(name) ?: if (DEMO_ADDRESSES.any { name == it || name.startsWith("$it#") }) "demo" else null

    override fun set(token: String?, name: String) = held.set(token, name)
}

/** The made-up fleet, with nothing read from or kept on the phone: the simulator's and the pictures' launch. */
private fun demo(options: DemoOptions, scope: CoroutineScope): Launched {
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
        transport = { endpoint -> if (endpoint.address in DEMO_ADDRESSES) DemoTransport(server, endpoint.address) else NoNetwork },
        accounts = accounts,
        settings = settings,
        frozen = options.frozen,
        // The pictures picked for messages, made small enough to send by the platform's own code.
        pictures = memoryPictures(::shrinkPicture),
        tokens = MemoryTokens.demo(accounts),
        iconPictures = MemoryIconPictures(::shrinkIcon),
        deviceName = deviceName(),
    )
    if (options.approver) scope.launch { model.approvals?.setUp() }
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

/** Any address but the made-up fleets' in the made-up fleet's launch: no answer. */
private object NoNetwork : ai.fleetlayer.mobile.core.Transport {
    override suspend fun send(request: ai.fleetlayer.mobile.core.APIRequest): ai.fleetlayer.mobile.core.TransportResponse =
        throw IllegalStateException("the made-up fleet's launch has no network")
}
