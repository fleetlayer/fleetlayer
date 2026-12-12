package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.HandoffFleet
import ai.fleetlayer.mobile.app.HandoffSession
import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.app.ShareState
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.SayProblem
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.sayFileName
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/**
 * The share sheet's screen in words and switches: what its bar, notice, message box and list say and allow, and what
 * each tap does. Android's Compose screen ([ShareInScreen]) and the iPhone's SwiftUI one both draw from it, so the two
 * say and do the same (sc-12579). `done` gets true once the message is sent or left for the app, false when the person
 * cancels. Its state is snapshot state, so a screen redraws as it changes.
 */
class ShareInPage(val share: ShareIn, words: String = "", private val scope: CoroutineScope, private val done: (Boolean) -> Unit) {
    /** The words to send. */
    var text by mutableStateOf(words)
        private set

    /** What another app shared, as it's read in. */
    var items: List<SharedItem> by mutableStateOf(emptyList())

    /** The shared items are still being read, so Send waits for them. */
    var loading by mutableStateOf(false)

    /** Words past the limit, moved into a file of their own to go with what was shared (sc-10565). */
    private var asFiles by mutableStateOf(listOf<SharedItem>())

    /** A try with no answer for a while can be left to the app (it goes under the same ID), so the sheet never hangs. */
    var slow by mutableStateOf(false)
        private set

    init {
        // The fleet's list as it is now, for each fleet shown.
        scope.launch { snapshotFlow { share.fleet }.collectLatest { share.refresh() } }
        scope.launch {
            snapshotFlow { share.state }.collectLatest { state ->
                slow = false
                if (state == ShareState.Sending) {
                    delay(SLOW_MS)
                    slow = true
                }
                if (state == ShareState.Sent) {
                    delay(SENT_MS)
                    done(true)
                }
            }
        }
    }

    /** Everything that goes: what was shared and any words turned into a file. */
    val sharing: List<SharedItem> get() = items + asFiles

    val pictures: List<ByteArray> get() = items.filter { it.picture }.mapNotNull { it.bytes }

    /** The files that go, by the name the session sees and their size in bytes (negative: unknown). */
    val files: List<Pair<String, Long>> get() = sharing.filter { !it.picture }.map { (it.name?.let(::sayFileName) ?: "file") to it.size }

    private val trouble: SayProblem? get() = if (text.isEmpty()) null else Sayable.problem(text)

    private val sayable: Boolean get() = trouble.let { it == null || (it == SayProblem.Empty && sharing.isNotEmpty()) }

    private val state: ShareState get() = share.state

    /** Only while it's being written: once it's on its way, the words stay as they went. */
    val editable: Boolean get() = state == ShareState.Ready || state is ShareState.Failed

    val title: String
        get() = when (state) {
            ShareState.Sending -> "Sending…"
            ShareState.Sent -> "Sent"
            is ShareState.Queued -> "Queued"
            is ShareState.Failed -> "Not Sent"
            is ShareState.Held -> "Held"
            ShareState.Ready -> "Send to"
        }

    /** The bar's left button: Cancel, or Done once the message is on its way (closing then doesn't cancel it). */
    val leading: Button
        get() = when {
            state is ShareState.Queued || state is ShareState.Held -> Button("Done")
            state == ShareState.Sending -> Button("Done", enabled = slow)
            else -> Button("Cancel")
        }

    /** The bar's right button: Send, or Send Anyway for words held in the session's input box. */
    val trailing: Button
        get() = when {
            state is ShareState.Held -> Button("Send Anyway")
            else -> Button("Send", enabled = !signedOut && share.chosen != null && !loading && editable && sayable)
        }

    class Button(val label: String, val enabled: Boolean = true)

    /** The line under the bar, where it's seen however far the list is scrolled; `error` draws it red. */
    val notice: Notice?
        get() {
            val now = state
            return when {
                // Its machine may have it already (sc-10645): asked again under the same ID, never typed twice.
                now is ShareState.Queued && now.why == SendOutcome.CHECKING -> Notice("It may have gone already. Fleetlayer checks with its machine when you next open it.")
                now is ShareState.Queued -> Notice((now.why?.let { "Not delivered yet: ${it.trimEnd('.')}. " } ?: "Not delivered yet. ") + "Fleetlayer sends it when you next open it.")
                now is ShareState.Held -> Notice("It's in the session's input box, not sent: ${now.why.trimEnd('.')}. Send Anyway sends what the box holds.")
                now is ShareState.Failed -> Notice(now.why, error = true)
                now == ShareState.Sending && slow -> Notice("No answer yet. Done leaves it to Fleetlayer, which sends it once.")
                else -> null
            }
        }

    class Notice(val text: String, val error: Boolean = false)

    /** Whether the message box shows: there's a fleet to send to and the words can still change. */
    val writing: Boolean get() = share.fleets.isNotEmpty() && editable

    private val over: Boolean get() = trouble == SayProblem.TooLong || trouble == SayProblem.TooManyLines

    /** What's wrong with the words other than their length, in red under the box. */
    val problem: String? get() = trouble?.takeIf { it != SayProblem.Empty && !over }?.let(::explain)

    /** The count near the limit, and past it what to do; `lengthOver` draws it red. */
    val length: String? get() = lengthLine(text, trouble, share.takesFiles)

    val lengthOver: Boolean get() = over && length != null

    /** Past the limit, to a session that takes files: the words can go as a file instead. */
    val offersFile: Boolean get() = lengthOver && share.takesFiles

    /** The words as they went, once they can't change. */
    val sentWords: String? get() = text.takeIf { !editable && it.isNotBlank() }

    /** Nothing to send to: the app has no fleet signed in. */
    val signedOut: Boolean get() = share.fleets.isEmpty()

    /** The fleets to pick between, by host; empty when there's only one. */
    val fleets: List<HandoffFleet> get() = share.fleets.takeIf { it.size > 1 } ?: emptyList()

    val fleet: HandoffFleet? get() = share.fleet

    val filter: String get() = share.filter

    /** The sessions listed, each with whether it's the one chosen. */
    val rows: List<Row>
        get() = share.listed.map { session ->
            val mark = session.shownMark
            Row(session, mark, bold = mark == StatusMark.UNREAD || mark == StatusMark.NEEDS_YOU || mark == StatusMark.JUST_FINISHED, chosen = share.chosen == session.address)
        }

    class Row(val session: HandoffSession, val mark: StatusMark, val bold: Boolean, val chosen: Boolean)

    fun type(words: String) {
        text = words
    }

    fun filter(words: String) = share.filter(words)

    fun show(fleet: HandoffFleet) = share.show(fleet)

    fun choose(address: String) {
        if (editable) share.chosen = address
    }

    /** Moves the words into a text file that goes with what was shared, and empties the box. */
    fun sendAsFile() {
        val bytes = text.encodeToByteArray()
        asFiles = asFiles + SharedItem("message-${fileStamp(DisplayClock.now)}.txt", bytes, bytes.size.toLong())
        text = ""
    }

    fun tapLeading() {
        when {
            state is ShareState.Queued || state is ShareState.Held -> done(true)
            state == ShareState.Sending -> if (slow && share.leaveWaiting()) done(true)
            else -> {
                share.keepDraft(text)
                done(false)
            }
        }
    }

    fun tapTrailing() {
        when {
            state is ShareState.Held -> scope.launch { share.sendAnyway() }
            trailing.enabled -> scope.launch { share.send(text, sharing) }
        }
    }

    companion object {
        const val SLOW_MS = 8_000L
        const val SENT_MS = 300L
    }
}
