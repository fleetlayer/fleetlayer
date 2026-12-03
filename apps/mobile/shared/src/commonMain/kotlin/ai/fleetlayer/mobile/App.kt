package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.Account
import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.app.DemoLock
import ai.fleetlayer.mobile.app.Lock
import ai.fleetlayer.mobile.app.MemoryIconPictures
import ai.fleetlayer.mobile.app.MemoryTokens
import ai.fleetlayer.mobile.app.OpenLock
import ai.fleetlayer.mobile.app.deviceName
import ai.fleetlayer.mobile.app.memoryPictures
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.ui.Start
import ai.fleetlayer.mobile.ui.shrinkIcon
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import ai.fleetlayer.mobile.ui.Shell
import ai.fleetlayer.mobile.ui.shrinkPicture
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.first
import androidx.compose.runtime.snapshotFlow
import ai.fleetlayer.mobile.app.addingGroup
import ai.fleetlayer.mobile.core.Grouping

/**
 * The whole app, the same on iOS and Android: each platform's host only puts it on screen, with its launch arguments
 * (the iPhone app's: `-frozen`, `-plain`, `-demoTheme dark`, `-two-fleets`, `-place.tab 2`, `-place.sessions <id>`).
 */
@Composable
fun App(arguments: List<String> = emptyList()) {
    val started = remember { Started.get(arguments) }
    Shell(
        started.model,
        lock = started.lock,
        start = Start(
            tab = started.options.tab,
            search = started.options.search,
            session = started.options.session,
            page = started.options.page,
        ),
    )
}

object Product {
    const val NAME = "Fleetlayer"
}

/**
 * The app's state, made once for the process: it outlives the host's screen (an Android activity made again when the
 * phone turns), as the iPhone app's model outlives its views.
 */
private class Started(val options: DemoOptions, val model: AppModel, val lock: Lock) {
    companion object {
        private var started: Started? = null

        fun get(arguments: List<String>): Started = started ?: make(arguments).also { started = it }

        /** Until the app has a network transport (stage 4), it always opens on the made-up fleet. */
        private fun make(arguments: List<String>): Started {
            val options = DemoOptions.from(arguments)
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
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
            val model = AppModel(
                scope = scope,
                // Only the made-up fleets answer until there's a network.
                transport = { endpoint -> if (endpoint.address in DEMO) DemoTransport(server, endpoint.address) else NoNetwork },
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
            return Started(options, model, lock)
        }
    }
}

private val DEMO = setOf(DemoOptions.ADDRESS, DemoOptions.SECOND)

/** Any address but the made-up fleets' until stage 4 brings the network: no answer. */
private object NoNetwork : Transport {
    override suspend fun send(request: APIRequest): TransportResponse = throw IllegalStateException("no network yet")
}
