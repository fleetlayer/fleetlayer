package ai.fleetlayer.mobile

import androidx.compose.ui.uikit.OnFocusBehavior
import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSProcessInfo
import platform.UIKit.UIViewController

/** What the iOS host shows: the shared app in a view controller, with the app's launch arguments. */
@Suppress("FunctionName", "unused")
fun MainViewController(): UIViewController {
    val arguments = NSProcessInfo.processInfo.arguments.map { it.toString() }
    // The screens make room for the keyboard themselves (the message box rides on it, the conversation keeps its
    // bottom in place), so the whole app isn't moved up to keep a focused field in view.
    return ComposeUIViewController(configure = { onFocusBehavior = OnFocusBehavior.DoNothing }) { App(arguments) }
}
