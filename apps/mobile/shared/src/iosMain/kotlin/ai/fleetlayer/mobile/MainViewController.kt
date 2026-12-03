package ai.fleetlayer.mobile

import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSProcessInfo
import platform.UIKit.UIViewController

/** What the iOS host shows: the shared app in a view controller, with the app's launch arguments. */
@Suppress("FunctionName", "unused")
fun MainViewController(): UIViewController {
    val arguments = NSProcessInfo.processInfo.arguments.map { it.toString() }
    return ComposeUIViewController { App(arguments) }
}
