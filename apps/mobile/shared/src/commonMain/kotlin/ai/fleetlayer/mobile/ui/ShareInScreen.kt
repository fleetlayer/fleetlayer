package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.demoShareIn
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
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
import androidx.compose.runtime.rememberUpdatedState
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

/**
 * The share sheet's screen: the words to send (starting with `words`, text another app shared), the pictures and files
 * shared, and the sessions to send them to, the one picked first already chosen. What it says and does is
 * [ShareInPage]'s, which the iPhone's share sheet draws in SwiftUI. `loading`: the shared items are still being read, so
 * Send waits for them.
 */
@Composable
fun ShareInScreen(share: ShareIn, items: List<SharedItem>, words: String = "", loading: Boolean = false, done: (Boolean) -> Unit) {
    val scope = rememberCoroutineScope()
    val finish by rememberUpdatedState(done)
    val page = remember(share) { ShareInPage(share, words, scope) { finish(it) } }
    LaunchedEffect(items, loading) {
        page.items = items
        page.loading = loading
    }
    ShareInScreen(page)
}

/** The share sheet over the made-up fleet ([demoShareIn]), for the pictures. */
@Composable
internal fun DemoShareInScreen(arguments: List<String>) {
    val scope = rememberCoroutineScope()
    val page = remember { demoShareIn(arguments, scope) {} }
    val theme = DemoOptions.from(arguments).theme
    ShareInScreen(page, dark = if (theme == null || theme == Theme.SYSTEM) isSystemInDarkTheme() else theme == Theme.DARK)
}

@Composable
internal fun ShareInScreen(page: ShareInPage, dark: Boolean = isSystemInDarkTheme()) {
    val palette = if (dark) Palette.dark else Palette.light
    CompositionLocalProvider(LocalPalette provides palette, LocalTextSelectionColors provides palette.selection) {
        val focus = LocalFocusManager.current
        val keyboard = LocalSoftwareKeyboardController.current
        fun go(action: () -> Unit) {
            hideKeyboard(focus, keyboard)
            action()
        }
        // Clear of the status bar and the keyboard on Android, where the activity is edge to edge.
        Column(Modifier.fillMaxSize().background(colours.background).windowInsetsPadding(WindowInsets.safeDrawing).hidesKeyboard()) {
            SheetBar(
                page.title,
                leading = page.leading.let { SheetButton(it.label, enabled = it.enabled) { page.tapLeading() } },
                trailing = page.trailing.let { SheetButton(it.label, prominent = true, enabled = it.enabled) { go(page::tapTrailing) } },
            )
            page.notice?.let { notice ->
                Txt(notice.text, Type.footnote, if (notice.error) colours.red else colours.secondary, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp))
            }
            if (page.writing) {
                // Above the list, never scrolled under the bar: as many lines as are typed, up to six, then it scrolls.
                MessageField(page.text, page::type, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), hint = "Add a message")
                // As the chat's box says it: the count near the limit, past it what to do, and any other problem.
                page.problem?.let { Txt(it, Type.caption, colours.red, Modifier.padding(horizontal = 20.dp)) }
                val length = page.length
                when {
                    page.lengthOver && length != null -> Row(
                        Modifier.fillMaxWidth().padding(horizontal = 20.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Txt(length, Type.caption, colours.red, Modifier.weight(1f))
                        if (page.offersFile) MiniButton("Send as a file", action = page::sendAsFile)
                    }
                    length != null -> Txt(length, Type.caption.copy(fontFeatureSettings = "tnum"), colours.secondary, Modifier.padding(horizontal = 20.dp))
                }
            }
            FormScroll {
                page.sentWords?.let { words ->
                    FormSection(gap = 8.dp) {
                        row { _ -> Txt(words, Type.body, modifier = Modifier.fillMaxWidth().padding(horizontal = Measure.rowSide, vertical = 12.dp)) }
                    }
                }
                Thumbs(page.pictures)
                SharedFiles(page.files)
                if (page.signedOut) {
                    FormSection(footer = "Sign in to your fleet in Fleetlayer first.") {}
                    return@FormScroll
                }
                if (page.fleets.isNotEmpty()) {
                    FormSection(gap = 16.dp) {
                        row { place ->
                            SegmentedRow(place, page.fleets.map { it.account.host to it }, page.fleet ?: page.fleets.first(), page::show)
                        }
                    }
                }
                FormSection(gap = 16.dp) {
                    row { place -> FieldRow(place, "Filter", page.filter, page::filter) }
                }
                FormSection(gap = 16.dp) {
                    for (listed in page.rows) {
                        row { place ->
                            FormRow(place, onClick = { page.choose(listed.session.address) }) {
                                ShareRow(listed, page.share.look, Modifier.weight(1f))
                                if (listed.chosen) {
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
private fun ShareRow(listed: ShareInPage.Row, look: ViewSettings, modifier: Modifier = Modifier) {
    val session = listed.session
    val mark = listed.mark
    val bold = listed.bold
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
private fun SharedFiles(files: List<Pair<String, Long>>) {
    if (files.isEmpty()) return
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = Measure.rowSide, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        for ((name, size) in files) FileChip(name, size.takeIf { it >= 0 })
    }
}
