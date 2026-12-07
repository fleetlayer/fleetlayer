package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp

/**
 * What a message on screen is: the same four kinds as the web pages' notices (sc-10610, `fleetlayer_web::Kind`), in
 * the same colours (`web/fleetlayer.css`: `--color-ok`, `--color-accent`, `--color-warn-ink`, `--color-bad`, each on its
 * `-soft`), so a success never looks like a hint and an error never like a disabled control.
 */
enum class NoticeKind(private val light: Pair<Long, Long>, private val dark: Pair<Long, Long>, internal val symbol: ImageVector, internal val said: String) {
    SUCCESS(0xFF2E9052 to 0xFFE4F8E8, 0xFF65C281 to 0xFF142A1A, Symbols.checkmarkCircle, "Done"),
    INFO(0xFF0061D8 to 0xFFE3F0FF, 0xFF61A6FF to 0xFF192941, Symbols.infoCircle, "Note"),
    WARNING(0xFF8F520D to 0xFFFEF2D9, 0xFFF0C374 to 0xFF32230E, Symbols.exclamationTriangle, "Warning"),
    ERROR(0xFFC52C2A to 0xFFFFEEEC, 0xFFF2716A to 0xFF3B1C1A, Symbols.exclamationTriangle, "Error"),
    ;

    /** The kind's own colour, for its icon. */
    val ink: Color @Composable get() = Color((if (colours.dark) dark else light).first)

    /** The kind's tint, behind it. */
    val soft: Color @Composable get() = Color((if (colours.dark) dark else light).second)
}

/**
 * One plain sentence of a given kind, with the kind's icon (a spinner while `busy`) on its tint: an error says what
 * didn't happen and what to do. VoiceOver reads its kind first.
 */
@Composable
fun Notice(kind: NoticeKind, text: String, modifier: Modifier = Modifier, busy: Boolean = false) {
    Row(
        modifier
            .fillMaxWidth()
            .background(kind.soft, RoundedCornerShape(14.dp))
            .padding(horizontal = 14.dp, vertical = 12.dp)
            .semantics(mergeDescendants = true) { stateDescription = kind.said },
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) {
            if (busy) Spinner(size = 16.dp, colour = kind.ink) else Symbol(kind.symbol, kind.ink, 20.dp)
        }
        Txt(text, Type.subheadline, colours.label, Modifier.weight(1f).padding(top = 1.dp))
    }
}
