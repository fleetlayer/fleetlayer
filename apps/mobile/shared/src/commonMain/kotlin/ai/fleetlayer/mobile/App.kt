package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.Account
import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.app.memoryPictures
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

/**
 * The whole app, the same on iOS and Android: each platform's host only puts it on screen, with its launch arguments
 * (the iPhone app's: `-frozen`, `-plain`, `-demoTheme dark`, `-two-fleets`, `-place.tab 2`, `-place.sessions <id>`).
 */
@Composable
fun App(arguments: List<String> = emptyList()) {
    val started = remember { Started.get(arguments) }
    Shell(started.model, startTab = started.options.tab, startSearch = started.options.search, startSession = started.options.session)
}

object Product {
    const val NAME = "Fleetlayer"
}

/**
 * The app's state, made once for the process: it outlives the host's screen (an Android activity made again when the
 * phone turns), as the iPhone app's model outlives its views.
 */
private class Started(val options: DemoOptions, val model: AppModel) {
    companion object {
        private var started: Started? = null

        fun get(arguments: List<String>): Started = started ?: make(arguments).also { started = it }

        /** Until the app has a network transport (stage 4), it always opens on the made-up fleet. */
        private fun make(arguments: List<String>): Started {
            val options = DemoOptions.from(arguments)
            if (options.frozen) DisplayClock.fixed = options.launched
            val server = DemoServer(options)
            val accounts = buildList {
                add(Account(id = "", address = DemoOptions.ADDRESS, handle = "sam"))
                if (options.two) add(Account(id = "work", address = DemoOptions.SECOND, handle = "sam"))
            }
            val settings = options.theme?.let { ViewSettings(theme = it) } ?: ViewSettings()
            val model = AppModel(
                scope = CoroutineScope(SupervisorJob() + Dispatchers.Main),
                transport = { DemoTransport(server, it.address) },
                accounts = accounts,
                settings = settings,
                frozen = options.frozen,
                // The pictures picked for messages, made small enough to send by the platform's own code.
                pictures = memoryPictures(::shrinkPicture),
            )
            return Started(options, model)
        }
    }
}
