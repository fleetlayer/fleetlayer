package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.layout
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Constraints
import kotlin.math.ceil

/**
 * The iPhone's line breaking never leaves a paragraph's last line holding a single word: the word before it comes
 * down with it ("…this week's release / build take?", not "…release build / take?"). Compose breaks lines greedily,
 * so the text is given a little less width when that would happen. Only the last paragraph is looked at, and only
 * when nothing above its last two lines would move; a bubble narrows with its text, as the iPhone's does.
 *
 * Goes last on the text's modifier, where the constraints are the text's own. `text` and `style` are what it draws.
 */
@Composable
internal fun Modifier.noOrphan(text: AnnotatedString, style: TextStyle): Modifier {
    val measurer = rememberTextMeasurer(cacheSize = 16)
    return layout { measurable, constraints ->
        val width = if (constraints.hasBoundedWidth) orphanFree(measurer, text, style, constraints.maxWidth) else constraints.maxWidth
        // Broken at the narrower width, and still as wide as it's asked to be (a message across the screen).
        val placeable = measurable.measure(constraints.copy(minWidth = minOf(constraints.minWidth, width), maxWidth = width))
        layout(maxOf(placeable.width, constraints.minWidth), placeable.height) { placeable.place(0, 0) }
    }
}

@Composable
internal fun Modifier.noOrphan(text: String, style: TextStyle): Modifier = noOrphan(AnnotatedString(text), style)

/** The width to break `text` at: `most`, or a little less when that leaves one word alone on the last line. */
private fun orphanFree(measurer: TextMeasurer, text: AnnotatedString, style: TextStyle, most: Int): Int {
    val s = text.text
    if (' ' !in s) return most
    val first = measurer.measure(text, style, constraints = Constraints(maxWidth = most))
    val n = first.lineCount
    if (n < 2) return most
    val last = n - 1
    val alone = s.substring(first.getLineStart(last), first.getLineEnd(last, visibleEnd = true)).trim()
    if (alone.isEmpty() || ' ' in alone) return most
    // The line above must be the same paragraph's.
    val aboveStart = first.getLineStart(last - 1)
    val aboveEnd = first.getLineEnd(last - 1, visibleEnd = true)
    if (s.getOrNull(first.getLineEnd(last - 1) - 1) == '\n') return most
    val cut = s.substring(aboveStart, aboveEnd).trimEnd().lastIndexOf(' ')
    if (cut <= 0) return most
    // Just room for the line above without its last word.
    val narrow = ceil(first.getHorizontalPosition(aboveStart + cut, usePrimaryDirection = true)).toInt() + 1
    if (narrow >= most) return most
    val again = measurer.measure(text, style, constraints = Constraints(maxWidth = narrow))
    if (again.lineCount != n) return most
    for (i in 0 until n - 2) if (again.getLineEnd(i) != first.getLineEnd(i)) return most
    return narrow
}
