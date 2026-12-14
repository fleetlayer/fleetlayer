package ai.fleetlayer.mobile.core

import kotlin.math.abs
import kotlin.math.floor
import kotlin.time.DurationUnit
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement

/**
 * The part of a session's timeline the phone holds, and how each answer from the control plane changes it.
 *
 * The phone keeps `epoch`, `next` (what to pass as `after`) and `oldest` (what to pass as `before`). An answer that
 * brings nothing new changes nothing on screen. When the epoch changes the transcript was replaced: everything is
 * dropped and the newest page is asked for again.
 *
 * It changes in place, like a value being edited: take a `copy()` before handing it to something that keeps it.
 */
@Serializable(with = Timeline.Serializer::class)
class Timeline private constructor(epoch: String?, items: List<TimelineItem>, next: Long?, oldest: Long?) {
    constructor() : this(null, emptyList(), null, null)

    sealed interface Request {
        /** The newest items (no `after`, no `before`). */
        data object Newest : Request

        data class After(val cursor: Long) : Request

        data class Before(val cursor: Long) : Request

        /** Whether the server takes a `tail` with it (not with `after`, which gives everything since). */
        val takesTail: Boolean get() = this !is After
    }

    sealed interface Change {
        data object Unchanged : Change

        /** New items at the end. */
        data class Appended(val count: Int) : Change

        /** Older items at the start. */
        data class Prepended(val count: Int) : Change

        /** What was held is gone; the page was applied only if it was the newest one. Ask for `Newest` again otherwise. */
        data object Reset : Change

        /** The answer wasn't for where the timeline is now (an old request's): left out. */
        data object Stale : Change
    }

    var epoch: String? = epoch
        private set

    /** Sorted by ID, each once. */
    var items: List<TimelineItem> = items
        private set

    var next: Long? = next
        private set

    var oldest: Long? = oldest
        private set

    /** Whether older history may exist before what's held. */
    val hasOlder: Boolean get() = (oldest ?: 1) > 0

    fun copy(): Timeline = Timeline(epoch, items, next, oldest)

    private fun clear() {
        epoch = null
        items = emptyList()
        next = null
        oldest = null
    }

    fun apply(page: TimelinePage, request: Request): Change {
        val held = epoch
        val theirs = page.epoch
        if (held != null && theirs != null && held != theirs) {
            clear()
            if (request != Request.Newest) return Change.Reset
            adopt(page)
            return Change.Reset
        }
        if (epoch == null) epoch = page.epoch
        when (request) {
            Request.Newest -> {
                val cursor = next
                if (cursor == null) {
                    adopt(page)
                    return if (page.items.isEmpty()) Change.Unchanged else Change.Appended(page.items.size)
                }
                // The newest page starts after what's held: there's a gap, so what's held can't be joined to it.
                if (page.offset > cursor) {
                    val kept = epoch
                    clear()
                    epoch = kept
                    adopt(page)
                    return Change.Reset
                }
                val added = merge(page.items)
                next = maxOf(cursor, page.next)
                return if (added == 0) Change.Unchanged else Change.Appended(added)
            }
            is Request.After -> {
                if (request.cursor != next) return Change.Stale
                val added = merge(page.items)
                next = maxOf(request.cursor, page.next)
                return if (added == 0) Change.Unchanged else Change.Appended(added)
            }
            is Request.Before -> {
                if (request.cursor != oldest) return Change.Stale
                val added = merge(page.items)
                oldest = minOf(request.cursor, page.offset)
                return if (added == 0) Change.Unchanged else Change.Prepended(added)
            }
        }
    }

    private fun adopt(page: TimelinePage) {
        epoch = page.epoch ?: epoch
        items = emptyList()
        merge(page.items)
        next = page.next
        oldest = page.offset
    }

    /** Add the items not held yet; how many were new. */
    private fun merge(new: List<TimelineItem>): Int {
        val held = items.mapTo(HashSet()) { it.id }
        val fresh = new.filter { it.id !in held }
        if (fresh.isEmpty()) return 0
        val seen = HashSet(held)
        items = (items + fresh.filter { seen.add(it.id) }).sortedBy { it.id }
        return items.size - held.size
    }

    /**
     * Keeps the newest `count` items or so once more than `limit` are held, cutting between records: a conversation
     * followed for hours doesn't keep growing, and what was dropped loads again on scrolling up.
     */
    fun trim(over: Int, to: Int) {
        if (items.size <= over || to <= 0 || to >= items.size) return
        keep(from = items[items.size - to].id.offset)
    }

    /** Drop what came before the record at `from`; history then continues from there. */
    internal fun keep(from: Long) {
        items = items.filter { it.id.offset >= from }
        oldest = from
    }

    /**
     * The newest part of the timeline, for keeping on the phone: at least `count` items, cut where a record starts,
     * with `oldest` moved so asking for what came before still joins up.
     */
    fun newest(count: Int): Timeline {
        if (items.size <= count || count <= 0) return copy()
        val cut = items[items.size - count].id.offset
        if (cut <= (oldest ?: 0)) return copy()
        val kept = copy()
        kept.keep(from = cut)
        return kept
    }

    override fun equals(other: Any?): Boolean =
        other is Timeline && other.epoch == epoch && other.items == items && other.next == next && other.oldest == oldest

    override fun hashCode(): Int = ((epoch.hashCode() * 31 + items.hashCode()) * 31 + next.hashCode()) * 31 + oldest.hashCode()

    override fun toString(): String = "Timeline(epoch=$epoch, items=${items.size}, next=$next, oldest=$oldest)"

    fun toJson(): JsonElement = jsonObjectOf(
        "epoch" to epoch.json, "items" to JsonArray(items.map { it.toJson() }), "next" to next.json, "oldest" to oldest.json,
    )

    companion object {
        /** A timeline as `toJson` kept it. */
        fun fromJson(json: JsonElement): Timeline {
            val o = json.asObject()
            return Timeline(
                epoch = o.optional("epoch") { it.asString() },
                items = o.required("items") { list -> list.asList { TimelineItem.fromJson(it) } },
                next = o.optional("next") { it.asUnsigned() },
                oldest = o.optional("oldest") { it.asUnsigned() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<Timeline>("ai.fleetlayer.mobile.core.Timeline", { Timeline.fromJson(it) }, { it.toJson() })
}

/**
 * How a conversation's tool calls are laid out as rows. There's one way to read a conversation (everything said, tool
 * calls folded); `CALLS` is what a fold opens into.
 */
enum class RowDetail {
    /** Everything said, with each run of tool calls folded into one line. */
    FOLDED,

    /** Every tool call as a row of its own, with its result. */
    CALLS,
}

/** A run of tool calls (and reasoning) folded into one line. */
data class Fold(
    /** The first and last items folded away. */
    val first: ItemID,
    val last: ItemID,
    val toolCalls: Int,
    /** How many of those ran a shell command. */
    val shellCommands: Int = 0,
    /** Whether its calls are shown under it. */
    val expanded: Boolean = false,
    /** From the first folded item to the last, when both say when. */
    val seconds: Int? = null,
) {
    /** What was folded away, as Claude Code words it: `Ran 1 shell command and 3 tool calls`. */
    val summary: String
        get() {
            fun count(n: Int, one: String) = "$n $one${if (n == 1) "" else "s"}"
            val others = toolCalls - shellCommands
            val parts = mutableListOf<String>()
            if (shellCommands > 0) parts.add(count(shellCommands, "shell command"))
            if (others > 0 || parts.isEmpty()) parts.add(count(others, "tool call"))
            return "Ran " + parts.joinToString(" and ")
        }
}

/** Whether a tool, by its harness's name for it, runs a shell command (for nodes that give no kind). */
internal fun runsShell(name: String?): Boolean = (name ?: "").lowercase() in SHELL_TOOLS

private val SHELL_TOOLS = setOf("bash", "shell", "exec_command", "local_shell", "run_shell_command")

/** Whole seconds from `a` to `b`, halves away from zero, never below 0. */
internal fun secondsBetween(a: Instant, b: Instant): Int {
    val x = (b - a).toDouble(DurationUnit.SECONDS)
    val rounded = if (x < 0) -floor(abs(x) + 0.5) else floor(x + 0.5)
    return maxOf(0, rounded.toInt())
}

/** A tool call with what came back, when it has. */
data class ToolRow(val call: TimelineItem, val result: TimelineItem? = null) {
    val failed: Boolean get() = result?.error == true

    val seconds: Int?
        get() {
            val a = call.date ?: return null
            val b = result?.date ?: return null
            return secondsBetween(a, b)
        }
}

sealed interface TimelineRow {
    val id: String

    /** When it happened, as far as its items say: a fold's first call has no time here. */
    val at: Instant? get() = when (this) {
        is Item -> item.date
        is Tool -> row.call.date
        is Folded -> null
    }

    /** `final`: an assistant item that is its turn's last word so far. */
    data class Item(val item: TimelineItem, val final: Boolean) : TimelineRow {
        override val id: String get() = item.id.toString()
    }

    data class Folded(val fold: Fold) : TimelineRow {
        override val id: String get() = "fold-${fold.first}"
    }

    data class Tool(val row: ToolRow) : TimelineRow {
        override val id: String get() = row.call.id.toString()
    }
}

/**
 * The IDs of each turn's final answer: the last assistant item before the next thing a person or another session
 * says (or before the end, for the turn still running).
 */
fun finalAnswers(items: List<TimelineItem>): Set<ItemID> {
    val finals = HashSet<ItemID>()
    var last: ItemID? = null
    for (item in items) {
        when (item.kind) {
            TimelineItem.Kind.ASSISTANT -> last = item.id
            TimelineItem.Kind.USER, TimelineItem.Kind.PEER -> {
                last?.let { finals.add(it) }
                last = null
            }
            else -> {}
        }
    }
    last?.let { finals.add(it) }
    return finals
}

/** Where a finished turn ended: its last answer, and when that was said. */
data class TurnEnd(val answer: ItemID, val at: Instant)

/**
 * Where each finished turn ended, for the line under it ("Done 2h ago (12:25 PM)"): `before`, by the ID of the message
 * that starts the next turn, and `last`, the newest turn's end if it ends on an answer (finished only once the session
 * is idle). A turn finishes on an answer: one that stops at a tool call or its result was still working when a message
 * came in.
 */
data class TurnEnds(val before: Map<ItemID, TurnEnd>, val last: TurnEnd?)

fun turnEnds(items: List<TimelineItem>): TurnEnds {
    val before = HashMap<ItemID, TurnEnd>()
    var ended: TurnEnd? = null
    for (item in items) {
        when (item.kind) {
            TimelineItem.Kind.ASSISTANT -> ended = item.date?.let { TurnEnd(item.id, it) }
            TimelineItem.Kind.TOOL, TimelineItem.Kind.RESULT -> ended = null
            TimelineItem.Kind.USER, TimelineItem.Kind.PEER -> {
                ended?.let { before[item.id] = it }
                ended = null
            }
            else -> {}
        }
    }
    return TurnEnds(before, ended)
}

/** The rows to show for `items` (sorted by ID). */
fun rows(items: List<TimelineItem>, detail: RowDetail): List<TimelineRow> {
    val finals = finalAnswers(items)
    val out = mutableListOf<TimelineRow>()
    when (detail) {
        RowDetail.FOLDED -> {
            val run = mutableListOf<TimelineItem>()
            fun close() {
                val calls = run.count { it.kind == TimelineItem.Kind.TOOL }
                if (calls > 0) {
                    val first = run.first()
                    val last = run.last()
                    val a = first.date
                    val b = last.date
                    val seconds = if (a != null && b != null) secondsBetween(a, b) else null
                    val shells = run.count { it.kind == TimelineItem.Kind.TOOL && it.tool?.isShell == true }
                    out.add(TimelineRow.Folded(Fold(first.id, last.id, calls, shellCommands = shells, seconds = seconds)))
                }
                run.clear()
            }
            for (item in items) {
                when (item.kind) {
                    TimelineItem.Kind.TOOL, TimelineItem.Kind.RESULT, TimelineItem.Kind.THOUGHT -> run.add(item)
                    TimelineItem.Kind.USER, TimelineItem.Kind.PEER, TimelineItem.Kind.NOTICE, TimelineItem.Kind.OTHER -> {
                        close()
                        out.add(TimelineRow.Item(item, final = false))
                    }
                    TimelineItem.Kind.ASSISTANT -> {
                        close()
                        out.add(TimelineRow.Item(item, final = item.id in finals))
                    }
                }
            }
            close()
        }
        RowDetail.CALLS -> {
            // A result joins its call's row; one whose call isn't held (on an older page) stands alone.
            val results = HashMap<String, TimelineItem>()
            val calls = HashSet<String>()
            for (item in items) {
                val id = item.tool?.id ?: continue
                if (item.kind == TimelineItem.Kind.RESULT && id !in results) results[id] = item
                if (item.kind == TimelineItem.Kind.TOOL) calls.add(id)
            }
            for (item in items) {
                when (item.kind) {
                    TimelineItem.Kind.TOOL -> out.add(TimelineRow.Tool(ToolRow(item, item.tool?.id?.let { results[it] })))
                    TimelineItem.Kind.RESULT -> {
                        val id = item.tool?.id
                        if (id != null && id in calls && results[id] == item) continue
                        out.add(TimelineRow.Item(item, final = false))
                    }
                    TimelineItem.Kind.ASSISTANT -> out.add(TimelineRow.Item(item, final = item.id in finals))
                    else -> out.add(TimelineRow.Item(item, final = false))
                }
            }
        }
    }
    return out
}
