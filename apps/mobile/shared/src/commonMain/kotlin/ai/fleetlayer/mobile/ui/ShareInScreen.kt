package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.HandoffSession
import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.app.ShareState
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.SayProblem
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.sayFileName
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The share sheet's screen: the words to send (starting with `words`, text another app shared), the pictures and files
 * shared, and the sessions to send them to, the one picked first already chosen. Send sends; Cancel or a sent message
 * calls [done] (true once it's sent or left for the app). `loading`: the shared items are still being read, so Send
 * waits for them.
 */
@Composable
fun ShareInScreen(share: ShareIn, items: List<SharedItem>, words: String = "", loading: Boolean = false, done: (Boolean) -> Unit) {
    val palette = if (isSystemInDarkTheme()) Palette.dark else Palette.light
    CompositionLocalProvider(LocalPalette provides palette, LocalTextSelectionColors provides palette.selection) {
        var text by remember { mutableStateOf(words) }
        // Words past the limit, moved into a file of their own to go with what was shared (sc-10565).
        var asFiles by remember { mutableStateOf(listOf<SharedItem>()) }
        val sharing = items + asFiles
        val trouble = if (text.isEmpty()) null else Sayable.problem(text)
        val sayable = trouble == null || (trouble == SayProblem.Empty && sharing.isNotEmpty())
        val scope = rememberCoroutineScope()
        val focus = LocalFocusManager.current
        val keyboard = LocalSoftwareKeyboardController.current
        val state = share.state
        val sending = state == ShareState.Sending
        val queued = state as? ShareState.Queued
        val failed = state as? ShareState.Failed
        val held = state as? ShareState.Held
        // Only while it's being written: once it's on its way, the words stay as they went.
        val editable = state == ShareState.Ready || failed != null
        // A try with no answer for a while can be left to the app (it goes under the same ID), so the sheet never hangs.
        var slow by remember { mutableStateOf(false) }
        LaunchedEffect(share.fleet) { share.refresh() }
        LaunchedEffect(state) {
            slow = false
            if (state == ShareState.Sending) {
                delay(8_000)
                slow = true
            }
            if (state == ShareState.Sent) {
                delay(300)
                done(true)
            }
        }
        fun go(action: suspend () -> Unit) {
            hideKeyboard(focus, keyboard)
            scope.launch { action() }
        }
        // Clear of the status bar and the keyboard on Android, where the activity is edge to edge; iOS's share sheet
        // is already a sheet below them.
        Column(Modifier.fillMaxSize().background(colours.background).windowInsetsPadding(WindowInsets.safeDrawing).hidesKeyboard()) {
            SheetBar(
                when (state) {
                    ShareState.Sending -> "Sending…"
                    ShareState.Sent -> "Sent"
                    is ShareState.Queued -> "Queued"
                    is ShareState.Failed -> "Not Sent"
                    is ShareState.Held -> "Held"
                    ShareState.Ready -> "Send to"
                },
                leading = when {
                    // Once it's waiting in the app or held in the session's box, it's on its way: closing isn't cancelling it.
                    queued != null || held != null -> SheetButton("Done") { done(true) }
                    sending -> SheetButton("Done", enabled = slow) { if (share.leaveWaiting()) done(true) }
                    else -> SheetButton("Cancel") {
                        share.keepDraft(text)
                        done(false)
                    }
                },
                trailing = when {
                    held != null -> SheetButton("Send Anyway", prominent = true) { go { share.sendAnyway() } }
                    else -> SheetButton("Send", prominent = true, enabled = share.chosen != null && !loading && editable && sayable) { go { share.send(text, sharing) } }
                },
            )
            // Under the bar, where it's seen however far the list is scrolled.
            val notice = when {
                // Its machine may have it already (sc-10645): asked again under the same ID, never typed twice.
                queued?.why == SendOutcome.CHECKING -> "It may have gone already. Fleetlayer checks with its machine when you next open it."
                queued != null -> (queued.why?.let { "Not delivered yet: ${it.trimEnd('.')}. " } ?: "Not delivered yet. ") + "Fleetlayer sends it when you next open it."
                held != null -> "It's in the session's input box, not sent: ${held.why.trimEnd('.')}. Send Anyway sends what the box holds."
                failed != null -> failed.why
                sending && slow -> "No answer yet. Done leaves it to Fleetlayer, which sends it once."
                else -> null
            }
            if (notice != null) {
                Txt(notice, Type.footnote, if (failed != null) colours.red else colours.secondary, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp))
            }
            if (share.fleets.isNotEmpty() && editable) {
                // Above the list, never scrolled under the bar: as many lines as are typed, up to six, then it scrolls.
                MessageField(text, { text = it }, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), hint = "Add a message")
                // As the chat's box says it: the count near the limit, past it what to do, and any other problem.
                val over = trouble == SayProblem.TooLong || trouble == SayProblem.TooManyLines
                val asFile = share.takesFiles
                val length = lengthLine(text, trouble, asFile)
                trouble?.takeIf { it != SayProblem.Empty && !over }?.let {
                    Txt(explain(it), Type.caption, colours.red, Modifier.padding(horizontal = 20.dp))
                }
                when {
                    over && length != null -> Row(
                        Modifier.fillMaxWidth().padding(horizontal = 20.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Txt(length, Type.caption, colours.red, Modifier.weight(1f))
                        if (asFile) {
                            MiniButton("Send as a file") {
                                val bytes = text.encodeToByteArray()
                                asFiles = asFiles + SharedItem("message-${fileStamp(DisplayClock.now)}.txt", bytes, bytes.size.toLong())
                                text = ""
                            }
                        }
                    }
                    length != null -> Txt(length, Type.caption.copy(fontFeatureSettings = "tnum"), colours.secondary, Modifier.padding(horizontal = 20.dp))
                }
            }
            FormScroll {
                if (!editable && text.isNotBlank()) {
                    FormSection(gap = 8.dp) {
                        row { _ -> Txt(text, Type.body, modifier = Modifier.fillMaxWidth().padding(horizontal = Measure.rowSide, vertical = 12.dp)) }
                    }
                }
                Thumbs(items.filter { it.picture }.mapNotNull { it.bytes })
                SharedFiles(sharing.filter { !it.picture })
                if (share.fleets.isEmpty()) {
                    FormSection(footer = "Sign in to your fleet in Fleetlayer first.") {}
                    return@FormScroll
                }
                if (share.fleets.size > 1) {
                    val shown = share.fleet
                    FormSection(gap = 16.dp) {
                        row { place ->
                            SegmentedRow(place, share.fleets.map { it.account.host to it }, shown ?: share.fleets.first()) { share.show(it) }
                        }
                    }
                }
                FormSection(gap = 16.dp) {
                    row { place -> FieldRow(place, "Filter", share.filter, share::filter) }
                }
                FormSection(gap = 16.dp) {
                    for (session in share.listed) {
                        row { place ->
                            FormRow(place, onClick = { if (editable) share.chosen = session.address }) {
                                ShareRow(session, share.look, Modifier.weight(1f))
                                if (share.chosen == session.address) {
                                    Spacer(Modifier.width(12.dp))
                                    Symbol(Symbols.checkmark, colours.accent, 17.dp)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/**
 * A session as the Sessions tab shows it, as far as the share sheet knows it: its mark at the name's baseline, the
 * name in bold when it's waiting to be read or needs the person, and its machine under it.
 */
@Composable
private fun ShareRow(session: HandoffSession, look: ViewSettings, modifier: Modifier = Modifier) {
    val mark = session.shownMark
    val bold = mark == StatusMark.UNREAD || mark == StatusMark.NEEDS_YOU || mark == StatusMark.JUST_FINISHED
    val nameStyle = Measure.name(false)
    val markSize = Measure.mark(false)
    val baseline = with(LocalDensity.current) { (nameStyle.lineHeight.toDp() + nameStyle.fontSize.toDp() * 0.7f) / 2 }
    Row(modifier.padding(vertical = Measure.rowPadding(false)), horizontalArrangement = Arrangement.spacedBy(Measure.rowGap(false))) {
        MarkView(mark, look, still = look.still, size = markSize, modifier = Modifier.padding(top = baseline - markSize + 3.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(Measure.lineGap(false))) {
            Txt(session.name, nameStyle.copy(fontWeight = if (bold) FontWeight.SemiBold else FontWeight.Normal), maxLines = 1)
            Txt(session.node, Type.caption, colours.tertiary, maxLines = 1)
        }
    }
}

/** The pictures being shared, small, in a row. */
@Composable
private fun Thumbs(pictures: List<ByteArray>) {
    if (pictures.isEmpty()) return
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = Measure.rowSide, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        for (bytes in pictures) {
            var image by remember(bytes) { mutableStateOf<ImageBitmap?>(null) }
            LaunchedEffect(bytes) { image = drawPicture(bytes, 400) }
            Box(Modifier.size(96.dp).clip(RoundedCornerShape(10.dp)).background(colours.fillTertiary), contentAlignment = Alignment.Center) {
                image?.let { Image(it, contentDescription = "Picture", contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()) }
            }
        }
    }
}

/** The files being shared, by name and size, in a row. */
@Composable
private fun SharedFiles(files: List<SharedItem>) {
    if (files.isEmpty()) return
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = Measure.rowSide, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        for (file in files) FileChip(file.name?.let(::sayFileName) ?: "file", file.size.takeIf { it >= 0 })
    }
}
