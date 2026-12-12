package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.KeychainTokens
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.appGroup
import ai.fleetlayer.mobile.app.UserDefaultsPreferences
import ai.fleetlayer.mobile.app.SecureEnclaveKeys
import ai.fleetlayer.mobile.app.groupFolder
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.ui.ShareInScreen
import ai.fleetlayer.mobile.ui.toByteArray
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.window.ComposeUIViewController
import platform.Foundation.NSData
import platform.UIKit.UIViewController

/**
 * What another app shared, as the share extension's Swift side loads it, one item at a time while the screen already
 * shows: a picture or a file, its
 * name when it came with one, its bytes (none for a file over [fileLimit] bytes, never read), and its size.
 */
class SharedItems {
    internal val items = mutableStateListOf<SharedItem>()

    /** Still reading them: the screen shows at once, and Send waits until [finish]. */
    internal var loading by mutableStateOf(true)

    /** The most bytes a file is read at: one larger is added without its bytes, to be refused by name. */
    val fileLimit: Long = SayFile.MAX_BYTES.toLong()

    /** `image`: it came as a picture, so it's drawn afresh whatever its first bytes say. */
    fun add(name: String?, data: NSData?, size: Long, image: Boolean) {
        items += SharedItem(name, data?.toByteArray(), size, image)
    }

    /** Every item is in. */
    fun finish() {
        loading = false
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
    // The messages key the app keeps in the App Group, so what's shared goes sealed as the app's messages do (sc-12541).
    val share = launchShareIn(
        groupFolder(),
        KeychainTokens(shared = appGroup()),
        suggested,
        messagesKeys = appGroup()?.let { SecureEnclaveKeys(group = it) },
        preferences = UserDefaultsPreferences(),
    )
    return ComposeUIViewController { ShareInScreen(share, items.items.toList(), loading = items.loading, done = done) }
}
