package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ShareIn
import ai.fleetlayer.mobile.app.ShareState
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
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The share sheet's screen: the pictures shared, a line for words, and the sessions to send them to, the one picked
 * first already chosen. Send sends; Cancel or a sent message calls [done] (true once it's sent).
 */
@Composable
fun ShareInScreen(share: ShareIn, pictures: List<ByteArray>, done: (Boolean) -> Unit) {
    CompositionLocalProvider(LocalPalette provides if (isSystemInDarkTheme()) Palette.dark else Palette.light) {
        var text by remember { mutableStateOf("") }
        val scope = rememberCoroutineScope()
        val state = share.state
        val sending = state == ShareState.Sending
        LaunchedEffect(share.fleet) { share.refresh() }
        LaunchedEffect(state) {
            if (state == ShareState.Sent) {
                delay(300)
                done(true)
            }
        }
        // Clear of the status bar and the keyboard on Android, where the activity is edge to edge; iOS's share sheet
        // is already a sheet below them.
        Column(Modifier.fillMaxSize().background(colours.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
            SheetBar(
                when (state) {
                    ShareState.Sending -> "Sending…"
                    ShareState.Sent -> "Sent"
                    else -> "Send to"
                },
                leading = SheetButton("Cancel", enabled = !sending) { done(false) },
                trailing = SheetButton("Send", prominent = true, enabled = share.chosen != null && !sending && state != ShareState.Sent) {
                    scope.launch { share.send(text, pictures) }
                },
            )
            FormScroll {
                Thumbs(pictures)
                if (share.fleets.isEmpty()) {
                    FormSection(footer = "Sign in to your fleet in Fleetlayer first.") {}
                    return@FormScroll
                }
                FormSection(gap = 16.dp) {
                    row { place -> FieldRow(place, "Add a message", text, { text = it }) }
                }
                if (share.fleets.size > 1) {
                    val shown = share.fleet
                    FormSection(gap = 16.dp) {
                        row { place ->
                            SegmentedRow(place, share.fleets.map { it.account.host to it }, shown ?: share.fleets.first()) { share.show(it) }
                        }
                    }
                }
                val failed = state as? ShareState.Failed
                FormSection(footer = failed?.why, footerColour = colours.red) {
                    for (session in share.sessions) {
                        row { place ->
                            FormRow(place, onClick = { if (!sending) share.chosen = session.address }) {
                                Column(Modifier.weight(1f)) {
                                    Txt(session.name, Type.body, maxLines = 1)
                                    Txt(session.node, Type.footnote, colours.secondary, maxLines = 1)
                                }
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
