package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.iosPhone
import androidx.compose.ui.uikit.OnFocusBehavior
import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSProcessInfo
import platform.UIKit.UIViewController

/** What the iOS host shows: the shared app in a view controller, with the app's launch arguments and the iPhone's places. */
@Suppress("FunctionName", "unused")
fun MainViewController(): UIViewController {
    val arguments = NSProcessInfo.processInfo.arguments.map { it.toString() }
    val phone = iosPhone()
    // The screens make room for the keyboard themselves (the message box rides on it, the conversation keeps its
    // bottom in place), so the whole app isn't moved up to keep a focused field in view.
    val controller = ComposeUIViewController(configure = { onFocusBehavior = OnFocusBehavior.DoNothing }) { App(arguments, phone) }
    hearStatusBarTaps(controller.view)
    return controller
}
