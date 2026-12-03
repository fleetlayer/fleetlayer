package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.HexColour
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp

/**
 * The app's colours, the iPhone's own system colours (iOS 26), light and dark: every screen draws with these, so the
 * app looks the same on Android as on the iPhone.
 */
@Immutable
data class Palette(
    val dark: Boolean,
    /** Behind an inset grouped list (systemGroupedBackground). */
    val background: Color,
    /** A list's rows (secondarySystemGroupedBackground). */
    val card: Color,
    val label: Color,
    val secondary: Color,
    val tertiary: Color,
    val separator: Color,
    /** The search box's fill (tertiarySystemFill). */
    val fillTertiary: Color,
    /** An icon square with no colour of its own (secondarySystemFill). */
    val fillSecondary: Color,
    val accent: Color,
    val orange: Color,
    val green: Color,
    val red: Color,
    val gray: Color,
    /** The floating tab bar and its selected tab's pill. */
    val bar: Color,
    val barPill: Color,
    val barEdge: Color,
    val shadow: Color,
    /** Behind a plain screen, like a conversation (systemBackground). */
    val screen: Color = if (dark) Color.Black else Color.White,
    /** An image's place before it arrives (quaternarySystemFill). */
    val fillQuaternary: Color = if (dark) Color(0x2E767680) else Color(0x14747480),
    /** The bar under a conversation (the system's bar material over the conversation). */
    val chatBar: Color = if (dark) Color(0xFF131414) else Color(0xFFF6F7F7),
    /** The message box and the button beside it, on that bar. */
    val field: Color = if (dark) Color(0xFF303131) else Color(0xFFE3E6E3),
    /** The send button while there's nothing to send. */
    val sendOff: Color = if (dark) Color(0xFF57595B) else Color(0xFFB6B8B8),
    /** The round buttons over a conversation (the system's glass, as it looks over the screen's background). */
    val glass: Color = if (dark) Color(0xFF131313) else Color(0xFFFDFDFD),
) {
    companion object {
        val light = Palette(
            dark = false,
            background = Color(0xFFF2F2F7),
            card = Color.White,
            label = Color.Black,
            secondary = Color(0x993C3C43),
            tertiary = Color(0x4D3C3C43),
            separator = Color(0xFFE8E8E8),
            fillTertiary = Color(0x1F767680),
            fillSecondary = Color(0x29787880),
            accent = Color(0xFF0088FF),
            orange = Color(0xFFFF8D28),
            green = Color(0xFF34C759),
            red = Color(0xFFFF383C),
            gray = Color(0xFF8E8E93),
            bar = Color(0xFFFBFBFF),
            barPill = Color(0xFFE9E9ED),
            barEdge = Color.White,
            shadow = Color(0x26000000),
        )
        val dark = Palette(
            dark = true,
            background = Color.Black,
            card = Color(0xFF1C1C1E),
            label = Color.White,
            secondary = Color(0x99EBEBF5),
            tertiary = Color(0x4DEBEBF5),
            separator = Color(0xFF38383B),
            fillTertiary = Color(0x3D767680),
            fillSecondary = Color(0x52787880),
            accent = Color(0xFF0091FF),
            orange = Color(0xFFFF9230),
            green = Color(0xFF30D158),
            red = Color(0xFFFF4245),
            gray = Color(0xFF8E8E93),
            bar = Color(0xFF191919),
            barPill = Color(0xFF3A3A3A),
            barEdge = Color(0x24FFFFFF),
            shadow = Color(0x66000000),
        )
    }
}

val LocalPalette = staticCompositionLocalOf { Palette.light }

/** The colours of the screen being drawn. */
val colours: Palette
    @Composable @ReadOnlyComposable get() = LocalPalette.current

fun Color(hex: HexColour): Color {
    val c = hex.rgb
    return Color(c.red.toFloat(), c.green.toFloat(), c.blue.toFloat())
}

/**
 * The iPhone's text styles at their default size, with San Francisco's own tracking (the system font is drawn on iOS;
 * Android draws its own sans-serif at the same sizes).
 */
object Type {
    private fun style(size: Float, lineHeight: Float, tracking: Float, weight: FontWeight = FontWeight.Normal) = TextStyle(
        fontFamily = FontFamily.Default,
        fontSize = size.sp,
        lineHeight = lineHeight.sp,
        letterSpacing = (tracking / size).em,
        fontWeight = weight,
        lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
    )

    // Line heights are San Francisco's own (its ascent and descent, 1.193 of its size), as the iPhone sets a line.
    val largeTitle = style(34f, 40.6f, 0.40f, FontWeight.Bold)
    val headline = style(17f, 20.3f, -0.43f, FontWeight.SemiBold)
    val body = style(17f, 20.3f, -0.43f)
    val callout = style(16f, 19.1f, -0.31f)
    val subheadline = style(15f, 17.9f, -0.23f)
    val footnote = style(13f, 15.5f, -0.08f)
    val caption = style(12f, 14.3f, 0f)
    val caption2 = style(11f, 13.1f, 0.06f)
}

fun TextStyle.weight(weight: FontWeight): TextStyle = copy(fontWeight = weight)

fun TextStyle.size(size: TextUnit): TextStyle = copy(fontSize = size)

/**
 * The app's layout rules, in one place. Every screen follows them:
 *
 * - A tab's first screen names itself with a large title at a fixed height from the top, the same on every tab, with
 *   the list close under it. Sessions has its search box at that height in place of a title.
 * - A screen pushed on top of another has a small title in its bar, never a large one.
 * - Lists are inset grouped; a row with a name and a line under it takes these spacings, fonts and insets, so rows are
 *   the same height on every tab at either interface size.
 */
object Measure {
    /** From the safe area to a tab's title or search box, and from there to the list. */
    val titleTop = 12.dp
    val titleBottom = 8.dp

    /** The screen's side margin for anything outside a list: an inset list's cards start here. */
    val side = 16.dp

    /** A list card's inset from the screen's edge, its rows' inset inside it, and its corners. */
    val cardSide = 16.dp
    val rowSide = 16.dp
    val cardCorner = 26.dp

    fun rowHeight(compact: Boolean): Dp = if (compact) 36.dp else 52.dp

    /** A row's padding above and below its content. */
    fun rowInsets(compact: Boolean): PaddingValues =
        if (compact) PaddingValues(start = 16.dp, end = 18.dp, top = 7.dp, bottom = 7.dp) else PaddingValues(start = 16.dp, end = 18.dp, top = 15.1.dp, bottom = 15.1.dp)

    /** Between a row's mark and its text, and between its two lines. */
    fun rowGap(compact: Boolean): Dp = if (compact) 10.dp else 12.dp
    fun lineGap(compact: Boolean): Dp = if (compact) 1.dp else 3.dp
    fun rowPadding(compact: Boolean): Dp = if (compact) 0.dp else 2.dp
    fun mark(compact: Boolean): Dp = if (compact) 9.dp else 10.dp
    fun name(compact: Boolean): TextStyle = if (compact) Type.callout else Type.body
    fun detail(compact: Boolean): TextStyle = if (compact) Type.footnote else Type.subheadline
}
