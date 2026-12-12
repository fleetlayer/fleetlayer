package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.ConnectLink
import ai.fleetlayer.mobile.app.Links
import ai.fleetlayer.mobile.app.Phone
import ai.fleetlayer.mobile.ui.DemoShareInScreen
import ai.fleetlayer.mobile.ui.LoadFaces
import ai.fleetlayer.mobile.ui.Shell
import ai.fleetlayer.mobile.ui.Start
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob

/**
 * The whole app, the same on iOS and Android: each platform's host only puts it on screen, with its launch arguments
 * (the iPhone app's: `-demo`, and with it `-frozen`, `-plain`, `-demoTheme dark`, `-two-fleets`; `-place.tab 2`,
 * `-place.sessions <id>`) and the [Phone] it runs on: where it keeps things, and what its build says.
 */
@Composable
fun App(arguments: List<String> = emptyList(), phone: Phone? = null) {
    // The share sheet's screen on its own, for the pictures (the iPhone draws its own in SwiftUI).
    if (demoShareInPage(arguments)) {
        LoadFaces()
        DemoShareInScreen(arguments)
        return
    }
    val started = remember { Started.get(arguments, phone) }
    val options = started.options
    LoadFaces()
    Shell(
        started.model,
        lock = started.lock,
        start = Start(
            tab = options.tab,
            search = options.search.takeIf { options.on },
            session = options.session,
            page = options.page.takeIf { options.on },
            typed = options.typed.takeIf { options.on },
            draft = options.draft.takeIf { options.on },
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
private object Started {
    private var started: Launched? = null

    fun get(arguments: List<String>, phone: Phone?): Launched =
        started ?: launch(arguments, phone, CoroutineScope(SupervisorJob() + Dispatchers.Main)).also { launched ->
            started = launched
            // Links that open the app on a fleet: http://localhost too in debug builds (and the made-up fleet's).
            val local = phone?.debug ?: true
            Links.listen { link -> ConnectLink.read(link, local)?.let(launched.model::linked) }
        }
}
