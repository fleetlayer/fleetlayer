package ai.fleetlayer.mobile.core

import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** How the Sessions list is grouped. The person chooses; the choice is kept on the phone. */
@Serializable(with = Grouping.Serializer::class)
enum class Grouping(val raw: String) {
    MACHINE("machine"), NODE("node"), NONE("none"),

    /** The person's own groups. */
    CUSTOM("custom");

    companion object {
        /** A word this version doesn't know doesn't read: whoever keeps the choice decides what it falls back to. */
        fun fromJson(json: JsonElement): Grouping = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a grouping: $raw") }
    }

    object Serializer : JsonShapeSerializer<Grouping>("ai.fleetlayer.mobile.core.Grouping", { Grouping.fromJson(it) }, { JsonPrimitive(it.raw) })
}

/** How sessions are ordered inside a group. */
@Serializable(with = SessionOrder.Serializer::class)
enum class SessionOrder(val raw: String) {
    /** As the session manager shows them (herdr's tab order). */
    MANAGER("manager"),

    /** The latest status change first. */
    RECENT("recent"),
    ALPHABETICAL("alphabetical");

    companion object {
        /** A word this version doesn't know doesn't read: whoever keeps the choice decides what it falls back to. */
        fun fromJson(json: JsonElement): SessionOrder = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not an order: $raw") }
    }

    object Serializer : JsonShapeSerializer<SessionOrder>("ai.fleetlayer.mobile.core.SessionOrder", { SessionOrder.fromJson(it) }, { JsonPrimitive(it.raw) })
}

/** A group of sessions under one heading (no heading when the list isn't grouped). */
data class SessionSection(
    val title: String?,
    val sessions: List<Session>,
    /** One of the person's own groups: its ID and icon. */
    val group: String? = null,
    val icon: SessionIcon? = null,
) {
    val id: String get() = group?.let { "group:$it" } ?: title ?: ""
}

/**
 * The sections with only the sessions whose name holds what was typed, whatever its case or accents; sections left
 * with none are dropped. Nothing typed (or only spaces): everything.
 */
fun searched(sections: List<SessionSection>, typed: String): List<SessionSection> {
    val wanted = typed.trimSpacesAndLineEnds()
    if (wanted.isEmpty()) return sections
    val term = fold(wanted).text
    return sections.mapNotNull { section ->
        val sessions = section.sessions.filter { fold(it.name).find(term) != null }
        if (sessions.isEmpty()) null else section.copy(sessions = sessions)
    }
}

/** The heading of the sessions shared with the person on nodes they can't see. */
const val SHARED_WITH_YOU = "Shared with you"

/**
 * The sessions arranged for the list. Groups come in name order, so the list keeps its shape as statuses change.
 * Grouped by machine or node, the sessions on nodes the person can't see (shared with them: the node isn't listed, or
 * is listed as `shared`) come last, under "Shared with you".
 */
fun arrange(
    sessions: List<Session>,
    nodes: List<Node>,
    grouping: Grouping,
    order: SessionOrder,
    view: FleetView? = null,
    needsYouFirst: Boolean = false,
): List<SessionSection> {
    val machines = HashMap<String, String>()
    for (node in nodes) if (node.shared != true && node.name !in machines) machines[node.name] = node.machine ?: node.name
    // Each session's time is read once, not at every comparison.
    val changed = HashMap<String, Instant>()
    if (order == SessionOrder.RECENT) for (s in sessions) if (s.id !in changed) changed[s.id] = s.changedAt ?: Instant.DISTANT_PAST
    val before = Comparator<Session> { a, b ->
        // Waiting on the person: first in its group, whatever the order.
        if (needsYouFirst) {
            val x = a.needsYou
            if (x != b.needsYou) return@Comparator if (x) -1 else 1
        }
        when (order) {
            SessionOrder.MANAGER -> {
                // A node's sessions stay together, in its manager's order; ones with no place come after, by name.
                if (a.node != b.node) return@Comparator compareNames(a.node, b.node)
                val x = a.order ?: Int.MAX_VALUE
                val y = b.order ?: Int.MAX_VALUE
                if (x != y) return@Comparator x.compareTo(y)
            }
            SessionOrder.RECENT -> {
                val x = changed[a.id] ?: Instant.DISTANT_PAST
                val y = changed[b.id] ?: Instant.DISTANT_PAST
                if (x != y) return@Comparator y.compareTo(x)
            }
            SessionOrder.ALPHABETICAL -> {}
        }
        val names = compareNames(a.name, b.name)
        if (names != 0) names else compareCodePoints(a.id, b.id)
    }
    val sorted = sessions.sortedWith(before)
    if (grouping == Grouping.NONE) return if (sorted.isEmpty()) emptyList() else listOf(SessionSection(title = null, sessions = sorted))
    if (grouping == Grouping.CUSTOM) {
        // The person's groups in their order, each shown even when empty (it's somewhere to move a session to); the
        // rest come last under one heading.
        val groups = view?.groups ?: emptyList()
        val placed = HashSet<String>()
        val out = groups.mapTo(mutableListOf()) { group ->
            val wanted = group.sessions.toSet()
            val mine = sorted.filter { it.address in wanted && placed.add(it.id) }
            SessionSection(title = group.label, sessions = mine, group = group.id, icon = group.icon)
        }
        val rest = sorted.filter { it.id !in placed }
        if (rest.isNotEmpty()) out.add(SessionSection(title = if (groups.isEmpty()) null else "Ungrouped", sessions = rest))
        return out
    }
    val (listed, shared) = sorted.partition { it.node in machines }
    val grouped = listed.groupBy { s -> if (grouping == Grouping.NODE) s.node else machines[s.node] ?: s.node }
    val out = grouped.keys.sortedWith(::compareNames).mapTo(mutableListOf()) { SessionSection(title = it, sessions = grouped[it] ?: emptyList()) }
    if (shared.isNotEmpty()) out.add(SessionSection(title = SHARED_WITH_YOU, sessions = shared))
    return out
}

/** The mark beside a session. The colours and the working mark's shape are the person's to set; these are the meanings. */
enum class StatusMark(val raw: String) {
    /** Waiting on a person: a permission prompt or a question. */
    NEEDS_YOU("needsYou"),
    WORKING("working"),

    /** At its usage limit, waiting for usage to come back: nobody needs to do anything (sc-12808). */
    OUT_OF_USAGE("outOfUsage"),

    /** Finished within the last minute (when the person keeps that mark on). */
    JUST_FINISHED("justFinished"),
    UNREAD("unread"),
    READ("read"),

    /** Muted and not working: no unread mark, no notification. */
    MUTED_IDLE("mutedIdle"),
    STOPPED("stopped"),
}

/** At Claude Code's usage-limit menu: it carries on by itself once usage is back, so it needs nobody (sc-12808). */
val Session.outOfUsage: Boolean get() = status == Status.BLOCKED && prompt?.isUsageLimit == true

/** Waiting on a person: a permission prompt or a question, but not the usage-limit menu. */
val Session.needsYou: Boolean get() = status == Status.BLOCKED && !outOfUsage

/** A session's mark at `now`. `justFinished` is how long a finished session shows as just finished (null: never). */
fun statusMark(s: Session, now: Instant, justFinished: Duration? = 60.seconds): StatusMark {
    if (!s.running) return StatusMark.STOPPED
    when (s.status) {
        Status.BLOCKED -> return if (s.outOfUsage) StatusMark.OUT_OF_USAGE else StatusMark.NEEDS_YOU
        Status.WORKING -> return StatusMark.WORKING
        Status.IDLE, Status.DONE, Status.UNKNOWN -> {}
    }
    if (s.mark.muted) return StatusMark.MUTED_IDLE
    if (!s.mark.unread) return StatusMark.READ
    val at = s.changedAt
    if (justFinished != null && at != null && now - at < justFinished && now >= at) return StatusMark.JUST_FINISHED
    return StatusMark.UNREAD
}

/**
 * Paths under the home folder of the account that runs the session, shown as `~`: `/Users/sam/code` and
 * `/home/sam/code` become `~/code` when the node's user is `sam`. Another account's home is left as it is.
 */
fun homeAsTilde(text: String, user: String?): String {
    if (user.isNullOrEmpty() || user.contains('/')) return text
    var out = text
    for (home in listOf("/Users/$user", "/home/$user")) {
        var from = 0
        while (true) {
            val found = out.indexOf(home, from)
            if (found < 0) break
            val end = found + home.length
            // A whole path component: not `/Users/samantha`, and not the tail of `/mnt/Users/sam`.
            val starts = found == 0 || out.codePointAt(out.clusterStart(found)).let { c ->
                !(isLetterOrNumber(c) || c in "/._-~".map { it.code })
            }
            val ends = end == out.length || out.codePointAt(end).let { c -> !(isLetterOrNumber(c) || c in "._-".map { it.code }) }
            if (starts && ends) {
                out = out.substring(0, found) + "~" + out.substring(end)
                from = found + 1
            } else {
                from = end
            }
        }
    }
    return out
}
