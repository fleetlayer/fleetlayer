package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.resources.Res
import ai.fleetlayer.mobile.resources.inter_400
import ai.fleetlayer.mobile.resources.inter_500
import ai.fleetlayer.mobile.resources.inter_600
import ai.fleetlayer.mobile.resources.inter_700
import ai.fleetlayer.mobile.resources.space_grotesk_500
import ai.fleetlayer.mobile.resources.space_grotesk_600
import ai.fleetlayer.mobile.core.HexColour
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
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
import org.jetbrains.compose.resources.Font

/**
 * The app's colours, light and dark: the homepage's (web/common.css), so the app and fleetlayer.ai are one product
 * (sc-11571). Cobalt is the one accent, for what can be tapped and what's working; amber only where something waits on
 * the person; red for failures. Every screen draws with these, so the app looks the same on Android as on the iPhone.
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
    /** Behind a plain screen, like a conversation. */
    val screen: Color = if (dark) Color(0xFF0A0D13) else Color(0xFFF8FAFD),
    /** An image's place before it arrives (quaternarySystemFill). */
    val fillQuaternary: Color = if (dark) Color(0x2E767680) else Color(0x14747480),
    /** The bar under a conversation. */
    val chatBar: Color = if (dark) Color(0xFF11151B) else Color(0xFFF0F3F6),
    /** The message box and the button beside it, on that bar. */
    val field: Color = if (dark) Color(0xFF1E232B) else Color(0xFFFFFFFF),
    /** The send button while there's nothing to send. */
    val sendOff: Color = if (dark) Color(0xFF2D333D) else Color(0xFFD9DFE6),
    /** The round buttons over a conversation (the system's glass, as it looks over the screen's background). */
    val glass: Color = if (dark) Color(0xFF13171E) else Color(0xFFFFFFFF),
    /**
     * The accent as a fill under white words or icons (a primary button, the send arrow, a ticked box): in dark, the
     * deeper blue, since text on our blue is always white (fleetlayer.ai's --color-accent-fill). The accent itself
     * stays for links and text.
     */
    val accentFill: Color = if (dark) Color(0xFF1C7DEE) else Color(0xFF006CE2),
    /** A pale wash of the accent: a selected tab's pill, a picked choice. */
    val accentWash: Color = if (dark) Color(0xFF132643) else Color(0xFFE0EEFF),
    /** Amber words (amber itself is for marks and bars), and amber's wash behind them. */
    val warnInk: Color = if (dark) Color(0xFFF0BA59) else Color(0xFF945A00),
    val warnWash: Color = if (dark) Color(0xFF2F210C) else Color(0xFFFFF2D2),
    val okWash: Color = if (dark) Color(0xFF15291A) else Color(0xFFDCF7E1),
    /** A diff's added and removed lines: words dark enough to read on their own pale tint in light mode. */
    val okInk: Color = if (dark) Color(0xFF7FD69A) else Color(0xFF1D6B39),
    val badInk: Color = if (dark) Color(0xFFFF8E85) else Color(0xFFA62520),
    /** A paused agent's square. */
    val idle: Color = if (dark) Color(0xFF2D333D) else Color(0xFFD9DFE6),
    /** Behind code and commands. */
    val code: Color = if (dark) Color(0xFF191D25) else Color(0xFFEFF2F6),
) {
    companion object {
        val light = Palette(
            dark = false,
            background = Color(0xFFF8FAFD),
            card = Color.White,
            label = Color(0xFF192029),
            secondary = Color(0xFF636972),
            tertiary = Color(0xFF9A9FA6),
            separator = Color(0xFFDEE2E7),
            fillTertiary = Color(0xFFF0F3F6),
            fillSecondary = Color(0xFFE6EAEF),
            accent = Color(0xFF006CE2),
            orange = Color(0xFFE19B1B),
            green = Color(0xFF399D57),
            red = Color(0xFFD73431),
            gray = Color(0xFF9A9FA6),
            bar = Color(0xFFFAFCFE),
            barPill = Color(0xFFE0EEFF),
            barEdge = Color(0xFFDEE2E7),
            shadow = Color(0x14192029),
        )
        val dark = Palette(
            dark = true,
            background = Color(0xFF0A0D13),
            card = Color(0xFF13171E),
            label = Color(0xFFEBEFF4),
            secondary = Color(0xFF999FA7),
            tertiary = Color(0xFF646971),
            separator = Color(0xFF252931),
            fillTertiary = Color(0xFF1B2029),
            fillSecondary = Color(0xFF2D333D),
            accent = Color(0xFF4998FE),
            orange = Color(0xFFEFA831),
            green = Color(0xFF54B66E),
            red = Color(0xFFF05653),
            gray = Color(0xFF646971),
            bar = Color(0xFF171B22),
            barPill = Color(0xFF132643),
            barEdge = Color(0xFF252931),
            shadow = Color(0x66000000),
        )
    }
}

val LocalPalette = staticCompositionLocalOf { Palette.light }

/**
 * A text selection's colours: the accent's handles over a wash of it, strong enough to see in dark (sc-12262: Compose's
 * own pale blue all but vanished on the dark screen, so a long press felt like it selected nothing). Provided wherever
 * the palette is.
 */
val Palette.selection: TextSelectionColors
    get() = if (dark) DARK_SELECTION else LIGHT_SELECTION

private val LIGHT_SELECTION = TextSelectionColors(handleColor = Palette.light.accent, backgroundColor = Palette.light.accent.copy(alpha = 0.3f))
private val DARK_SELECTION = TextSelectionColors(handleColor = Palette.dark.accent, backgroundColor = Palette.dark.accent.copy(alpha = 0.55f))

/** A selection in the person's own blue bubble: white over the blue, which an accent wash wouldn't show on. */
val OnAccentSelection = TextSelectionColors(handleColor = Color.White, backgroundColor = Color.White.copy(alpha = 0.38f))

/** The colours of the screen being drawn. */
val colours: Palette
    @Composable @ReadOnlyComposable get() = LocalPalette.current

fun Color(hex: HexColour): Color {
    val c = hex.rgb
    return Color(c.red.toFloat(), c.green.toFloat(), c.blue.toFloat())
}

/**
 * The app's faces (sc-11571): Inter for text, Space Grotesk for titles and big numbers, the system's monospaced face for
 * code. [LoadFaces] sets them as the app starts; until then (a moment, on the iPhone) the system's face stands in.
 */
object Faces {
    var text: FontFamily by mutableStateOf(FontFamily.Default)
        internal set
    var display: FontFamily by mutableStateOf(FontFamily.Default)
        internal set
}

/** Loads [Faces] from the app's fonts, once, at the root of the app. */
@Composable
fun LoadFaces() {
    val text = FontFamily(
        Font(Res.font.inter_400, FontWeight.Normal),
        Font(Res.font.inter_500, FontWeight.Medium),
        Font(Res.font.inter_600, FontWeight.SemiBold),
        Font(Res.font.inter_700, FontWeight.Bold),
    )
    val display = FontFamily(
        Font(Res.font.space_grotesk_500, FontWeight.Medium),
        Font(Res.font.space_grotesk_600, FontWeight.SemiBold),
    )
    SideEffect {
        Faces.text = text
        Faces.display = display
    }
}

/**
 * The text styles, at the iPhone's text sizes and line heights, set in Inter (a little tighter as it grows, as its
 * designers ask) with titles in Space Grotesk, as on fleetlayer.ai.
 */
object Type {
    private fun style(size: Float, lineHeight: Float, tracking: Float, weight: FontWeight = FontWeight.Normal, display: Boolean = false) = TextStyle(
        fontFamily = if (display) Faces.display else Faces.text,
        fontSize = size.sp,
        lineHeight = lineHeight.sp,
        letterSpacing = tracking.em,
        fontWeight = weight,
        lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
    )

    val largeTitle get() = style(32f, 36f, -0.03f, FontWeight.SemiBold, display = true)

    /** A big number, as Usage's share left. */
    val bigNumber get() = style(64f, 64f, -0.04f, FontWeight.SemiBold, display = true)
    val title get() = style(22f, 26f, -0.02f, FontWeight.SemiBold, display = true)

    /** A count at a glance, as the Sessions screen's three. */
    val count get() = style(26f, 28f, -0.02f, FontWeight.SemiBold, display = true)

    /** A machine's name on its card. */
    val machine get() = style(20f, 24f, -0.015f, FontWeight.SemiBold, display = true)

    /** A group's heading over its rows. */
    val group get() = style(14f, 18f, 0.005f, FontWeight.SemiBold, display = true)
    val headline get() = style(17f, 22f, -0.012f, FontWeight.SemiBold)
    val body get() = style(17f, 22f, -0.012f)
    val callout get() = style(16f, 21f, -0.011f)
    val subheadline get() = style(15f, 19f, -0.009f)
    val footnote get() = style(13f, 17f, -0.004f)
    val caption get() = style(12f, 15f, 0f)
    val caption2 get() = style(11f, 13.5f, 0.005f)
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
    val cardCorner = 16.dp

    fun rowHeight(compact: Boolean): Dp = if (compact) 36.dp else 52.dp

    /** A row's padding above and below its content. */
    fun rowInsets(compact: Boolean): PaddingValues =
        if (compact) PaddingValues(start = 16.dp, end = 18.dp, top = 7.dp, bottom = 7.dp) else PaddingValues(start = 16.dp, end = 18.dp, top = 15.1.dp, bottom = 15.1.dp)

    /** Between a row's mark and its text, and between its two lines. */
    fun rowGap(compact: Boolean): Dp = if (compact) 10.dp else 12.dp
    fun lineGap(compact: Boolean): Dp = if (compact) 1.dp else 3.dp
    fun rowPadding(compact: Boolean): Dp = if (compact) 0.dp else 2.dp
    fun mark(compact: Boolean): Dp = if (compact) 14.dp else 16.dp
    fun name(compact: Boolean): TextStyle = if (compact) Type.callout else Type.body
    fun detail(compact: Boolean): TextStyle = if (compact) Type.footnote else Type.subheadline
}
