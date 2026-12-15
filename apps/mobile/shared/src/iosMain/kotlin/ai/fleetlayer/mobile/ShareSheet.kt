package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.WorkingStyle
import ai.fleetlayer.mobile.core.fileSize
import ai.fleetlayer.mobile.ui.ShareInPage
import ai.fleetlayer.mobile.ui.toNSData
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import platform.Foundation.NSData

/**
 * The share sheet for SwiftUI: [ShareInPage]'s state as one plain [ShareView] each time it changes, and its taps. The
 * share extension draws it natively, since Compose's screen and its drawing surfaces took the extension to the edge of
 * its 120 MB (sc-12579).
 */
class ShareSheet internal constructor(private val page: ShareInPage, private val scope: CoroutineScope) {
    /** Calls `changed` with the screen as it is now, and again each time it changes, on the main thread. */
    fun watch(changed: (ShareView) -> Unit) {
        Notifications.start()
        scope.launch { snapshotFlow { view() }.collect(changed) }
    }

    private fun view(): ShareView {
        val look = page.share.look
        return ShareView(
            title = page.title,
            leading = page.leading.label,
            leadingEnabled = page.leading.enabled,
            trailing = page.trailing.label,
            trailingEnabled = page.trailing.enabled,
            notice = page.notice?.text,
            noticeError = page.notice?.error == true,
            writing = page.writing,
            text = page.text,
            problem = page.problem,
            length = page.length,
            lengthOver = page.lengthOver,
            offersFile = page.offersFile,
            sentWords = page.sentWords,
            pictures = page.pictures.size,
            files = page.files.map { (name, size) -> ShareFile(name, if (size >= 0) fileSize(size) else null) },
            signedOut = page.signedOut,
            fleets = page.fleets.map { it.account.host },
            fleet = page.fleets.indexOf(page.fleet),
            filter = page.filter,
            rows = page.rows.map { row ->
                ShareRow(
                    address = row.session.address,
                    name = row.session.name,
                    node = row.session.node,
                    light = look.colour(row.mark, dark = false).rgb,
                    dark = look.colour(row.mark, dark = true).rgb,
                    glyph = when (row.mark) {
                        StatusMark.NEEDS_YOU -> "hand"
                        StatusMark.JUST_FINISHED, StatusMark.UNREAD -> "tick"
                        StatusMark.MUTED_IDLE, StatusMark.STOPPED, StatusMark.OUT_OF_USAGE -> "pause"
                        StatusMark.WORKING, StatusMark.READ -> null
                    },
                    breathes = row.mark == StatusMark.WORKING && look.working == WorkingStyle.PULSE && !look.still,
                    bold = row.bold,
                    chosen = row.chosen,
                )
            },
        )
    }

    /** The `index`th picture shared, as it was read: the screen draws its own small copy. */
    fun picture(index: Int): NSData? = page.pictures.getOrNull(index)?.toNSData()

    fun type(text: String) = page.type(text)

    fun filter(words: String) = page.filter(words)

    fun showFleet(index: Int) {
        page.fleets.getOrNull(index)?.let(page::show)
    }

    fun choose(address: String) = page.choose(address)

    fun sendAsFile() = page.sendAsFile()

    fun tapLeading() = page.tapLeading()

    fun tapTrailing() = page.tapTrailing()

    /** The sheet has gone: nothing more is watched or asked. */
    fun close() = scope.cancel()
}

/** The share sheet's screen as it is at one moment. */
data class ShareView(
    val title: String,
    val leading: String,
    val leadingEnabled: Boolean,
    val trailing: String,
    val trailingEnabled: Boolean,
    /** The line under the bar; red when `noticeError`. */
    val notice: String?,
    val noticeError: Boolean,
    /** The message box shows. */
    val writing: Boolean,
    val text: String,
    val problem: String?,
    val length: String?,
    val lengthOver: Boolean,
    val offersFile: Boolean,
    /** The words as they went, once they can't change. */
    val sentWords: String?,
    /** How many of the items shared are pictures, which the extension draws from its own copies. */
    val pictures: Int,
    val files: List<ShareFile>,
    val signedOut: Boolean,
    /** The fleets to pick between by host, and which is shown (empty with only one). */
    val fleets: List<String>,
    val fleet: Int,
    val filter: String,
    val rows: List<ShareRow>,
)

data class ShareFile(val name: String, val size: String?)

/** A session to send to: its mark's colour in light and dark, its glyph (`hand`, `tick`, `pause`, or none). */
data class ShareRow(
    val address: String,
    val name: String,
    val node: String,
    val light: HexColour.Rgb,
    val dark: HexColour.Rgb,
    val glyph: String?,
    val breathes: Boolean,
    val bold: Boolean,
    val chosen: Boolean,
)

/**
 * Tells snapshot observers about changes made outside a composition, as Compose's own screens do while one shows: with
 * no Compose screen in the share extension, [snapshotFlow] would otherwise never hear of a change.
 */
private object Notifications {
    private var started = false
    private var pending = false
    private val scope = MainScope()

    fun start() {
        if (started) return
        started = true
        Snapshot.registerGlobalWriteObserver {
            if (!pending) {
                pending = true
                scope.launch {
                    pending = false
                    Snapshot.sendApplyNotifications()
                }
            }
        }
    }
}
