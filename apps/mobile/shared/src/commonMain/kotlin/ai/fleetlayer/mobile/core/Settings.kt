package ai.fleetlayer.mobile.core

import kotlin.math.min
import kotlin.math.pow
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * How the person likes their sessions shown. Saved on the phone; every field has a default, so settings saved by an
 * older version still load.
 */
@Serializable(with = ViewSettings.Serializer::class)
data class ViewSettings(
    val grouping: Grouping = Grouping.MACHINE,
    val order: SessionOrder = SessionOrder.MANAGER,
    /** Sessions waiting on the person (a prompt) come first, whatever the order: one updated longer ago isn't buried. */
    val needsYouFirst: Boolean = true,
    /** How long a session that just finished stands out, in seconds; null: it goes straight to unread. */
    val justFinished: Double? = 60.0,
    /** How a working session's mark is drawn. */
    val working: WorkingStyle = WorkingStyle.PULSE,
    /** The colours the person changed; the rest are the defaults. */
    val colours: MarkColours = MarkColours(),
    /** How much room each session's row takes. */
    val size: RowSize = RowSize.REGULAR,
    /** Light, dark, or whatever the phone is set to. */
    val theme: Theme = Theme.SYSTEM,
    /** Icons are drawn. Off, every icon stays as it was set and none is shown. */
    val showIcons: Boolean = true,
    /** Each row names its session's machine, where the list isn't grouped by machine already (sc-12468). */
    val showMachine: Boolean = false,
    /** Icons given by a session's name, the first that matches. Kept on this phone. */
    val iconRules: List<IconRule> = emptyList(),
    /** Sessions (by address) whose icon is one of the saved pictures. Kept on this phone, as the pictures are. */
    val imageIcons: Map<String, String> = emptyMap(),
    /** The saved pictures, by file name, in the order they were added. */
    val pictures: List<String> = emptyList(),
    /** Whether a run of tool calls starts open, one call a line. */
    val expandTools: Boolean = false,
    /**
     * Nothing moves: no pulse, no sheen, no sliding rows or screens. Apart from the system's Reduce Motion, which only
     * swaps large movement for a fade.
     */
    val still: Boolean = false,
    /** The groups folded shut, each as `<grouping>:<its heading>`. */
    val collapsed: Set<String> = emptySet(),
    /** A line over a conversation saying what the app holds of it, for finding out why something looks wrong. */
    val debug: Boolean = false,
) {
    /** The colour a mark is drawn in: the person's, or the default for this appearance. */
    fun colour(of: StatusMark, dark: Boolean): HexColour {
        val chosen = when (of) {
            StatusMark.NEEDS_YOU -> colours.needsYou
            StatusMark.WORKING -> colours.working(working)
            StatusMark.JUST_FINISHED -> colours.justFinished
            StatusMark.UNREAD -> colours.unread
            StatusMark.READ -> colours.read
            StatusMark.MUTED_IDLE, StatusMark.STOPPED, StatusMark.OUT_OF_USAGE -> colours.mutedIdle
        }
        return chosen ?: MarkColours.standard(of, working, dark)
    }

    fun toJson(): JsonElement = JsonObject(
        mapOf(
            "grouping" to JsonPrimitive(grouping.raw),
            "order" to JsonPrimitive(order.raw),
            "needsYouFirst" to JsonPrimitive(needsYouFirst),
            "working" to JsonPrimitive(working.raw),
            "colours" to colours.toJson(),
            "expandTools" to JsonPrimitive(expandTools),
            "still" to JsonPrimitive(still),
            "collapsed" to JsonArray(collapsed.sortedWith(::compareCodePoints).map(::JsonPrimitive)),
            "debug" to JsonPrimitive(debug),
            "size" to JsonPrimitive(size.raw),
            "theme" to JsonPrimitive(theme.raw),
            "showIcons" to JsonPrimitive(showIcons),
            "showMachine" to JsonPrimitive(showMachine),
            "iconRules" to JsonArray(iconRules.map { it.toJson() }),
            "imageIcons" to JsonObject(imageIcons.mapValues { JsonPrimitive(it.value) }),
            "pictures" to JsonArray(pictures.map(::JsonPrimitive)),
            // Written even when null: a missing key means the default, a minute.
            "justFinished" to (justFinished?.let(::JsonPrimitive) ?: JsonNull),
        ),
    )

    companion object {
        /** A value this version doesn't know (a grouping a newer one added) falls back to the default. */
        fun fromJson(json: JsonElement): ViewSettings {
            val c = json.asObject()
            fun <V> read(key: String, fallback: V, read: (JsonElement) -> V): V = lenient { c.optional(key, read) } ?: fallback
            return ViewSettings(
                grouping = read("grouping", Grouping.MACHINE) { Grouping.fromJson(it) },
                order = read("order", SessionOrder.MANAGER) { SessionOrder.fromJson(it) },
                needsYouFirst = read("needsYouFirst", true) { it.asBoolean() },
                justFinished = if (c.containsKey("justFinished")) lenient { c.optional("justFinished") { it.asDouble() } } else 60.0,
                working = read("working", WorkingStyle.PULSE) { WorkingStyle.fromJson(it) },
                colours = read("colours", MarkColours()) { MarkColours.fromJson(it) },
                expandTools = read("expandTools", false) { it.asBoolean() },
                still = read("still", false) { it.asBoolean() },
                collapsed = read("collapsed", emptySet()) { list -> list.asList { it.asString() }.toSet() },
                debug = read("debug", false) { it.asBoolean() },
                size = read("size", RowSize.REGULAR) { RowSize.fromJson(it) },
                theme = read("theme", Theme.SYSTEM) { Theme.fromJson(it) },
                showIcons = read("showIcons", true) { it.asBoolean() },
                showMachine = read("showMachine", false) { it.asBoolean() },
                iconRules = read("iconRules", emptyList()) { list -> list.asList { IconRule.fromJson(it) } },
                imageIcons = read("imageIcons", emptyMap()) { map -> map.asMap { it.asString() } },
                pictures = read("pictures", emptyList()) { list -> list.asList { it.asString() } },
            )
        }
    }

    object Serializer : JsonShapeSerializer<ViewSettings>("ai.fleetlayer.mobile.core.ViewSettings", { ViewSettings.fromJson(it) }, { it.toJson() })
}

/**
 * What an icon is: one every client can draw (a letter, an emoji, an icon from the set), or one of the pictures saved
 * on this phone.
 */
@Serializable(with = IconChoice.Serializer::class)
data class IconChoice(val icon: SessionIcon? = null, val image: String? = null) {
    fun toJson(): JsonElement = jsonObjectOf("icon" to icon?.toJson(), "image" to image.json)

    companion object {
        fun fromJson(json: JsonElement): IconChoice {
            val o = json.asObject()
            return IconChoice(icon = o.optional("icon") { SessionIcon.fromJson(it) }, image = o.optional("image") { it.asString() })
        }
    }

    object Serializer : JsonShapeSerializer<IconChoice>("ai.fleetlayer.mobile.core.IconChoice", { IconChoice.fromJson(it) }, { it.toJson() })
}

/** An icon for every session whose name starts with, or holds, a text (whatever its case). */
@Serializable(with = IconRule.Serializer::class)
data class IconRule(val id: String, val match: Match, val text: String, val icon: IconChoice) {
    enum class Match(val raw: String) {
        STARTS_WITH("startsWith"), CONTAINS("contains");

        companion object {
            fun fromJson(json: JsonElement): Match = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a match: $raw") }
        }
    }

    /** Whatever the case or accents. */
    fun matches(name: String): Boolean {
        if (text.isEmpty()) return false
        val term = fold(text).text
        val folded = fold(name)
        return when (match) {
            Match.STARTS_WITH -> term.isNotEmpty() && folded.text.startsWith(term)
            Match.CONTAINS -> folded.find(term) != null
        }
    }

    fun toJson(): JsonElement = jsonObjectOf("id" to id.json, "match" to JsonPrimitive(match.raw), "text" to text.json, "icon" to icon.toJson())

    companion object {
        fun fromJson(json: JsonElement): IconRule {
            val o = json.asObject()
            return IconRule(
                id = o.required("id") { it.asString() },
                match = o.required("match") { Match.fromJson(it) },
                text = o.required("text") { it.asString() },
                icon = o.required("icon") { IconChoice.fromJson(it) },
            )
        }
    }

    object Serializer : JsonShapeSerializer<IconRule>("ai.fleetlayer.mobile.core.IconRule", { IconRule.fromJson(it) }, { it.toJson() })
}

/** The rule that gives a session of this name its icon: the first in the list that matches. */
fun iconRule(name: String, rules: List<IconRule>): IconRule? = rules.firstOrNull { it.matches(name) }

/** How much room each session's row takes: compact fits about a third more on a screen. */
enum class RowSize(val raw: String) {
    REGULAR("regular"), COMPACT("compact");

    companion object {
        fun fromJson(json: JsonElement): RowSize = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a size: $raw") }
    }
}

enum class Theme(val raw: String) {
    SYSTEM("system"), LIGHT("light"), DARK("dark");

    companion object {
        fun fromJson(json: JsonElement): Theme = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a theme: $raw") }
    }
}

/** How a working session's mark is drawn. Never a spinner: that means loading or reconnecting, not an agent at work. */
enum class WorkingStyle(val raw: String) {
    DOT("dot"), PULSE("pulse");

    companion object {
        fun fromJson(json: JsonElement): WorkingStyle =
            json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a working style: $raw") }
    }
}

/**
 * The colours of the status marks. Each is null until the person changes it, so the defaults can differ between the
 * light and the dark appearance. The working mark keeps a colour for each way it's drawn: changing from the pulse to
 * the dot and back brings the pulse's colour back.
 */
@Serializable(with = MarkColours.Serializer::class)
data class MarkColours(
    val needsYou: HexColour? = null,
    val workingDot: HexColour? = null,
    val workingPulse: HexColour? = null,
    val justFinished: HexColour? = null,
    val unread: HexColour? = null,
    val read: HexColour? = null,
    val mutedIdle: HexColour? = null,
) {
    /** The person's colour for the working mark drawn this way, when they chose one. */
    fun working(style: WorkingStyle): HexColour? = when (style) {
        WorkingStyle.DOT -> workingDot
        WorkingStyle.PULSE -> workingPulse
    }

    /** The colours with the working mark drawn this way in `colour` (null: the default). */
    fun withWorking(style: WorkingStyle, colour: HexColour?): MarkColours = when (style) {
        WorkingStyle.DOT -> copy(workingDot = colour)
        WorkingStyle.PULSE -> copy(workingPulse = colour)
    }

    fun toJson(): JsonElement = jsonObjectOf(
        "needsYou" to needsYou?.toJson(), "workingDot" to workingDot?.toJson(), "workingPulse" to workingPulse?.toJson(),
        "justFinished" to justFinished?.toJson(), "unread" to unread?.toJson(), "read" to read?.toJson(),
        "mutedIdle" to mutedIdle?.toJson(),
    )

    companion object {
        /** One colour that doesn't read ends that colour's choice, not the others'. */
        fun fromJson(json: JsonElement): MarkColours {
            val c = json.asObject()
            fun read(key: String): HexColour? = lenient { c.optional(key) { HexColour.fromJson(it) } }
            return MarkColours(
                needsYou = read("needsYou"),
                workingDot = read("workingDot"),
                workingPulse = read("workingPulse"),
                justFinished = read("justFinished"),
                unread = read("unread"),
                read = read("read"),
                mutedIdle = read("mutedIdle"),
            )
        }

        /**
         * The default for a mark, the homepage's state colours (sc-11571): cobalt working (as a square or a pulse),
         * amber waiting on the person, green done, grey read or paused.
         */
        fun standard(mark: StatusMark, working: WorkingStyle, dark: Boolean): HexColour {
            val hex = when (mark) {
                StatusMark.NEEDS_YOU -> if (dark) "#efa831" else "#e19b1b"
                StatusMark.WORKING -> if (dark) "#4998fe" else "#006ce2"
                StatusMark.JUST_FINISHED, StatusMark.UNREAD -> if (dark) "#54b66e" else "#399d57"
                StatusMark.READ, StatusMark.MUTED_IDLE, StatusMark.STOPPED, StatusMark.OUT_OF_USAGE -> if (dark) "#2d333d" else "#d9dfe6"
            }
            return HexColour.parse(hex)!!
        }

        /** The colours a picker offers in its grid, before a custom one. */
        val palette: List<HexColour> = listOf(
            "#ffffff", "#9ca0b0", "#f0545c", "#fab387", "#f9e2af", "#a6e3a1",
            "#94e2d5", "#89b4fa", "#a78bfa", "#f5c2e7", "#6c7086", "#1c1c1e",
        ).mapNotNull(HexColour::parse)

        /** The colours an icon's square is offered in: the light ones, then a strong and a dark shade of each. */
        val iconPalette: List<HexColour> = listOf(
            "#ffffff", "#9ca0b0", "#f0545c", "#fab387", "#f9e2af", "#a6e3a1",
            "#94e2d5", "#89b4fa", "#a78bfa", "#f5c2e7", "#6c7086", "#1c1c1e",
            "#dc2626", "#ea580c", "#d97706", "#16a34a", "#0d9488", "#2563eb",
            "#7c3aed", "#db2777", "#475569", "#7f1d1d", "#7c2d12", "#713f12",
            "#14532d", "#134e4a", "#1e3a8a", "#4c1d95", "#831843", "#1e293b",
        ).mapNotNull(HexColour::parse)
    }

    object Serializer : JsonShapeSerializer<MarkColours>("ai.fleetlayer.mobile.core.MarkColours", { MarkColours.fromJson(it) }, { it.toJson() })
}

/**
 * How long to wait before trying again: 1 second, doubling to 30, each wait shortened by up to a quarter so a fleet's
 * phones don't all come back at once.
 */
class Backoff {
    var failures: Int = 0
        private set

    /** The wait after one more failure. `jitter` is a number from 0 to 1 (random in the app, fixed in a test). */
    fun next(jitter: Double): Duration {
        val full = min(30.0, 2.0.pow(min(failures, 5).toDouble()))
        failures += 1
        return (full * (1 - 0.25 * min(1.0, maxOf(0.0, jitter)))).seconds
    }

    fun succeeded() {
        failures = 0
    }

    override fun equals(other: Any?): Boolean = other is Backoff && other.failures == failures

    override fun hashCode(): Int = failures
}
