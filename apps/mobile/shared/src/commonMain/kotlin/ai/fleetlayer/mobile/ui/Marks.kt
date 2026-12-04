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
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * A session's status mark: a square for "needs you", a slow pulse or a dot for working (never a spinner: that means
 * loading), a ring for read, a dot otherwise.
 */
@Composable
fun MarkView(mark: StatusMark, size: Dp = 10.dp, modifier: Modifier = Modifier) {
    val model = LocalModel.current
    // The pictures of the app (`-frozen`) catch every dot at the same point.
    MarkView(mark, model.settings, still = model.settings.still || model.frozen, size, modifier)
}

/** A mark drawn as `look` has it, with no app around it (the share sheet). */
@Composable
fun MarkView(mark: StatusMark, look: ViewSettings, still: Boolean, size: Dp = 10.dp, modifier: Modifier = Modifier) {
    val colour = Color(look.colour(mark, dark = colours.dark))
    when (mark) {
        StatusMark.NEEDS_YOU, StatusMark.STOPPED -> Canvas(modifier.size(size)) {
            drawRoundRect(colour, cornerRadius = CornerRadius(3.dp.toPx()))
        }
        StatusMark.WORKING -> when (look.working) {
            WorkingStyle.DOT -> Dot(colour, size, modifier)
            WorkingStyle.PULSE -> if (still) Dot(colour, size, modifier) else Pulse(colour, size, modifier)
        }
        // Nothing new here: a ring, so the filled dots are the ones that draw the eye.
        StatusMark.READ -> Canvas(modifier.size(size)) {
            val line = 1.5.dp.toPx()
            drawCircle(colour, radius = (this.size.minDimension - line) / 2, style = Stroke(line))
        }
        else -> Dot(colour, size, modifier)
    }
}

@Composable
private fun Dot(colour: Color, size: Dp, modifier: Modifier) {
    Canvas(modifier.size(size)) { drawCircle(colour) }
}

/** Subtle: the dot breathes, nothing spins or flashes. A small movement, so Reduce Motion leaves it running. */
@Composable
private fun Pulse(colour: Color, size: Dp, modifier: Modifier) {
    val breath = rememberInfiniteTransition("pulse").animateFloat(
        initialValue = 1f,
        targetValue = 0.72f,
        animationSpec = infiniteRepeatable(tween(1100, easing = EaseInOut), RepeatMode.Reverse),
        label = "pulse",
    )
    Canvas(modifier.size(size).graphicsLayer { alpha = breath.value }) { drawCircle(colour) }
}
