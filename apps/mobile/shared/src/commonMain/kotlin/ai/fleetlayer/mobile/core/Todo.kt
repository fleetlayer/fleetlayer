package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/**
 * Everything waiting for the person, in one list (sc-11390, sc-11405): approvals, questions, steps an agent left for
 * them, pages to look at and sessions stopped on a prompt, as `GET /v1/todo` gives them. In the order they were asked:
 * the control plane never reorders, and the app folds the desk-only ones away when the person isn't at their desk.
 */
data class TodoList(
    /** What to send back as `unless`, so the next read waits for a change. */
    val rev: String? = null,
    /** Everything waiting, minus what's snoozed until a time still ahead: the badge. Only what this device may see. */
    val count: Int = 0,
    val presence: Presence = Presence.UNKNOWN,
    val items: List<TodoItem> = emptyList(),
) {
    /** Whether the person is at their desk (their Mac in use), from the fleet's presence reading. */
    enum class Presence(val raw: String) {
        DESK("desk"), AWAY("away"),

        /** No reading, or a stale one: nothing folds. */
        UNKNOWN("unknown");

        companion object {
            fun of(raw: String?): Presence = entries.firstOrNull { it.raw == raw } ?: UNKNOWN
        }
    }

    companion object {
        fun fromJson(json: JsonElement): TodoList {
            val o = json.asObject()
            return TodoList(
                rev = lenient { o.optional("rev") { it.asString() } },
                count = lenient { o.optional("count") { it.asInt() } } ?: 0,
                presence = Presence.of(lenient { o.optional("presence") { it.asString() } }),
                // One item this version can't read is left out, never the whole list.
                items = o.optional("items") { list -> list.asList { it } }.orEmpty().mapNotNull { lenient { TodoItem.fromJson(it) } },
            )
        }
    }
}

/** One thing waiting for the person. */
data class TodoItem(
    /** `ap_…` for an approval, `form:<node>:<sessionId>:<formId>` for a form, `prompt:<node>:<sessionId>` for a prompt. */
    val id: String,
    val kind: Kind,
    /** Written by the control plane: the form's title or first question, an approval's line. */
    val title: String,
    val from: From,
    val where: Where = Where.Anywhere,
    val snooze: Snooze? = null,
    /** Its session has ended: answering resumes it. */
    val ended: Boolean = false,
    val high: Boolean = false,
    /** What finishes it: `answer` (a task, through Done), `looked` (a page), or null (a question or an approval, by its own route). */
    val done: String? = null,
    /** A question's, a step's or a page's form, as a session's meta carries it. */
    val form: SessionForm? = null,
    /** An approval's row, as `GET /v1/approvals` lists it. */
    val approval: ListedApproval? = null,
    val page: Page? = null,
    /** When it was asked, in milliseconds since 1970; null when the control plane doesn't know (it sends 0). */
    val askedAt: Long? = null,
    /** What a note's words follow, as the control plane frames a note ("A note on your question …: "), so a sealed one reads the same (sc-12455). */
    val notePrefix: String? = null,
    /** A `limits` item's sessions and the account that would pay for them. */
    val limits: Limits? = null,
) {
    enum class Kind(val raw: String) {
        APPROVAL("approval"), QUESTION("question"),

        /** A step the person does (an agent's `fleetlayer ask --done`). */
        TASK("task"),

        /** A page to look at. */
        PAGE("page"),

        /** A session stopped on its harness's prompt, answered in its conversation. */
        PROMPT("prompt"),

        /**
         * Sessions stopped at their usage limit that the overflow account's extra usage could pay for, to tick (sc-13059):
         * only on a fleet that chooses which sessions may use it, and only for its admins.
         */
        LIMITS("limits");

        companion object {
            fun of(raw: String?): Kind? = entries.firstOrNull { it.raw == raw }
        }
    }

    /** The session that asked. */
    data class From(val session: String, val node: String? = null, val sessionId: String? = null) {
        /** `onboarding-flow on workers`, as the app names a session's place. */
        val words: String
            get() {
                val name = session.substringBefore('@')
                val node = node ?: session.substringAfter('@', "").ifEmpty { null }
                return if (node == null) name else "$name on $node"
            }
    }

    /** Where it can be done. */
    sealed interface Where {
        data object Anywhere : Where
        data object Desk : Where

        /** On one machine of the fleet, by its node's name. */
        data class Machine(val node: String) : Where

        /** Only at the person's desk or one machine: folded away while they aren't there. */
        val needsDesk: Boolean get() = this != Anywhere

        companion object {
            fun of(raw: String?): Where = when {
                raw == "desk" -> Desk
                raw != null && raw.startsWith("machine:") && raw.length > 8 -> Machine(raw.removePrefix("machine:"))
                else -> Anywhere
            }
        }
    }

    /** Hidden until a time, or until the person is at their desk (then it waits with the desk's items). */
    sealed interface Snooze {
        data class Until(val ms: Long) : Snooze
        data object Desk : Snooze

        companion object {
            fun of(json: JsonElement?): Snooze? {
                val o = json as? JsonObject ?: return null
                if (lenient { o.optional("desk") { it.asBoolean() } } == true) return Desk
                return lenient { o.optional("until") { it.asLong() } }?.let { Until(it) }
            }
        }
    }

    /**
     * What a `limits` item lists: when usage is back ([roomAt], ms), whose extra usage would pay, what's left of its
     * monthly limit, how fast it's spending now, and the sessions waiting, each ticked or not.
     */
    data class Limits(
        val harness: String,
        val roomAt: Long?,
        val account: String,
        val currency: String,
        val perHour: Double?,
        val left: Double?,
        val limit: Double?,
        val sessions: List<Waiting>,
    ) {
        data class Waiting(val node: String, val sessionId: String, val tab: String, val chosen: Boolean) {
            /** Its key in the phone's own ticks: `node/sessionId`. */
            val key: String get() = "$node/$sessionId"
        }

        companion object {
            fun fromJson(json: JsonElement): Limits {
                val o = json.asObject()
                return Limits(
                    harness = lenient { o.optional("harness") { it.asString() } } ?: "claude",
                    roomAt = lenient { o.optional("roomAt") { it.asString() } }?.let { lenient { kotlin.time.Instant.parse(it).toEpochMilliseconds() } },
                    account = lenient { o.optional("account") { it.asString() } } ?: "the overflow account",
                    currency = lenient { o.optional("currency") { it.asString() } } ?: "USD",
                    perHour = lenient { o.optional("perHour") { it.asDouble() } },
                    left = lenient { o.optional("left") { it.asDouble() } },
                    limit = lenient { o.optional("limit") { it.asDouble() } },
                    sessions = o.optional("sessions") { list -> list.asList { it } }.orEmpty().mapNotNull { s ->
                        lenient {
                            val q = s.asObject()
                            val id = q.required("sessionId") { it.asString() }
                            Waiting(
                                node = q.required("node") { it.asString() },
                                sessionId = id,
                                tab = lenient { q.optional("tab") { it.asString() } } ?: id,
                                chosen = lenient { q.optional("chosen") { it.asBoolean() } } == true,
                            )
                        }
                    },
                )
            }
        }
    }

    /** `url`: where it opens, when the fleet has a pages service to say; without one there's nothing to open here. */
    data class Page(val url: String?, val space: String? = null, val folder: String? = null)

    /** Its session's ID in the fleet (`<sessionId>@<node>`, as [Session.id]), for opening its conversation. */
    val sessionId: String?
        get() {
            val id = from.sessionId ?: return null
            val node = from.node ?: from.session.substringAfter('@', "").ifEmpty { return null }
            return "$id@$node"
        }

    companion object {
        fun fromJson(json: JsonElement): TodoItem {
            val o = json.asObject()
            val kind = Kind.of(o.required("kind") { it.asString() }) ?: throw JsonShapeException("kind: one this app doesn't know")
            // A `limits` item comes from no one session: Fleetlayer itself.
            val from = if (kind == Kind.LIMITS && o["from"] == null) From("Fleetlayer") else o.required("from") { f ->
                val p = f.asObject()
                From(
                    session = p.required("session") { it.asString() },
                    node = lenient { p.optional("node") { it.asString() } },
                    sessionId = lenient { p.optional("sessionId") { it.asString() } },
                )
            }
            return TodoItem(
                id = o.required("id") { it.asString() },
                kind = kind,
                title = o.required("title") { it.asString() },
                from = from,
                where = Where.of(lenient { o.optional("where") { it.asString() } }),
                snooze = Snooze.of(o["snooze"]),
                ended = lenient { o.optional("ended") { it.asBoolean() } } == true,
                high = lenient { o.optional("priority") { it.asString() } } == "high",
                done = lenient { o.optional("done") { it.asString() } },
                form = lenient { o.optional("form") { SessionForm.fromJson(it) } },
                approval = lenient { o.optional("approval") { ListedApproval.fromJson(it) } },
                askedAt = lenient { o.optional("askedAt") { it.asLong() } }?.takeIf { it > 0 },
                notePrefix = lenient { o.optional("notePrefix") { it.asString() } },
                limits = if (kind == Kind.LIMITS) o.required("limits") { Limits.fromJson(it) } else null,
                page = lenient {
                    o.optional("page") { p ->
                        val q = p.asObject()
                        Page(lenient { q.optional("url") { it.asString() } }, lenient { q.optional("space") { it.asString() } }, lenient { q.optional("folder") { it.asString() } })
                    }
                },
            )
        }
    }
}

/** `GET /v1/todo`, waiting up to `wait` seconds for a change from `unless`; with the approver's read signature, approvals too. */
fun APIRequest.Companion.todo(unless: String? = null, wait: Int? = null, signature: ApproverSignature? = null): APIRequest = APIRequest(
    path = "v1/todo",
    query = listOfNotNull(unless?.let { QueryItem("unless", it) }, wait?.let { QueryItem("wait", it.toString()) }),
    headers = signature?.headers ?: emptyMap(),
)

/**
 * `POST /v1/todo/<id>/overflow`: tick (or untick) a waiting session on a `limits` item for the overflow account's extra
 * usage. Sent at once, never kept for later: it spends money, so a tick the fleet didn't take is shown undone.
 */
fun APIRequest.Companion.todoOverflow(item: String, node: String, sessionId: String, on: Boolean): APIRequest = APIRequest(
    method = "POST",
    path = "v1/todo/${item.pathSegment()}/overflow",
    body = requestBody(jsonObjectOf("node" to node.json, "sessionId" to sessionId.json, "on" to on.json)),
)

/** What the person does to an item, besides answering a question or deciding an approval (those keep their own routes). */
sealed interface TodoAction {
    val item: String

    data class SnoozeUntil(override val item: String, val ms: Long) : TodoAction
    data class SnoozeForDesk(override val item: String) : TodoAction
    data class Unsnooze(override val item: String) : TodoAction

    /** Words to the session that asked, deciding nothing. `key` makes a retry arrive once. */
    data class Note(override val item: String, val text: String, val key: String) : TodoAction

    /** A step done, or a page looked at, with the person's words if any. */
    data class Done(override val item: String, val text: String? = null) : TodoAction

    val request: APIRequest
        get() {
            val base = "v1/todo/${item.pathSegment()}"
            return when (this) {
                is SnoozeUntil -> APIRequest(method = "POST", path = "$base/snooze", body = requestBody(jsonObjectOf("until" to ms.json)))
                is SnoozeForDesk -> APIRequest(method = "POST", path = "$base/snooze", body = requestBody(jsonObjectOf("desk" to true.json)))
                is Unsnooze -> APIRequest(method = "DELETE", path = "$base/snooze")
                is Note -> APIRequest(method = "POST", path = "$base/note", body = requestBody(jsonObjectOf("text" to text.json, "key" to key.json)))
                is Done -> APIRequest(method = "POST", path = "$base/done", body = requestBody(jsonObjectOf("text" to text?.trim()?.ifEmpty { null }.json)))
            }
        }
}

/** An item's ID as one path segment: the control plane's IDs use only letters, digits, `_`, `-`, `.` and `:`. */
private fun String.pathSegment(): String = buildString {
    for (c in this@pathSegment) {
        if (c.isLetterOrDigit() || c in "_-.:") append(c) else c.toString().encodeToByteArray().forEach { b -> append('%'); append(HEX[(b.toInt() shr 4) and 15]); append(HEX[b.toInt() and 15]) }
    }
}

private const val HEX = "0123456789ABCDEF"

/** The list now; or, with `unless`, once it differs from that, null when it didn't within `wait` seconds. */
suspend fun <T : Transport> Client<T>.todo(unless: String? = null, wait: Int? = null, signature: ApproverSignature? = null): TodoList? =
    get(APIRequest.todo(unless, wait, signature)) { json ->
        if (lenient { json.asObject().optional("unchanged") { it.asBoolean() } } == true) null else TodoList.fromJson(json)
    }

/** Carries out an action. One on an item that's already gone answers as done: a retry is harmless. */
suspend fun <T : Transport> Client<T>.act(action: TodoAction): TodoActed = TodoActed.from(raw(action.request))

/**
 * A note written whole and sealed to the session's node (sc-12455): the control plane checks the item is the person's
 * and passes it on unread, under `messageId`, the ID sealed in it.
 */
fun APIRequest.Companion.todoNoteSealed(item: String, sealed: String, messageId: String, key: String): APIRequest =
    APIRequest(method = "POST", path = "v1/todo/${item.pathSegment()}/note", body = requestBody(jsonObjectOf("sealed" to sealed.json, "messageId" to messageId.json, "key" to key.json)))

/**
 * What the control plane said about an action it answered: whether it was taken (`ok`; Done on a question that
 * changed meanwhile isn't), why not (`words`), and its note about it, such as an ended session resumed (`note`).
 */
data class TodoActed(val taken: Boolean, val words: String? = null, val note: String? = null) {
    companion object {
        fun from(body: ByteArray): TodoActed {
            // An empty or unreadable body from a 2xx is as good as taken: the action went through.
            val o = runCatching { Json.parseToJsonElement(body.decodeToString()).asObject() }.getOrNull() ?: return TodoActed(true)
            return TodoActed(
                taken = lenient { o.optional("ok") { it.asBoolean() } } ?: true,
                words = lenient { o.optional("words") { it.asString() } }?.takeIf { it.isNotBlank() },
                note = lenient { o.optional("note") { it.asString() } }?.takeIf { it.isNotBlank() },
            )
        }
    }
}
