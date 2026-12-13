package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.KeychainTokens
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.appGroup
import ai.fleetlayer.mobile.app.UserDefaultsPreferences
import ai.fleetlayer.mobile.app.SecureEnclaveKeys
import ai.fleetlayer.mobile.app.groupFolder
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.ui.ShareInPage
import ai.fleetlayer.mobile.ui.toByteArray
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import platform.Foundation.NSData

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

    /** Words shared (a link and its title, text), for the message box while the person hasn't typed there. */
    internal var text by mutableStateOf("")

    fun addText(text: String) {
        this.text = text
    }

    /** Every item is in. */
    fun finish() {
        loading = false
    }
}

/**
 * The share sheet as the share extension's SwiftUI screen draws it (sc-12579): the same words, switches and taps as
 * Android's Compose screen, from [ShareInPage], for `items`, sending to a session of a fleet the app is signed in to,
 * with `suggested` (the session the system suggested, by address) picked to start with. It reads only what the app left
 * in the App Group: the [ai.fleetlayer.mobile.app.Handoff] and the tokens' copies. `done` gets true once the message is
 * sent, false when the person cancels.
 */
fun shareSheet(items: SharedItems, suggested: String?, done: (Boolean) -> Unit): ShareSheet {
    val scope = MainScope()
    // The messages key the app keeps in the App Group, so what's shared goes sealed as the app's messages do (sc-12541).
    val share = launchShareIn(
        groupFolder(),
        KeychainTokens(shared = appGroup()),
        suggested,
        messagesKeys = appGroup()?.let { SecureEnclaveKeys(group = it) },
        preferences = UserDefaultsPreferences(),
    )
    val page = ShareInPage(share, "", scope, done)
    scope.launch {
        snapshotFlow { items.items.toList() to items.loading }.collect { (now, loading) ->
            page.items = now
            page.loading = loading
        }
    }
    scope.launch {
        // What was shared as words fills the box, unless the person has typed there already.
        snapshotFlow { items.text }.collect { words -> if (words.isNotEmpty() && page.text.isEmpty()) page.type(words) }
    }
    return ShareSheet(page, scope)
}

/** The made-up share sheet ([demoShareIn]) for the iPhone app's pictures, as `-demoPage sharein` opens it. */
fun demoShareSheet(arguments: List<String>): ShareSheet? {
    if (!demoShareInPage(arguments)) return null
    val scope = MainScope()
    return ShareSheet(demoShareIn(arguments, scope) {}, scope)
}
