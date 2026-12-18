package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.LinePart
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle

/**
 * A control plane's sentence, styled the way every Fleetlayer app shows one (DESIGN.md): names in the text's font,
 * computers in the secondary colour, code in mono. The plain line when there are no parts (an older control plane).
 */
fun lineString(parts: List<LinePart>?, line: String, secondary: Color): AnnotatedString {
    if (parts.isNullOrEmpty()) return AnnotatedString(typeset(line))
    return buildAnnotatedString {
        var before: Char? = null
        for (part in parts) {
            // Each part is typeset after what's drawn before it; code is drawn as written.
            when (part.kind) {
                LinePart.Kind.TEXT, LinePart.Kind.NAME -> append(typeset(part.text, before))
                LinePart.Kind.MACHINE -> withStyle(SpanStyle(color = secondary)) { append(typeset(part.text, before)) }
                LinePart.Kind.CODE -> withStyle(SpanStyle(fontFamily = monospaced)) { append(part.text) }
            }
            before = part.text.lastOrNull() ?: before
        }
    }
}

/** [lineString] as text in one of the app's styles, cut short at a word like [Txt]. */
@Composable
fun LineText(
    parts: List<LinePart>?,
    line: String,
    style: TextStyle = Type.body,
    color: Color = colours.label,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
) {
    val text = lineString(parts, line, colours.secondary)
    val styled = style.copy(color = color)
    if (maxLines == Int.MAX_VALUE) BasicText(text, modifier = modifier, style = styled) else WordText(text, styled, maxLines, modifier)
}
