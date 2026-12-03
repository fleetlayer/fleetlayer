package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.resources.Res
import ai.fleetlayer.mobile.resources.phosphor_fill
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import org.jetbrains.compose.resources.ExperimentalResourceApi
import org.jetbrains.compose.resources.Font

/**
 * The icons a session or a group can have, by name: Phosphor's filled set, carried as one font. The names are the
 * set's own, so every client that carries the set draws the same icon for a name.
 */
object IconSet {
    data class Icon(
        /** The icon's name (`rocket`, `git-branch`). */
        val n: String,
        /** Where it is in the font. */
        val c: Int,
        /** Other words it's found by. */
        val t: String,
    ) {
        val glyph: String get() = codePointString(c)
    }

    /** Every icon, once the list has been read ([load]); empty before. */
    var all: List<Icon> by mutableStateOf(emptyList())
        private set
    private var byName: Map<String, Icon> = emptyMap()

    fun icon(name: String): Icon? = byName[name]

    /** Reads the list of icons from the app's resources. */
    @OptIn(ExperimentalResourceApi::class)
    suspend fun load() {
        if (all.isNotEmpty()) return
        val text = runCatching { Res.readBytes("files/phosphor_fill.json").decodeToString() }.getOrNull() ?: return
        take(text)
    }

    /** The list as the app carries it: `[{"n": name, "c": code point, "t": other words}]`. */
    fun take(text: String) {
        val list = (runCatching { Json.parseToJsonElement(text) }.getOrNull() as? JsonArray ?: return).mapNotNull { element ->
            val o = element as? JsonObject ?: return@mapNotNull null
            val n = (o["n"] as? JsonPrimitive)?.contentOrNull ?: return@mapNotNull null
            val c = (o["c"] as? JsonPrimitive)?.intOrNull ?: return@mapNotNull null
            Icon(n, c, (o["t"] as? JsonPrimitive)?.contentOrNull ?: "")
        }
        byName = list.associateBy { it.n }
        all = list
    }

    /** The ones offered before anything is searched for. */
    val commonNames = listOf(
        "terminal", "code", "robot", "rocket", "bug", "gear", "wrench", "hammer", "database", "cloud", "globe", "lock",
        "key", "shield-check", "lightning", "fire", "star", "heart", "flag", "bookmark-simple", "folder", "file-text",
        "book-open", "pencil-simple", "chat-circle", "envelope", "bell", "calendar", "clock", "chart-line", "chart-bar",
        "currency-dollar", "credit-card", "shopping-cart", "package", "truck", "house", "buildings", "user", "users",
        "brain", "lightbulb", "magnifying-glass", "eye", "camera", "image", "music-note", "play", "game-controller",
        "device-mobile", "desktop", "laptop", "cpu", "hard-drives", "git-branch", "test-tube", "flask", "leaf", "sun",
        "moon", "coffee", "paint-brush", "palette", "puzzle-piece", "target", "trophy",
    )

    val common: List<Icon> get() = commonNames.mapNotNull { byName[it] }

    /** Icons whose name or other words hold every word typed, names that start with it first. */
    fun search(typed: String, limit: Int = 84): List<Icon> {
        val words = typed.lowercase().split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() }
        if (words.isEmpty()) return common
        val found = all.filter { icon -> words.all { icon.n.contains(it) || icon.t.contains(it) } }
        val first = words[0]
        return found.sortedWith(
            compareBy<Icon>({ !it.n.startsWith(first) }, { !it.n.contains(first) }, { it.n }),
        ).take(limit)
    }
}

private fun codePointString(c: Int): String = if (c < 0x10000) {
    c.toChar().toString()
} else {
    val v = c - 0x10000
    charArrayOf((0xD800 + (v shr 10)).toChar(), (0xDC00 + (v and 0x3FF)).toChar()).concatToString()
}

/** The icon font, once loaded. */
@Composable
fun phosphor(): FontFamily = FontFamily(Font(Res.font.phosphor_fill))

/** A session's or a group's icon: a rounded square of its colour holding an icon from the set, or one or two characters. */
@Composable
fun IconSquare(icon: SessionIcon, size: Dp = 26.dp, modifier: Modifier = Modifier) {
    val fill = icon.colour?.let { Color(it) }
    val ink = icon.colour?.rgb?.let { c ->
        // Dark on a light square, light on a dark one.
        if (0.299 * c.red + 0.587 * c.green + 0.114 * c.blue > 0.6) Color.Black.copy(alpha = 0.85f) else Color.White
    } ?: colours.label
    val density = LocalDensity.current
    Box(
        modifier.size(size).background(fill ?: colours.fillSecondary, RoundedCornerShape(size * 0.26f)),
        contentAlignment = Alignment.Center,
    ) {
        val known = icon.icon?.let { IconSet.icon(it) }
        if (known != null) {
            BasicText(
                known.glyph,
                style = TextStyle(fontFamily = phosphor(), fontSize = with(density) { (size * 0.62f).toSp() }, color = ink, textAlign = TextAlign.Center),
            )
        } else {
            // A name this version doesn't carry shows its first letter.
            val text = icon.text ?: icon.icon?.take(1)?.uppercase() ?: ""
            BasicText(
                text,
                maxLines = 1,
                modifier = Modifier.padding(size * 0.08f),
                style = TextStyle(
                    fontSize = with(density) { (size * 0.56f).toSp() },
                    fontWeight = FontWeight.SemiBold,
                    color = ink,
                    textAlign = TextAlign.Center,
                ),
            )
        }
    }
}

/**
 * An icon, whichever kind it is, in a rounded square. Pictures saved on the phone come with Settings (part 3 of the
 * port); until then one draws as an empty square.
 */
@Composable
fun IconView(choice: IconChoice, size: Dp = 26.dp, modifier: Modifier = Modifier) {
    IconSquare(choice.icon ?: SessionIcon(text = ""), size, modifier)
}
