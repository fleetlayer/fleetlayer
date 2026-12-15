package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.WorkingStyle
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * A session's status mark (sc-11571): one of the logo's squares, its colour the session's state, as on fleetlayer.ai.
 * Working is a plain square that breathes (never a spinner: that means loading); a glyph says the rest where colour
 * alone can't: a hand when it needs you, a tick when it's finished, pause bars when it's muted or stopped. Read is a
 * plain grey square, so the coloured ones draw the eye.
 */
@Composable
fun MarkView(mark: StatusMark, size: Dp = 16.dp, modifier: Modifier = Modifier, glyphs: Boolean = true) {
    val model = LocalModel.current
    // The pictures of the app (`-frozen`) catch every square at the same point.
    MarkView(mark, model.settings, still = model.settings.still || model.frozen, size, modifier, glyphs)
}

/** A mark drawn as `look` has it, with no app around it (the share sheet). */
@Composable
fun MarkView(mark: StatusMark, look: ViewSettings, still: Boolean, size: Dp = 16.dp, modifier: Modifier = Modifier, glyphs: Boolean = true) {
    val colour = Color(look.colour(mark, dark = colours.dark))
    // Too small for a glyph to read (a badge's corner, a group's heading), or one square among many: colour alone.
    val glyph = if (size < 12.dp || !glyphs) null else when (mark) {
        StatusMark.NEEDS_YOU -> Glyph.HAND
        StatusMark.JUST_FINISHED, StatusMark.UNREAD -> Glyph.TICK
        StatusMark.MUTED_IDLE, StatusMark.STOPPED, StatusMark.OUT_OF_USAGE -> Glyph.PAUSE
        StatusMark.WORKING, StatusMark.READ -> null
    }
    val breathes = mark == StatusMark.WORKING && look.working == WorkingStyle.PULSE && !still
    if (breathes) Breathing(colour, size, modifier) else Square(colour, glyph, size, modifier)
}

/** The glyphs a square can carry, drawn on a 24-point grid as the homepage's icons are. */
private enum class Glyph(path: String, val stroke: Float) {
    HAND("M12 4v8M8.5 6.5v6.5M15.5 6.5v6M5.5 10v4.5a6.5 6.5 0 0 0 13 0V9.5", 2.2f),
    TICK("M5 12.5l4.5 4.5L19 7.5", 3f),
    PAUSE("M9 6v12M15 6v12", 2.6f),
    ;

    val path: Path = PathParser().parsePathString(path).toPath()
}

@Composable
private fun Square(colour: Color, glyph: Glyph?, size: Dp, modifier: Modifier) {
    Canvas(modifier.size(size)) {
        drawRoundRect(colour, cornerRadius = CornerRadius(this.size.minDimension / 4))
        if (glyph != null) {
            // Dark on a light square (amber, a light grey), light on a dark one, so a chosen colour still reads.
            val ink = if (colour.luminance() > 0.45f) Color(0xC0192029) else Color(0xE6FFFFFF)
            val box = this.size.minDimension * 11 / 16
            val scale = box / 24f
            translate((this.size.width - box) / 2, (this.size.height - box) / 2) {
                scale(scale, scale, pivot = Offset.Zero) {
                    drawPath(glyph.path, ink, style = Stroke(glyph.stroke, cap = StrokeCap.Round, join = StrokeJoin.Round))
                }
            }
        }
    }
}

/** Subtle: the square breathes, nothing spins or flashes. A small movement, so Reduce Motion leaves it running. */
@Composable
private fun Breathing(colour: Color, size: Dp, modifier: Modifier) {
    val breath = rememberInfiniteTransition("pulse").animateFloat(
        initialValue = 1f,
        targetValue = 0.72f,
        animationSpec = infiniteRepeatable(tween(1100, easing = EaseInOut), RepeatMode.Reverse),
        label = "pulse",
    )
    Square(colour, null, size, modifier.graphicsLayer { alpha = breath.value })
}

/** How many squares a glance shows (the Sessions screen's, a machine's card) before it says how many more. */
internal const val GLANCE_SQUARES = 12

private val GLANCE_ORDER = listOf(StatusMark.NEEDS_YOU, StatusMark.WORKING, StatusMark.JUST_FINISHED, StatusMark.UNREAD)

/** Marks in a glance's order: what waits on the person first, then what's working, then what's done. */
internal fun List<StatusMark>.glanceOrder(): List<StatusMark> =
    sortedBy { GLANCE_ORDER.indexOf(it).let { i -> if (i < 0) GLANCE_ORDER.size else i } }
