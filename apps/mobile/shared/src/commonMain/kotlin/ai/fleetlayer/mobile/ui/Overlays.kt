package ai.fleetlayer.mobile.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import androidx.navigationevent.NavigationEventInfo
import androidx.navigationevent.compose.NavigationBackHandler
import androidx.navigationevent.compose.rememberNavigationEventState

/** One choice in a menu. `chosen` puts a tick before it, as a picker in a menu does. */
data class MenuItem(
    val title: String,
    val symbol: ImageVector? = null,
    val chosen: Boolean = false,
    /** False: shown muted, and a tap does nothing (a full machine, sc-11260). */
    val enabled: Boolean = true,
    val action: () -> Unit,
)

/** Where a menu opens against what was pressed. */
enum class MenuPlace {
    /** Under it, from its leading edge. */
    BELOW,

    /** Under it, ending at its trailing edge (a button at the top trailing corner). */
    BELOW_END,

    /** Over it, from its leading edge (a button at the bottom). */
    ABOVE,

    /** Over it, ending at its trailing edge. */
    ABOVE_END,

    /** Over it, centred on it (the point a finger is held on), or under it where there's no room above. */
    ABOVE_CENTRE,
}

/** Places a menu against its anchor, kept inside the window and clear of its status bar and home indicator. */
private class MenuPosition(
    private val place: MenuPlace,
    private val gap: Int,
    private val finger: Int,
    private val top: Int,
    private val bottom: Int,
) : PopupPositionProvider {
    override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
        val end = place == MenuPlace.BELOW_END || place == MenuPlace.ABOVE_END
        val above = place == MenuPlace.ABOVE || place == MenuPlace.ABOVE_END || place == MenuPlace.ABOVE_CENTRE
        val x = when {
            place == MenuPlace.ABOVE_CENTRE -> anchorBounds.center.x - popupContentSize.width / 2
            end -> anchorBounds.right - popupContentSize.width
            else -> anchorBounds.left
        }
        // Over a finger, clear of the fingertip as well (sc-12538).
        val clear = if (place == MenuPlace.ABOVE_CENTRE) finger else gap
        val over = anchorBounds.top - popupContentSize.height - clear
        val y = when {
            !above -> anchorBounds.bottom + gap
            // No room over the finger: under it, so the menu never covers where it was held.
            place == MenuPlace.ABOVE_CENTRE && over < top -> anchorBounds.bottom + clear
            else -> over
        }
        return IntOffset(
            x.coerceIn(0, maxOf(0, windowSize.width - popupContentSize.width)),
            y.coerceIn(top, maxOf(top, windowSize.height - bottom - popupContentSize.height)),
        )
    }
}

/** A menu that opens over the screen from a press: rows of choices on a rounded card. */
@Composable
fun Menu(items: List<MenuItem>, dismiss: () -> Unit, place: MenuPlace? = null) {
    val density = LocalDensity.current
    val gap = with(density) { 8.dp.roundToPx() }
    val finger = with(density) { 36.dp.roundToPx() }
    // A long menu scrolls inside the window, clear of the status bar and the home indicator, rather than running off it.
    val insetTop = androidx.compose.foundation.layout.WindowInsets.statusBars.asPaddingValues().calculateTopPadding() + 8.dp
    val insetBottom = androidx.compose.foundation.layout.WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() + 8.dp
    val window = LocalWindowInfo.current.containerSize
    val tallest = with(density) { window.height.toDp() } - insetTop - insetBottom
    val top = with(density) { insetTop.roundToPx() }
    val bottom = with(density) { insetBottom.roundToPx() }
    val position = remember(place, gap, finger, top, bottom) { place?.let { MenuPosition(it, gap, finger, top, bottom) } }
    val shape = RoundedCornerShape(22.dp)
    val card: @Composable () -> Unit = {
        Column(
            Modifier
                .padding(top = if (place == null) 8.dp else 0.dp)
                .widthIn(min = 220.dp, max = 280.dp)
                .heightIn(max = tallest.coerceAtLeast(120.dp))
                .shadow(24.dp, shape, ambientColor = colours.shadow, spotColor = colours.shadow)
                .background(if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFFBFBFD), shape)
                .clip(shape)
                .verticalScroll(rememberScrollState())
                .padding(vertical = 6.dp),
        ) {
            items.forEach { item ->
                Row(
                    Modifier
                        .fillMaxWidth()
                        .clickable(enabled = item.enabled) {
                            dismiss()
                            item.action()
                        }
                        .padding(horizontal = 18.dp, vertical = 11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val ink = if (item.enabled) colours.label else colours.tertiary
                    Box(Modifier.width(24.dp)) { if (item.chosen) Symbol(Symbols.checkmark, ink, 14.dp) }
                    Txt(item.title, Type.body, color = ink, modifier = Modifier.weight(1f), maxLines = 1)
                    if (item.symbol != null) Symbol(item.symbol, ink, 19.dp)
                }
            }
        }
    }
    if (position == null) {
        Popup(onDismissRequest = dismiss, properties = PopupProperties(focusable = true), content = card)
    } else {
        Popup(popupPositionProvider = position, onDismissRequest = dismiss, properties = PopupProperties(focusable = true), content = card)
    }
}

/** An alert with a title, a message and one button. */
@Composable
fun Alert(title: String, message: String, dismiss: () -> Unit) {
    AlertCard(title, message, dismiss, DialogProperties(usePlatformDefaultWidth = false)) {
        AlertButton("OK", colours.fillTertiary, colours.label, dismiss)
    }
}

/**
 * A question with two answers, as [Alert] looks: `yes` in the accent, `no` under it, and `shows` (what saying yes
 * brings) above them. Only an answer closes it (the back
 * gesture is `no`): a stray tap outside never answers for the person.
 */
@Composable
fun Ask(title: String, message: String, yes: String, no: String, onYes: () -> Unit, onNo: () -> Unit, shows: @Composable () -> Unit = {}) {
    AlertCard(title, message, onNo, DialogProperties(usePlatformDefaultWidth = false, dismissOnClickOutside = false), shows) {
        AlertButton(yes, colours.accent, Color.White, onYes)
        AlertButton(no, Color.Transparent, colours.accent, onNo)
    }
}

@Composable
private fun AlertCard(title: String, message: String, dismiss: () -> Unit, properties: DialogProperties, shows: @Composable () -> Unit = {}, buttons: @Composable () -> Unit) {
    Dialog(onDismissRequest = dismiss, properties = properties) {
        Column(
            Modifier.width(300.dp).background(if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFF7F7F7), RoundedCornerShape(30.dp)).padding(20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Txt(title, Type.headline, align = TextAlign.Center)
            Txt(message, Type.subheadline, colours.label, align = TextAlign.Center)
            shows()
            Spacer(Modifier.height(10.dp))
            buttons()
        }
    }
}

@Composable
private fun AlertButton(title: String, fill: Color, ink: Color, go: () -> Unit) {
    Box(
        Modifier.fillMaxWidth().height(48.dp).clip(RoundedCornerShape(50)).background(fill).clickable(onClick = go),
        contentAlignment = Alignment.Center,
    ) { Txt(title, Type.headline, ink) }
}

/** A button in a sheet's bar: a symbol in a round button (✕, ✓), or words. */
class SheetButton(
    val title: String,
    val symbol: ImageVector? = null,
    /** The confirming one, in the accent. */
    val prominent: Boolean = false,
    val enabled: Boolean = true,
    val go: () -> Unit,
)

/**
 * A sheet over the screen, as tall as `fraction` of it, with its own bar: a title in the middle, Done at the trailing
 * end (or `leading` and `trailing` buttons of its own: Cancel and Save). The back gesture, a tap outside it or Done
 * closes it.
 */
@Composable
fun Sheet(
    title: String,
    fraction: Float = 0.55f,
    dismiss: () -> Unit,
    leading: SheetButton? = null,
    trailing: SheetButton? = SheetButton("Done", go = dismiss),
    /** False when the content draws its own bar ([SheetBar]): a sheet with pages pushed inside it. */
    bar: Boolean = true,
    content: @Composable () -> Unit,
) {
    val rise = remember { Animatable(1f) }
    LaunchedEffect(Unit) { rise.animateTo(0f, tween(380)) }
    // A tall sheet is the system's large one: from under the status bar to the bottom edge, square at the bottom. A
    // shorter one floats inside the screen's edges.
    val full = fraction >= 0.9f
    val top = androidx.compose.foundation.layout.WindowInsets.statusBars.asPaddingValues().calculateTopPadding()
    val shape = if (full) RoundedCornerShape(topStart = 38.dp, topEnd = 38.dp) else RoundedCornerShape(36.dp)
    // The medium sheet is the system's glass: lighter than the screen behind it, its cards a shade darker than it
    // (as the glass shows them over a list), its buttons grey. Drawn as those colours, without the blur.
    val outside = colours
    val palette = if (full) {
        outside
    } else if (outside.dark) {
        outside.copy(background = Color(0xFF222223), card = Color(0xFF2E2E2F), bar = Color(0xFF242425), barEdge = Color.Transparent, separator = Color(0xFF3E3E40))
    } else {
        outside.copy(background = Color(0xFFEEEEEE), card = Color(0xFFE0E0E0), bar = Color(0xFFE3E3E3), barEdge = Color.Transparent, separator = Color(0xFFCFCFCF))
    }
    val state = rememberNavigationEventState(currentInfo = NavigationEventInfo.None)
    NavigationBackHandler(state = state, isBackEnabled = true, onBackCompleted = dismiss)
    val bottom = androidx.compose.foundation.layout.WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    Popup(onDismissRequest = dismiss, properties = sheetWindow()) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val height = if (full) maxHeight - top else maxHeight * fraction
            Box(
                Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.2f * (1 - rise.value)))
                    .clickable(remember { MutableInteractionSource() }, indication = null, onClick = dismiss),
            )
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = if (full) 0.dp else 8.dp, vertical = if (full) 0.dp else 8.dp)
                    .fillMaxWidth()
                    .height(height)
                    .graphicsLayer { translationY = rise.value * (height.toPx() + 16.dp.toPx()) }
                    .shadow(20.dp, shape)
                    .background(palette.background, shape)
                    .clip(shape)
                    .clickable(remember { MutableInteractionSource() }, indication = null) {},
            ) {
                CompositionLocalProvider(LocalInSheet provides true, LocalBottomClearance provides if (full) bottom else 0.dp, LocalPalette provides palette, LocalTextSelectionColors provides palette.selection) {
                    Box(Modifier.weight(1f).fillMaxWidth().hidesKeyboard()) {
                        // The medium sheet's bar sits a little lower, under its grabber.
                        Column(Modifier.fillMaxSize().padding(top = if (full) 0.dp else 2.dp)) {
                            if (bar) SheetBar(title, leading, trailing)
                            content()
                        }
                        // The medium sheet's grabber, over whatever the sheet shows.
                        if (!full) {
                            Box(
                                Modifier
                                    .align(Alignment.TopCenter)
                                    .padding(top = 5.dp)
                                    .width(36.dp)
                                    .height(5.dp)
                                    .background(colours.tertiary, RoundedCornerShape(50)),
                            )
                        }
                    }
                }
            }
        }
    }
}

/** Whether what's drawn is inside a sheet: a page pushed there has no status bar above it. */
val LocalInSheet = staticCompositionLocalOf { false }

/** A sheet's bar: its title in the middle, a button at either end. */
@Composable
fun SheetBar(title: String, leading: SheetButton? = null, trailing: SheetButton? = null) {
    Box(Modifier.fillMaxWidth().height(SHEET_BAR).padding(horizontal = 16.dp)) {
        Txt(title, Type.headline, modifier = Modifier.align(Alignment.Center).padding(horizontal = 76.dp), maxLines = 1)
        leading?.let { Box(Modifier.align(Alignment.CenterStart)) { SheetBarButton(it) } }
        trailing?.let { Box(Modifier.align(Alignment.CenterEnd)) { SheetBarButton(it) } }
    }
}

/** How tall a sheet's bar is. */
val SHEET_BAR = 75.dp

@Composable
private fun SheetBarButton(button: SheetButton) {
    if (button.symbol != null) {
        BarSymbol(button.symbol, prominent = button.prominent, enabled = button.enabled, go = button.go)
    } else {
        BarText(button.title, enabled = button.enabled, bold = button.prominent, go = button.go)
    }
}

/** A sheet's window: over the whole screen, the status bar and the home indicator's strip too, where the platform lets it. */
internal expect fun sheetWindow(): PopupProperties
