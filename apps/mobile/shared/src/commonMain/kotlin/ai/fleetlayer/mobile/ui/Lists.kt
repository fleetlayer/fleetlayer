package ai.fleetlayer.mobile.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Text in one of the app's styles. */
@Composable
fun Txt(
    text: String,
    style: TextStyle = Type.body,
    color: Color = colours.label,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    align: TextAlign? = null,
) {
    BasicText(
        text,
        modifier = modifier,
        style = style.copy(color = color, textAlign = align ?: TextAlign.Unspecified),
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
    )
}

/** Where a row sits in its card: its corners and whether a line divides it from the next. */
data class Place(val first: Boolean, val last: Boolean) {
    fun shape(corner: Dp = Measure.cardCorner): Shape = RoundedCornerShape(
        topStart = if (first) corner else 0.dp,
        topEnd = if (first) corner else 0.dp,
        bottomStart = if (last) corner else 0.dp,
        bottomEnd = if (last) corner else 0.dp,
    )

    companion object {
        fun of(index: Int, count: Int) = Place(first = index == 0, last = index == count - 1)
        val alone = Place(first = true, last = true)
    }
}

/**
 * One row of an inset grouped list: on its card, with the line under it starting where its text does (`lineStart`
 * from the card's edge), and greyed while it's pressed when it can be tapped.
 */
@Composable
fun CardRow(
    place: Place,
    modifier: Modifier = Modifier,
    lineStart: Dp = Measure.rowSide,
    padding: PaddingValues = PaddingValues(horizontal = Measure.rowSide, vertical = 11.dp),
    minHeight: Dp = 52.dp,
    onClick: (() -> Unit)? = null,
    content: @Composable RowScope.() -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val separator = colours.separator
    val pressedColour = if (colours.dark) Color(0xFF3A3A3C) else Color(0xFFD1D1D6)
    Row(
        modifier
            .padding(horizontal = Measure.cardSide)
            .fillMaxWidth()
            .clip(place.shape())
            .background(if (pressed) pressedColour else colours.card)
            .then(if (onClick != null) Modifier.clickable(interaction, indication = null, onClick = onClick) else Modifier)
            .drawWithContent {
                drawContent()
                if (!place.last) {
                    val y = size.height - 1.dp.toPx() / 2
                    drawLine(separator, Offset(lineStart.toPx(), y), Offset(size.width - Measure.rowSide.toPx(), y), 1.dp.toPx())
                }
            }
            .heightIn(min = minHeight)
            .padding(padding),
        verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}

/** A section's heading over its card. */
@Composable
fun SectionHeader(title: String, modifier: Modifier = Modifier, top: Dp = 26.dp) {
    Txt(
        title,
        Type.headline,
        colours.secondary,
        modifier.padding(start = Measure.cardSide + Measure.rowSide, end = Measure.cardSide + Measure.rowSide, top = top, bottom = 11.dp),
        maxLines = 1,
    )
}

/** Text under a section's card. */
@Composable
fun SectionFooter(content: @Composable () -> Unit) {
    Box(Modifier.padding(start = Measure.cardSide + Measure.rowSide, end = Measure.cardSide + Measure.rowSide, top = 7.dp)) { content() }
}

/** A list row's disclosure mark. */
@Composable
fun Chevron(colour: Color = colours.tertiary, height: Dp = 13.dp) {
    Symbol(Symbols.chevron, colour, height)
}

/** A tab's name at the top of its first screen, a large title at a fixed height from the top, as on every tab. */
@Composable
fun TopTitle(title: String) {
    Txt(
        title,
        Type.largeTitle,
        modifier = Modifier
            .fillMaxWidth()
            .background(colours.background)
            .padding(start = Measure.side + 2.7.dp, end = Measure.side, top = Measure.titleTop, bottom = Measure.titleBottom),
        maxLines = 1,
    )
}

/** The system's activity indicator: for loading, never for an agent at work. */
@Composable
fun Spinner(modifier: Modifier = Modifier, size: Dp = 20.dp, colour: Color = colours.secondary) {
    val turn by rememberInfiniteTransition("spinner").animateFloat(
        0f, 8f, infiniteRepeatable(tween(800, easing = LinearEasing), RepeatMode.Restart), label = "spinner",
    )
    Canvas(modifier.size(size)) {
        val step = turn.toInt()
        val r = this.size.minDimension / 2
        for (i in 0 until 8) {
            val angle = 2 * PI * i / 8 - PI / 2
            val alpha = 0.25f + 0.75f * (((i - step) % 8 + 8) % 8).let { 1f - it / 8f }
            val from = Offset(center.x + (r * 0.45f * cos(angle)).toFloat(), center.y + (r * 0.45f * sin(angle)).toFloat())
            val to = Offset(center.x + (r * 0.92f * cos(angle)).toFloat(), center.y + (r * 0.92f * sin(angle)).toFloat())
            drawLine(colour.copy(alpha = colour.alpha * alpha), from, to, r * 0.2f, cap = StrokeCap.Round)
        }
    }
}

/** What the screen shows when it has nothing to list: a symbol and a few words, in the middle. */
@Composable
fun BoxScope.Unavailable(title: String, symbol: androidx.compose.ui.graphics.vector.ImageVector, detail: String? = null) {
    Column(
        Modifier.align(Alignment.Center).padding(horizontal = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Symbol(symbol, colours.secondary, 44.dp)
        Spacer(Modifier.size(4.dp))
        Txt(title, Type.headline.size(Type.largeTitle.fontSize * (22f / 34f)), align = TextAlign.Center)
        if (detail != null) Txt(detail, Type.subheadline, colours.secondary, align = TextAlign.Center)
    }
}

/** A screen of the grouped background, for what's still to come. */
@Composable
fun Blank(content: @Composable BoxScope.() -> Unit = {}) {
    Box(Modifier.fillMaxSize().background(colours.background), content = content)
}
