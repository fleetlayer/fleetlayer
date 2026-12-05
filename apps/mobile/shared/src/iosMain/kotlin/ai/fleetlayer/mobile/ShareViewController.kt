package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.KeychainTokens
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.appGroup
import ai.fleetlayer.mobile.app.groupFolder
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.ui.ShareInScreen
import ai.fleetlayer.mobile.ui.toByteArray
import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSData
import platform.UIKit.UIViewController

/**
 * What another app shared, as the share extension's Swift side loads it, one item at a time: a picture or a file, its
 * name when it came with one, its bytes (none for a file over [fileLimit] bytes, never read), and its size.
 */
class SharedItems {
    internal val items = mutableListOf<SharedItem>()

    /** The most bytes a file is read at: one larger is added without its bytes, to be refused by name. */
    val fileLimit: Long = SayFile.MAX_BYTES.toLong()

    /** `image`: it came as a picture, so it's drawn afresh whatever its first bytes say. */
    fun add(name: String?, data: NSData?, size: Long, image: Boolean) {
        items += SharedItem(name, data?.toByteArray(), size, image)
    }
}

/**
 * What the share extension shows: the share sheet's screen ([ShareInScreen]) for `items`, sending to a session of a
 * fleet the app is signed in to, with `suggested` (the session the system suggested, by address) picked to start
 * with. It reads only what the app left in the App Group: the [ai.fleetlayer.mobile.app.Handoff] and the tokens'
 * copies. `done` gets true once the message is sent, false when the person cancels.
 */
@Suppress("FunctionName", "unused")
fun ShareViewController(items: SharedItems, suggested: String?, done: (Boolean) -> Unit): UIViewController {
    val shared = items.items.toList()
    val share = launchShareIn(groupFolder(), KeychainTokens(shared = appGroup()), suggested)
    return ComposeUIViewController { ShareInScreen(share, shared, done = done) }
}
