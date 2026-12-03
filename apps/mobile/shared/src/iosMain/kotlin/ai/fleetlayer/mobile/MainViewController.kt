package ai.fleetlayer.mobile

import androidx.compose.ui.window.ComposeUIViewController
import platform.UIKit.UIViewController

/** What the iOS host shows: the shared app in a view controller. */
@Suppress("FunctionName", "unused")
fun MainViewController(): UIViewController = ComposeUIViewController { App() }
