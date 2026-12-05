package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.HandoffSession
import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.app.ShareState
import ai.fleetlayer.mobile.app.SharedItem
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The share sheet's screen: the pictures and files shared, a line for words (starting with `words`, text another app
 * shared), and the sessions to send them to, the one picked first already chosen. Send sends; Cancel or a sent
 * message calls [done] (true once it's sent).
 */
@Composable
fun ShareInScreen(share: ShareIn, items: List<SharedItem>, words: String = "", done: (Boolean) -> Unit) {
    CompositionLocalProvider(LocalPalette provides if (isSystemInDarkTheme()) Palette.dark else Palette.light) {
        var text by remember { mutableStateOf(words) }
        val scope = rememberCoroutineScope()
        val state = share.state
        val sending = state == ShareState.Sending
        val queued = state as? ShareState.Queued
        val failed = state as? ShareState.Failed
        LaunchedEffect(share.fleet) { share.refresh() }
        LaunchedEffect(state) {
            if (state == ShareState.Sent) {
                delay(300)
                done(true)
            }
        }
        // Clear of the status bar and the keyboard on Android, where the activity is edge to edge; iOS's share sheet
        // is already a sheet below them.
        Column(Modifier.fillMaxSize().background(colours.background).windowInsetsPadding(WindowInsets.safeDrawing).hidesKeyboard()) {
            SheetBar(
                when (state) {
                    ShareState.Sending -> "Sending…"
                    ShareState.Sent -> "Sent"
                    is ShareState.Queued -> "Waiting"
                    is ShareState.Failed -> "Not Sent"
                    ShareState.Ready -> "Send to"
                },
                // Once it's waiting in the app, it's on its way: closing isn't cancelling it.
                leading = if (queued != null) SheetButton("Done") { done(true) } else SheetButton("Cancel", enabled = !sending) { done(false) },
                trailing = SheetButton("Send", prominent = true, enabled = share.chosen != null && !sending && (state == ShareState.Ready || failed != null)) {
                    scope.launch { share.send(text, items) }
                },
            )
            // Under the bar, where it's seen however far the list is scrolled.
            val notice = when {
                queued != null -> (queued.why?.let { "Not delivered yet: ${it.trimEnd('.')}. " } ?: "Not delivered yet. ") + "Fleetlayer sends it when you next open it."
                failed != null -> failed.why
                else -> null
            }
            if (notice != null) {
                Txt(notice, Type.footnote, if (failed != null) colours.red else colours.secondary, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp))
            }
            FormScroll {
                Thumbs(items.filter { it.picture }.mapNotNull { it.bytes })
                SharedFiles(items.filter { !it.picture })
                if (share.fleets.isEmpty()) {
                    FormSection(footer = "Sign in to your fleet in Fleetlayer first.") {}
                    return@FormScroll
                }
                FormSection(gap = 16.dp) {
                    row { place -> FieldRow(place, "Add a message", text, { text = it }, FieldKind.MESSAGE, lines = 6) }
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
                            FormRow(place, onClick = { if (!sending && queued == null) share.chosen = session.address }) {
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
