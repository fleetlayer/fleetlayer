package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.DisplayClock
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
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.BiasAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.LastBaseline
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.unit.constrainWidth
import androidx.compose.runtime.mutableStateOf
import kotlin.math.roundToInt
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Text in one of the app's styles. Cut short to `maxLines`, it ends at a word, as the iPhone's does ([WordText]). */
@Composable
fun Txt(
    text: String,
    style: TextStyle = Type.body,
    color: Color = colours.label,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    align: TextAlign? = null,
) {
    val styled = style.copy(color = color, textAlign = align ?: TextAlign.Unspecified)
    // Prose is typeset; text in the mono face is code, drawn as written.
    val shown = if (style.fontFamily == monospaced) text else typeset(text)
    if (maxLines == Int.MAX_VALUE) {
        BasicText(shown, modifier = modifier, style = styled)
    } else {
        WordText(AnnotatedString(shown), styled, maxLines, modifier)
    }
}

/**
 * Text cut short to `maxLines` the way the iPhone cuts it: at the end of a word, then "…" ("variables…", never
 * "variables at r…"). Compose's own ellipsis cuts mid-word, so the text is laid out here: whole, and when it doesn't
 * fit, a word shorter each time until it does with the "…" after it. A single word too long for its line is cut where
 * it runs out of room, as the iPhone cuts it too. Every text the app cuts short goes through here.
 */
@Composable
fun WordText(text: AnnotatedString, style: TextStyle, maxLines: Int, modifier: Modifier = Modifier) {
    val measurer = rememberTextMeasurer(cacheSize = 8)
    val shown = remember { mutableStateOf<TextLayoutResult?>(null) }
    Layout(
        modifier
            .semantics { this.text = text }
            .drawBehind { shown.value?.let { drawText(it) } },
    ) { _, constraints ->
        val result = wordCut(measurer, text, style, maxLines, constraints)
        if (shown.value != result) shown.value = result
        val width = constraints.constrainWidth(result.size.width)
        val height = constraints.constrainHeight(result.size.height)
        layout(width, height, mapOf(FirstBaseline to result.firstBaseline.roundToInt(), LastBaseline to result.lastBaseline.roundToInt())) {}
    }
}

/** `text` laid out in at most `maxLines`, cut at the end of a word with "…" when it doesn't fit. */
internal fun wordCut(measurer: TextMeasurer, text: AnnotatedString, style: TextStyle, maxLines: Int, constraints: Constraints): TextLayoutResult {
    fun measure(t: AnnotatedString, overflow: TextOverflow = TextOverflow.Clip) =
        measurer.measure(t, style, overflow = overflow, softWrap = true, maxLines = maxLines, constraints = constraints)
    val whole = measure(text)
    if (!whole.hasVisualOverflow) return whole
    val s = text.text
    var end = whole.getLineEnd(minOf(maxLines, whole.lineCount) - 1, visibleEnd = true)
    // A few words back at most: past that, a line holds one long word, cut where it ends.
    repeat(12) {
        var cut = end
        while (cut > 0 && !s[cut - 1].isWhitespace()) cut--
        while (cut > 0 && s[cut - 1].isWhitespace()) cut--
        if (cut <= 0) return measure(text, TextOverflow.Ellipsis)
        val tried = measure(buildAnnotatedString {
            append(text.subSequence(0, cut))
            append("\u2026")
        })
        if (!tried.hasVisualOverflow) return tried
        end = cut
    }
    return measure(text, TextOverflow.Ellipsis)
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
 * One row of an inset grouped list: on its card, which sits on a hairline (never a shadow, as on fleetlayer.ai), with
 * the line under it starting where its text does (`lineStart` from the card's edge), and greyed while it's pressed
 * when it can be tapped.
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
    val pressedColour = colours.fillSecondary
    Row(
        modifier
            .padding(horizontal = Measure.cardSide)
            .fillMaxWidth()
            .clip(place.shape())
            .background(if (pressed) pressedColour else colours.card)
            .then(if (onClick != null) Modifier.clickable(interaction, indication = null, onClick = onClick) else Modifier)
            .drawWithContent {
                drawContent()
                // The card's hairline: this row's part of one rounded outline, running on past its open edges.
                val line = 1.dp.toPx()
                val corner = Measure.cardCorner.toPx()
                val top = if (place.first) line / 2 else -2 * corner
                val bottom = if (place.last) size.height - line / 2 else size.height + 2 * corner
                drawRoundRect(
                    separator,
                    topLeft = Offset(line / 2, top),
                    size = Size(size.width - line, bottom - top),
                    cornerRadius = CornerRadius(corner - line / 2),
                    style = Stroke(line),
                )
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

/**
 * A tab's first screen: its name over `content`. On Android, Material's medium top app bar ([MaterialRoot]); on the
 * iPhone, [TopTitle] under the status bar.
 */
@Composable
fun RootScreen(title: String, pinned: (@Composable ColumnScope.() -> Unit)? = null, content: @Composable ColumnScope.() -> Unit) {
    if (material) {
        MaterialRoot(title, pinned = pinned, content = content)
        return
    }
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle(title)
        pinned?.invoke(this)
        content()
    }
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
            .tapsToTop()
            .padding(start = Measure.side + 2.7.dp, end = Measure.side, top = Measure.titleTop, bottom = Measure.titleBottom),
        maxLines = 1,
    )
}

/**
 * The system's activity indicator: for loading, never for an agent at work. The pictures of the app (`-frozen`, which
 * fixes [DisplayClock]) hold it at its first step: a turning one was caught at a different step in each run (main's
 * iPhone builds 5577 to 5601, new-session-starting).
 */
@Composable
fun Spinner(modifier: Modifier = Modifier, size: Dp = 20.dp, colour: Color = colours.secondary) {
    val turn by rememberInfiniteTransition("spinner").animateFloat(
        0f, 8f, infiniteRepeatable(tween(800, easing = LinearEasing), RepeatMode.Restart), label = "spinner",
    )
    val still = DisplayClock.fixed != null
    Canvas(modifier.size(size)) {
        val step = if (still) 0 else turn.toInt()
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

/** What the screen shows when it has nothing to list: a symbol and a few words, in the middle, and maybe a button. */
@Composable
fun BoxScope.Unavailable(
    title: String,
    symbol: androidx.compose.ui.graphics.vector.ImageVector,
    detail: String? = null,
    action: String? = null,
    go: () -> Unit = {},
) {
    Column(
        Modifier.align(Alignment.Center).padding(horizontal = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Symbol(symbol, colours.secondary, 44.dp)
        Spacer(Modifier.size(4.dp))
        Txt(title, Type.headline.size(Type.largeTitle.fontSize * (22f / 34f)), align = TextAlign.Center)
        if (detail != null) Txt(detail, Type.subheadline, colours.secondary, align = TextAlign.Center)
        if (action != null) {
            Spacer(Modifier.size(4.dp))
            MiniButton(action, action = go)
        }
    }
}

/**
 * A list with nothing in it yet (DESIGN.md's empty states, sc-11014): what shows up here and, maybe, how, with no
 * picture, in the top third of the screen. With no [detail], it's the one quiet line of "All caught up".
 */
@Composable
fun BoxScope.Empty(title: String, detail: String? = null) {
    Column(
        Modifier.align(BiasAlignment(0f, -0.45f)).padding(horizontal = 40.dp).widthIn(max = 420.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (detail == null) {
            Txt(title, Type.body, colours.secondary, align = TextAlign.Center)
        } else {
            // On Android the title takes Material's title role, which is Space Grotesk in our type.
            Txt(title, if (material) Type.title else Type.headline, align = TextAlign.Center)
            Txt(detail, Type.subheadline, colours.secondary, align = TextAlign.Center)
        }
    }
}

/** A screen of the grouped background, for what's still to come. */
@Composable
fun Blank(content: @Composable BoxScope.() -> Unit = {}) {
    Box(Modifier.fillMaxSize().background(colours.background), content = content)
}
