package ai.fleetlayer.mobile.core

import kotlin.time.Duration.Companion.minutes
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement

/**
 * A message the person sent from this phone, kept on screen from the moment they sent it until the session's own
 * timeline shows it: the bubble never waits for the server and never jumps when the server's copy arrives.
 */
@Serializable(with = SentMessage.Serializer::class)
data class SentMessage(
    /** The outbox message's ID. */
    val id: String,
    /** The session's address, as in the outbox. */
    val to: String,
    val text: String,
    /** The newest item the timeline held when it was written: its own copy can only come after that. */
    val after: ItemID?,
    val at: Instant,
    /** Its pictures, as the outbox names them. */
    val images: List<String>? = null,
    /** Its files, as the outbox holds them (their bytes go from the phone once it's delivered). */
    val files: List<OutboxFile>? = null,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "id" to id.json, "to" to to.json, "text" to text.json, "after" to after?.toJson(), "at" to at.toSavedJson(),
        "images" to images.json, "files" to files?.let { list -> JsonArray(list.map { it.toJson() }) },
    )

    companion object {
        fun fromJson(json: JsonElement): SentMessage {
            val o = json.asObject()
            return SentMessage(
                id = o.required("id") { it.asString() },
                to = o.required("to") { it.asString() },
                text = o.required("text") { it.asString() },
                after = o.optional("after") { ItemID.fromJson(it) },
                at = o.required("at") { it.asSavedTime() },
                images = o.optional("images") { list -> list.asList { it.asString() } },
                files = o.optional("files") { list -> list.asList { OutboxFile.fromJson(it) } },
            )
        }
    }

    object Serializer : JsonShapeSerializer<SentMessage>("ai.fleetlayer.mobile.core.SentMessage", { SentMessage.fromJson(it) }, { it.toJson() })
}

private val SPOKEN_PREFIXES = listOf("From the phone: ", "From the Work tab: ", "From the dashboard: ", "From a page: ")

/**
 * What a person's message says, without the note of where it was said that older control planes put in front
 * (`From the phone: …`).
 */
fun spoken(text: String): String {
    var out = text
    for (prefix in SPOKEN_PREFIXES) {
        if (out.startsWithCharacters(prefix)) {
            out = out.substring(prefix.length)
            break
        }
    }
    // The line a node types after the words of a message that came with pictures (`Picture:[Image #12]`; older nodes
    // typed `Picture (kept for 30 days):[Image #12]`): the pictures themselves are shown, not this.
    if (out.endsWith("]") || out.endsWith(":")) {
        picturesLine(out)?.let { out = out.substring(0, it) }
    }
    // The lines it types for a message's files (`File: <path>`), before the pictures': shown as the files, not this.
    if (out.contains("File: ")) out = fileLines(out).first
    return out
}

/**
 * Where the line of pictures at the end of `text` starts (at the line end before it, or 0 when it's the whole text):
 * a line `Picture:` or `Pictures:` with one or more `[Image #<n>]`, or `Picture (kept for <n> days):` with any number,
 * then nothing but white space.
 */
private fun picturesLine(text: String): Int? {
    if (picturesLineAt(text, 0)) return 0
    var i = text.indexOf('\n')
    while (i >= 0) {
        if (picturesLineAt(text, i + 1)) return i
        i = text.indexOf('\n', i + 1)
    }
    return null
}

private fun picturesLineAt(text: String, start: Int): Boolean {
    if (!text.startsWith("Picture", start)) return false
    var i = start + 7
    if (i < text.length && text[i] == 's') i++
    val atLeast: Int
    if (text.startsWith(":", i)) {
        i += 1
        atLeast = 1
    } else if (text.startsWith(" (kept for ", i)) {
        i = digitsEnd(text, i + 11)
        if (i < 0 || !text.startsWith(" days):", i)) return false
        i += 7
        atLeast = 0
    } else {
        return false
    }
    var images = 0
    while (true) {
        var j = i
        while (j < text.length && isWhiteSpace(text[j].code)) j++
        if (!text.startsWith("[Image #", j)) break
        j = digitsEnd(text, j + 8)
        if (j < 0 || j >= text.length || text[j] != ']') break
        i = j + 1
        images++
    }
    if (images < atLeast) return false
    while (i < text.length && isWhiteSpace(text[i].code)) i++
    return i == text.length
}

/** Where a run of one or more digits starting at `start` ends, or -1 when there's none. */
private fun digitsEnd(text: String, start: Int): Int {
    var i = start
    while (i < text.length && text[i].isDigit()) i++
    return if (i == start) -1 else i
}

/**
 * Whether two texts say the same words, whatever the white space between and around them. It stops at the first
 * difference and copies nothing: this runs for every message on screen each time a conversation changes.
 */
fun sameWords(a: String, b: String): Boolean {
    val x = WordReader(a)
    val y = WordReader(b)
    while (true) {
        val p = x.next()
        val q = y.next()
        if (p != q) return false
        if (p < 0) return true
    }
}

/** Reads a text a char at a time, with a run of white space as one space and none at the start or the end. */
private class WordReader(private val text: String) {
    private var i = 0
    private var started = false
    private var held = -1

    /** The next char, or -1 at the end. */
    fun next(): Int {
        if (held >= 0) {
            val h = held
            held = -1
            return h
        }
        var gap = false
        while (i < text.length) {
            val c = text[i++].code
            if (isWhiteSpace(c)) {
                gap = true
                continue
            }
            if (gap && started) {
                held = c
                return ' '.code
            }
            started = true
            return c
        }
        return -1
    }
}

/**
 * Which of the timeline's items are the session's copies of messages sent from this phone: the item's ID to the sent
 * message's. Each takes a person's message that says the same thing, after where it was written and not said before
 * it was written (give or take [PAIR_SKEW] between the phone's clock and the machine's). The newest sent message
 * pairs first, with the newest copy that fits, and each item is taken once. So the same words sent twice pair with two
 * items, and an old message whose copy is past the page loaded never takes a newer message's copy (sc-12644: the
 * share sheet's messages have no place in the timeline to start after).
 */
fun pair(sent: List<SentMessage>, items: List<TimelineItem>): Map<ItemID, String> {
    fun same(a: String, b: String) = sameWords(spoken(a), spoken(b))
    val pairs = LinkedHashMap<ItemID, String>()
    if (sent.isEmpty()) return pairs
    val people = items.filter { it.kind == TimelineItem.Kind.USER }
    val said = people.associate { item -> item.id to item.at?.let { runCatching { Instant.parse(it) }.getOrNull() } }
    for (message in sent.sortedByDescending { it.at }) {
        val after = message.after ?: ItemID(offset = 0, index = -1)
        val earliest = message.at - PAIR_SKEW
        val item = people.lastOrNull { item ->
            item.id !in pairs && item.id > after && said[item.id]?.let { it >= earliest } != false && same(item.said, message.text)
        }
        if (item != null) pairs[item.id] = message.id
    }
    return pairs
}

/** How far the phone's clock and a machine's may differ, for [pair]. */
val PAIR_SKEW = 2.minutes

/**
 * A session's rows as the conversation shows them: everything said, with each run of tool calls folded into one line.
 * A fold that's open (in `open`, or every fold when `all`) is followed by its calls, one a line.
 */
fun conversationRows(items: List<TimelineItem>, open: Set<String> = emptySet(), all: Boolean = false): List<TimelineRow> {
    val out = mutableListOf<TimelineRow>()
    for (row in rows(items, RowDetail.FOLDED)) {
        if (row !is TimelineRow.Folded) {
            out.add(row)
            continue
        }
        val fold = row.fold.copy(expanded = all || row.id in open)
        out.add(TimelineRow.Folded(fold))
        if (!fold.expanded) continue
        val inside = items.filter {
            it.id >= fold.first && it.id <= fold.last && (it.kind == TimelineItem.Kind.TOOL || it.kind == TimelineItem.Kind.RESULT)
        }
        out.addAll(rows(inside, RowDetail.CALLS))
    }
    return out
}
