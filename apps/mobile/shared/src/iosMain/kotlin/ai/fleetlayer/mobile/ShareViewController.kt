package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.KeychainTokens
import ai.fleetlayer.mobile.app.appGroup
import ai.fleetlayer.mobile.app.groupFolder
import ai.fleetlayer.mobile.ui.ShareInScreen
import ai.fleetlayer.mobile.ui.toByteArray
import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSData
import platform.UIKit.UIViewController

/**
 * What the share extension shows: the share sheet's screen ([ShareInScreen]) for `pictures`, sending to a session of
 * a fleet the app is signed in to, with `suggested` (the session the system suggested, by address) picked to start
 * with. It reads only what the app left in the App Group: the [ai.fleetlayer.mobile.app.Handoff] and the tokens'
 * copies. `done` gets true once the message is sent, false when the person cancels.
 */
@Suppress("FunctionName", "unused")
fun ShareViewController(pictures: List<NSData>, suggested: String?, done: (Boolean) -> Unit): UIViewController {
    val bytes = pictures.map { it.toByteArray() }
    val share = launchShareIn(groupFolder(), KeychainTokens(shared = appGroup()), suggested)
    return ComposeUIViewController { ShareInScreen(share, bytes, done) }
}
