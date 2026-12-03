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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
}

/** Places a menu against its anchor, kept inside the window. */
private class MenuPosition(private val place: MenuPlace, private val gap: Int) : PopupPositionProvider {
    override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
        val end = place == MenuPlace.BELOW_END || place == MenuPlace.ABOVE_END
        val above = place == MenuPlace.ABOVE || place == MenuPlace.ABOVE_END
        val x = if (end) anchorBounds.right - popupContentSize.width else anchorBounds.left
        val y = if (above) anchorBounds.top - popupContentSize.height - gap else anchorBounds.bottom + gap
        return IntOffset(
            x.coerceIn(0, maxOf(0, windowSize.width - popupContentSize.width)),
            y.coerceIn(0, maxOf(0, windowSize.height - popupContentSize.height)),
        )
    }
}

/** A menu that opens over the screen from a press: rows of choices on a rounded card. */
@Composable
fun Menu(items: List<MenuItem>, dismiss: () -> Unit, place: MenuPlace? = null) {
    val gap = with(LocalDensity.current) { 8.dp.roundToPx() }
    val position = remember(place, gap) { place?.let { MenuPosition(it, gap) } }
    val card: @Composable () -> Unit = {
        Column(
            Modifier
                .padding(top = if (place == null) 8.dp else 0.dp)
                .widthIn(min = 220.dp, max = 280.dp)
                .shadow(24.dp, RoundedCornerShape(22.dp), ambientColor = colours.shadow, spotColor = colours.shadow)
                .background(if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFFBFBFD), RoundedCornerShape(22.dp))
                .padding(vertical = 6.dp),
        ) {
            items.forEach { item ->
                Row(
                    Modifier
                        .fillMaxWidth()
                        .clickable {
                            dismiss()
                            item.action()
                        }
                        .padding(horizontal = 18.dp, vertical = 11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(Modifier.width(24.dp)) { if (item.chosen) Symbol(Symbols.checkmark, colours.label, 14.dp) }
                    Txt(item.title, Type.body, modifier = Modifier.weight(1f), maxLines = 1)
                    if (item.symbol != null) Symbol(item.symbol, colours.label, 19.dp)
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
    Dialog(onDismissRequest = dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(
            Modifier.width(300.dp).background(if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFF7F7F7), RoundedCornerShape(30.dp)).padding(20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Txt(title, Type.headline, align = TextAlign.Center)
            Txt(message, Type.subheadline, colours.label, align = TextAlign.Center)
            Spacer(Modifier.height(10.dp))
            Box(
                Modifier.fillMaxWidth().height(48.dp).background(colours.fillTertiary, RoundedCornerShape(50)).clickable(onClick = dismiss),
                contentAlignment = Alignment.Center,
            ) { Txt("OK", Type.headline, colours.label) }
        }
    }
}

/**
 * A sheet over the screen, as tall as `fraction` of it, with its own bar: a title in the middle and Done at the
 * trailing end. The back gesture, a tap outside it or Done closes it.
 */
@Composable
fun Sheet(title: String, fraction: Float = 0.55f, dismiss: () -> Unit, content: @Composable () -> Unit) {
    val rise = remember { Animatable(1f) }
    LaunchedEffect(Unit) { rise.animateTo(0f, tween(380)) }
    val state = rememberNavigationEventState(currentInfo = NavigationEventInfo.None)
    NavigationBackHandler(state = state, isBackEnabled = true, onBackCompleted = dismiss)
    Popup(onDismissRequest = dismiss, properties = PopupProperties(focusable = true)) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val height = maxHeight * fraction
            Box(
                Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.2f * (1 - rise.value)))
                    .clickable(remember { MutableInteractionSource() }, indication = null, onClick = dismiss),
            )
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 8.dp, vertical = 8.dp)
                    .fillMaxWidth()
                    .height(height)
                    .graphicsLayer { translationY = rise.value * (height.toPx() + 16.dp.toPx()) }
                    .shadow(20.dp, RoundedCornerShape(36.dp))
                    .background(colours.background, RoundedCornerShape(36.dp))
                    .clickable(remember { MutableInteractionSource() }, indication = null) {},
            ) {
                Box(Modifier.fillMaxWidth().height(56.dp).padding(horizontal = 16.dp)) {
                    Txt(title, Type.headline, modifier = Modifier.align(Alignment.Center))
                    Txt(
                        "Done",
                        Type.body.copy(fontWeight = FontWeight.SemiBold),
                        colours.accent,
                        Modifier.align(Alignment.CenterEnd).clickable(onClick = dismiss).padding(8.dp),
                    )
                }
                content()
            }
        }
    }
}
