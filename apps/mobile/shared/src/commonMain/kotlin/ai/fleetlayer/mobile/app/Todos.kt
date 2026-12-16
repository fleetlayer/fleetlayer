package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.followUp
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.todoFollowUpSealed
import ai.fleetlayer.mobile.core.todoNoteSealed
import ai.fleetlayer.mobile.core.todoOverflow
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.TodoActed
import ai.fleetlayer.mobile.core.todoDone
import ai.fleetlayer.mobile.core.SayBackoff
import ai.fleetlayer.mobile.core.TodoAction
import ai.fleetlayer.mobile.core.TodoItem
import ai.fleetlayer.mobile.core.TodoList
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.act
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.asLong
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.required
import ai.fleetlayer.mobile.core.todo
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement

/**
 * The Needs you list as the screen shows it (sc-11406): what's in the list itself, in the order asked, then the folded rows.
 * At the desk, or with presence unknown, everything is one list. Away from it, what needs the desk or one machine
 * (and what's snoozed until the desk) folds into one row. What's snoozed until a time is one more row.
 */
data class TodoGroups(
    val list: List<TodoItem>,
    /** Folded into "N for your desk" while the person is away. */
    val desk: List<TodoItem>,
    val snoozed: List<TodoItem>,
) {
    val isEmpty: Boolean get() = list.isEmpty() && desk.isEmpty() && snoozed.isEmpty()

    /** Whether the item is listed in any group. */
    fun has(id: String): Boolean = listOf(list, desk, snoozed).any { group -> group.any { it.id == id } }

    /**
     * The item to open once `id` is answered (Nathan, 9 Dec): the one below it in its own group, or with none below,
     * the one above. Null when it was the group's only one, or isn't listed.
     */
    fun neighbour(id: String): TodoItem? {
        val group = listOf(list, desk, snoozed).firstOrNull { g -> g.any { it.id == id } } ?: return null
        val at = group.indexOfFirst { it.id == id }
        return group.getOrNull(at + 1) ?: group.getOrNull(at - 1)
    }

    companion object {
        fun of(items: List<TodoItem>, presence: TodoList.Presence, now: Long): TodoGroups {
            val list = ArrayList<TodoItem>()
            val desk = ArrayList<TodoItem>()
            val snoozed = ArrayList<TodoItem>()
            for (item in items) {
                val snooze = item.snooze
                when {
                    snooze is TodoItem.Snooze.Until && snooze.ms > now -> snoozed += item
                    snooze == TodoItem.Snooze.Desk -> when (presence) {
                        TodoList.Presence.DESK -> list += item
                        TodoList.Presence.AWAY -> desk += item
                        // Nobody knows where they are: it waits with the snoozed ones.
                        TodoList.Presence.UNKNOWN -> snoozed += item
                    }
                    presence == TodoList.Presence.AWAY && item.where.needsDesk -> desk += item
                    else -> list += item
                }
            }
            return TodoGroups(list, desk, snoozed)
        }
    }
}

/** Where the person's action on an item stands. */
sealed interface TodoState {
    /** Nothing on its way. */
    data object Open : TodoState

    /** Sent, with no answer yet: the item stays, with a spinner on what was pressed. */
    data object Sending : TodoState

    /** Kept on the phone because the fleet couldn't be reached, and tried again until it's taken or cancelled. */
    data object Unreached : TodoState

    /** Not taken, and why. */
    data class Refused(val why: String) : TodoState
}

/** The line an item shows while what the person did waits for a connection. */
const val TODO_UNREACHED = "Not sent: your fleet couldn't be reached. Trying again."

/**
 * What a follow-up answers when its session has ended and its machine takes sealed messages (sc-12455): resuming sends
 * the words unsealed, so it goes only when the person sends it again ([Todos.followUp] with `resume`).
 */
const val TODO_RESUME_ASK = "This session has ended. Resuming it sends your note to your fleet's server unsealed, so the server can read it. Tap Send again to resume."

/** The same, for Done with a note on an item whose session has ended ([Todos.done] with `resume`). */
const val TODO_DONE_RESUME_ASK = "This session has ended. Resuming it sends your note to your fleet's server unsealed, so the server can read it. Tap Done again to resume."

/**
 * The person's Needs you list, read from `GET /v1/todo` and kept current by waiting on it. What the person does is written
 * to the phone first, then sent from this model's own scope (leaving the screen never cancels it), and the item stays
 * where it is, with a spinner, until the control plane takes it: only then does it leave the list or move. Without a
 * connection the action stays kept and is tried again; a refusal leaves the item with the reason.
 */
class Todos(
    private val scope: CoroutineScope,
    private val client: Client<Transport>,
    private val store: PhoneStore,
    /** The approver whose read signature brings approvals into the list, once this phone approves. */
    private val approver: () -> Approver?,
    /** Sealing notes and follow-ups to the session's machine, as the fleet's messages are (sc-12455); none where the phone can't. */
    private val sealing: () -> SaySealing? = { null },
    private val now: () -> Long,
) {
    var list: TodoList by mutableStateOf(TodoList())
        private set

    /** How many times the list was read back: the app icon's badge is set again at each, whatever the count did. */
    var reads: Int by mutableStateOf(0)
        private set

    /** Whether the list has been read once: before that, an empty list says nothing. */
    var loaded: Boolean by mutableStateOf(false)
        private set

    /** Items the person finished here, hidden until the control plane stops listing them. */
    private var finished: Set<String> by mutableStateOf(emptySet())

    /** Snoozes set here, shown until the control plane's list agrees. */
    private var snoozes: Map<String, TodoItem.Snooze?> by mutableStateOf(emptyMap())

    /** Why an action on an item wasn't taken, by the item's ID. */
    var problems: Map<String, String> by mutableStateOf(emptyMap())
        private set

    /** Actions sent and not answered yet, by the item's ID. */
    private var inFlight: Map<String, TodoAction> by mutableStateOf(emptyMap())

    /** Items whose kept action couldn't reach the fleet on its last try. */
    private var unreached: Set<String> by mutableStateOf(emptySet())

    /** Actions kept on the phone until there's a connection. */
    var queued: List<TodoAction> by mutableStateOf(emptyList())
        private set

    /**
     * What the person answered, newest first (sc-12075), read with the list whenever it changes: null until read, and
     * from a control plane that keeps no history.
     */
    var done: List<DoneItem>? by mutableStateOf(null)
        private set

    /** Whether the history has been read once (a control plane without it answers once, not on every change). */
    private var doneRead = false

    private var following: Job? = null
    private var sending: Job? = null

    init {
        queued = store.read(QUEUE)?.let { text -> lenient { (Json.parseToJsonElement(text) as JsonArray).mapNotNull { actionFromJson(it) } } }.orEmpty()
        // Kept from before: nothing shows as done until the control plane takes it.
        unreached = queued.map { it.item }.toSet()
        if (queued.isNotEmpty()) sendQueued()
    }

    /** The items as the person last left them. */
    val items: List<TodoItem>
        get() = list.items.filter { it.id !in finished }.map { item ->
            if (item.id in snoozes) item.copy(snooze = snoozes[item.id]) else item
        }

    fun groups(): TodoGroups = TodoGroups.of(items, list.presence, now())

    /** The badge: what's waiting, less what was finished or snoozed here and not yet read back. */
    val count: Int
        get() {
            val listed = list.items.associateBy { it.id }
            var n = list.count
            for (id in finished) if (id in listed && !isSnoozedNow(listed.getValue(id).snooze)) n--
            for ((id, snooze) in snoozes) {
                val item = listed[id] ?: continue
                if (id in finished) continue
                val was = isSnoozedNow(item.snooze)
                val is_ = isSnoozedNow(snooze)
                if (is_ && !was) n-- else if (was && !is_) n++
            }
            return n.coerceAtLeast(0)
        }

    private fun isSnoozedNow(snooze: TodoItem.Snooze?): Boolean = snooze is TodoItem.Snooze.Until && snooze.ms > now()

    fun item(id: String): TodoItem? = items.firstOrNull { it.id == id }

    fun state(id: String): TodoState = when {
        id in inFlight -> TodoState.Sending
        id in unreached -> TodoState.Unreached
        else -> problems[id]?.let { TodoState.Refused(it) } ?: TodoState.Open
    }

    /** The action on its way for an item (sent, or kept to send), for showing which button it came from. */
    fun pending(id: String): TodoAction? = inFlight[id] ?: queued.lastOrNull { it.item == id && it !is TodoAction.Note }

    /** What the note box says about a note to an item's session: whether it will go unsealed, or not at all. */
    fun noteMark(id: String): SealMark? = item(id)?.let { sealing()?.mark(it.from.session) }

    /**
     * What the follow-up box says about a follow-up to `item`'s session. An ended session says nothing here: its
     * follow-up asks before it goes unsealed.
     */
    fun followUpMark(item: DoneItem): SealMark? {
        if (item.node.isEmpty() || item.sessionId.isEmpty()) return null
        val mark = sealing()?.mark("${item.sessionId}@${item.node}")
        return if (item.ended && mark is SealMark.Blocked) null else mark
    }

    /** Starts reading and waiting on the list. */
    fun start() {
        if (following != null) return
        following = scope.launch {
            var backoff = SayBackoff()
            while (true) {
                try {
                    read(wait = loaded)
                    backoff = SayBackoff()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: APIError) {
                    // Signed out (this device was removed): asking again can't help.
                    if (e == APIError.SignedOut) break
                    delay(backoff.next())
                } catch (_: Exception) {
                    // No connection, or a control plane without Needs you yet: what's shown stays.
                    delay(backoff.next())
                }
            }
            following = null
        }
    }

    fun stop() {
        following?.cancel()
        following = null
    }

    /** Reads the list now (a pull to refresh, the app coming back). */
    suspend fun refresh() {
        try {
            read(wait = false)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
        }
    }

    private suspend fun read(wait: Boolean) {
        val signature = approver()?.let { runCatching { it.readAll() }.getOrNull() }
        val got = client.todo(unless = list.rev.takeIf { wait }, wait = WAIT.takeIf { wait }, signature = signature) ?: return
        val ids = got.items.associateBy { it.id }
        // What the control plane no longer lists, or now lists as it was set here, needs no local stand-in.
        finished = finished.filter { it in ids }.toSet()
        snoozes = snoozes.filter { (id, snooze) -> ids[id]?.let { it.snooze != snooze } == true }
        // A tick the list now shows as set here needs no stand-in; one still on its way stays.
        val listed = got.items.mapNotNull { it.limits }.flatMap { it.sessions }.associate { it.key to it.chosen }
        ticks = ticks.filter { (key, on) -> key in ticking || (key in listed && listed[key] != on) }
        val changed = got.rev != list.rev || !doneRead
        list = got
        loaded = true
        reads++
        if (changed) readDone()
    }

    /** Reads what the person answered. A failed read keeps what was shown. */
    private suspend fun readDone() {
        try {
            done = client.todoDone(DONE_READ)
            doneRead = true
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
        }
    }

    /**
     * Sends the person's follow-up on something they answered to the session that asked (resumed if it has ended):
     * null once the control plane took it, [TODO_UNREACHED] without a connection, else why it wasn't. Sent from this
     * model's scope, so leaving the screen doesn't cancel it.
     */
    suspend fun followUp(item: DoneItem, text: String, key: String, resume: Boolean = false): String? = scope.async {
        try {
            val words = text.trim()
            // No session to seal to: unsealed only on the person's second Send, as for one that has ended.
            if (!resume && sealing() != null && (item.node.isEmpty() || item.sessionId.isEmpty())) return@async TODO_RESUME_ASK
            // Sealed to the session's machine where the phone can (sc-12455): written whole, as the plane would frame it.
            val sealer = sealing()?.takeIf { !resume }
            val sealed = sealer?.seal(
                OutboxMessage(id = sealedID(key), to = "${item.sessionId}@${item.node}", text = (item.followUpPrefix ?: fallbackPrefix(item)) + words, createdAt = kotlin.time.Instant.fromEpochMilliseconds(now()), ifStatusChangedAt = null),
                emptyList(),
                emptyList(),
            )
            val acted = when (sealed) {
                is Sealing.Sealed -> try {
                    TodoActed.from(client.raw(APIRequest.todoFollowUpSealed(item.id, sealed.sealed, sealedID(key), key)))
                } catch (e: APIError.Conflict) {
                    // Its session has ended, the plane says: resuming takes the words unsealed, so only the person's say-so sends them.
                    if (e.code == "ended") return@async TODO_RESUME_ASK
                    throw e
                }
                // Not listed any more (ended) on a machine sealed to before: the same, the person decides.
                is Sealing.Refused -> return@async if (sealed.why == SaySealer.NO_SESSION) TODO_RESUME_ASK else sealed.why
                is Sealing.TryLater -> return@async TODO_UNREACHED
                Sealing.Clear, null -> client.followUp(item.id, words, key)
            }
            if (acted.taken) null else acted.words ?: "It wasn't sent."
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError.Refused) {
            e.reason
        } catch (e: APIError.Conflict) {
            e.reason
        } catch (_: APIError.Unreachable) {
            TODO_UNREACHED
        } catch (_: Exception) {
            "It wasn't sent. Try again."
        }
    }.await()

    /**
     * Does what the person asked, and answers once the control plane has: null when it was taken (the item has left or
     * moved), [TODO_UNREACHED] when the fleet couldn't be reached (kept, and tried again), else why it wasn't taken.
     * The action is written to the phone before it's sent, and sent from this model's scope.
     */
    suspend fun act(action: TodoAction): String? {
        problems = problems - action.item
        keep(queued.filter { !sameSlot(it, action) } + action)
        inFlight = inFlight + (action.item to action)
        return scope.async {
            val sent = try {
                send(action)
            } finally {
                inFlight = inFlight - action.item
            }
            settle(action, sent)
        }.await()
    }

    /**
     * Done, with the person's note if they wrote one. Done takes its words in the clear, so unless the box's line said
     * they go unsealed (or the phone doesn't seal at all), the words go first as a sealed note and Done goes without
     * them, only once the note was taken (sc-12455, hosted audit on #466). An ended session takes no note: Done carries
     * the words to resume it, so that asks first ([TODO_DONE_RESUME_ASK]) and goes only with `resume`.
     */
    suspend fun done(id: String, note: String?, noteKey: String, resume: Boolean = false): String? {
        val words = note?.trim()?.ifEmpty { null } ?: return act(TodoAction.Done(id))
        if (sealing() == null || noteMark(id) is SealMark.Clear) return act(TodoAction.Done(id, words))
        if (item(id)?.ended == true) return if (resume) act(TodoAction.Done(id, words)) else TODO_DONE_RESUME_ASK
        act(TodoAction.Note(id, words, noteKey))?.let { return it }
        return act(TodoAction.Done(id))
    }

    /**
     * Ticks set here on `limits` items (`node/sessionId` to on) that the list hasn't read back yet, and the ones on their
     * way to the fleet.
     */
    var ticks: Map<String, Boolean> by mutableStateOf(emptyMap())
        private set
    var ticking: Set<String> by mutableStateOf(emptySet())
        private set

    /** Whether a waiting session on a `limits` item is ticked, as the person last left it. */
    fun ticked(waiting: TodoItem.Limits.Waiting): Boolean = ticks[waiting.key] ?: waiting.chosen

    /**
     * Ticks (or unticks) a waiting session on a `limits` item for the overflow account's extra usage (sc-13059). Sent at
     * once and never kept: it spends money. Null when the fleet took it, else why not (and the tick goes back).
     */
    suspend fun tick(item: String, waiting: TodoItem.Limits.Waiting, on: Boolean): String? {
        val key = waiting.key
        ticks = ticks + (key to on)
        ticking = ticking + key
        val why = scope.async {
            try {
                client.raw(APIRequest.todoOverflow(item, waiting.node, waiting.sessionId, on))
                null
            } catch (e: CancellationException) {
                throw e
            } catch (e: APIError) {
                when {
                    e.isTemporary -> "Your fleet couldn't be reached. Try again."
                    e is APIError.Refused && e.reason.isNotBlank() && e.reason.length < 200 -> e.reason
                    else -> "That didn't go through."
                }
            } catch (_: Exception) {
                "That didn't go through."
            } finally {
                ticking = ticking - key
            }
        }.await()
        if (why != null) ticks = ticks - key
        return why
    }

    /** Stops trying to send what's kept for an item: it stays in the list as it was. */
    fun cancel(id: String) {
        keep(queued.filter { it.item != id })
        unreached = unreached - id
    }

    /** What the fleet said lately about an answer (its ended session resumed, or not), and whose: for ten minutes. */
    var note: TodoNote? by mutableStateOf(null)
        private set

    /** The fleet's note about an answer to `id`, from whoever asked it. */
    fun noted(id: String, text: String) {
        val from = list.items.firstOrNull { it.id == id }?.from?.words
        note = TodoNote(from, text, now())
    }

    /** A note about something done for a question that's gone from the list (a withdrawn one's words sent on), by who asked. */
    fun told(from: String?, text: String) {
        note = TodoNote(from, text, now())
    }

    /** The note, while it's fresh. */
    fun freshNote(): TodoNote? = note?.takeIf { now() - it.at < NOTE_SHOWN_MS }

    /** Marks an item finished by another route once that was taken (a question answered): it leaves the list. */
    fun finish(id: String) {
        finished = finished + id
    }

    private fun settle(action: TodoAction, sent: Sent): String? = when (sent) {
        Sent.Taken -> {
            keep(queued.filter { it != action })
            if (queued.none { it.item == action.item }) unreached = unreached - action.item
            applyLocally(action)
            null
        }
        Sent.NoConnection -> {
            unreached = unreached + action.item
            sendQueued()
            TODO_UNREACHED
        }
        is Sent.Refused -> {
            keep(queued.filter { it != action })
            if (queued.none { it.item == action.item }) unreached = unreached - action.item
            problems = problems + (action.item to sent.why)
            sent.why
        }
    }

    private fun applyLocally(action: TodoAction) {
        when (action) {
            is TodoAction.Done -> finished = finished + action.item
            is TodoAction.SnoozeUntil -> snoozes = snoozes + (action.item to TodoItem.Snooze.Until(action.ms))
            is TodoAction.SnoozeForDesk -> snoozes = snoozes + (action.item to TodoItem.Snooze.Desk)
            is TodoAction.Unsnooze -> snoozes = snoozes + (action.item to null)
            is TodoAction.Note -> {}
        }
    }

    private sealed interface Sent {
        data object Taken : Sent
        data class Refused(val why: String) : Sent
        data object NoConnection : Sent
    }

    private suspend fun send(action: TodoAction): Sent = try {
        // A note on an item gone from the list: as good as done, as the plane's 404 says, without its words going.
        if (action is TodoAction.Note && sealing() != null && loaded && list.items.none { it.id == action.item }) return Sent.Taken
        val acted = when (val sealed = if (action is TodoAction.Note) sealNote(action) else null) {
            null, Sealing.Clear -> client.act(action)
            is Sealing.Sealed -> {
                val n = action as TodoAction.Note
                TodoActed.from(client.raw(APIRequest.todoNoteSealed(n.item, sealed.sealed, sealedID(n.key), n.key)))
            }
            is Sealing.Refused -> return Sent.Refused(sealed.why)
            is Sealing.TryLater -> return Sent.NoConnection
        }
        when {
            // Answered but not taken (a question that changed meanwhile): it stays, saying why.
            !acted.taken -> Sent.Refused(acted.words ?: "That didn't go through.")
            else -> {
                acted.note?.let { noted(action.item, it) }
                Sent.Taken
            }
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        when {
            // Gone already: someone else finished it, or its session withdrew it. As good as done.
            e is APIError.NotFound -> Sent.Taken
            e.isTemporary -> Sent.NoConnection
            e is APIError.Refused && e.reason.isNotBlank() && e.reason.length < 200 -> Sent.Refused(e.reason)
            else -> Sent.Refused("That didn't go through.")
        }
    }

    /**
     * A note sealed to its session's machine (sc-12455), written whole with the plane's framing: [Sealing.Clear] where
     * the phone can't seal and never sealed there, null when there's no sealing at all. Before the list has been read
     * it waits (a note kept from before goes only once the phone knows its item).
     */
    private suspend fun sealNote(note: TodoAction.Note): Sealing? {
        val sealer = sealing() ?: return null
        if (!loaded) return Sealing.TryLater(TODO_UNREACHED)
        val item = list.items.firstOrNull { it.id == note.item } ?: return Sealing.TryLater(TODO_UNREACHED)
        val prefix = item.notePrefix ?: "A note on \"${item.title}\": "
        val message = OutboxMessage(id = sealedID(note.key), to = item.from.session, text = prefix + note.text.trim(), createdAt = kotlin.time.Instant.fromEpochMilliseconds(now()), ifStatusChangedAt = null)
        return sealer.seal(message, emptyList(), emptyList())
    }

    /** A later snooze replaces an earlier one on the same item; notes each go. */
    private fun sameSlot(a: TodoAction, b: TodoAction): Boolean {
        if (a.item != b.item) return false
        val snooze = { x: TodoAction -> x is TodoAction.SnoozeUntil || x is TodoAction.SnoozeForDesk || x is TodoAction.Unsnooze }
        return when {
            snooze(a) && snooze(b) -> true
            a is TodoAction.Note && b is TodoAction.Note -> a.key == b.key
            else -> a::class == b::class
        }
    }

    private fun keep(actions: List<TodoAction>) {
        queued = actions
        store.write(QUEUE, if (actions.isEmpty()) null else JsonArray(actions.map { actionToJson(it) }).toString())
    }

    /** Sends the kept actions, trying again after a wait while any is left. */
    private fun sendQueued() {
        if (sending != null) return
        sending = scope.launch {
            val backoff = SayBackoff()
            while (queued.isNotEmpty()) {
                delay(backoff.next())
                for (action in queued.toList()) {
                    // Cancelled, or being sent from the screen right now.
                    if (action !in queued || inFlight[action.item] == action) continue
                    when (val sent = send(action)) {
                        Sent.NoConnection -> {}
                        else -> settle(action, sent)
                    }
                }
            }
            sending = null
        }
    }

    companion object {
        private const val QUEUE = "todo-actions.json"

        /** Seconds a read waits for a change. */
        private const val WAIT = 50

        /** How many answered items one read takes: the Done list shows the newest of them. */
        private const val DONE_READ = 50

        internal fun actionToJson(action: TodoAction): JsonElement = when (action) {
            is TodoAction.SnoozeUntil -> jsonObjectOf("do" to "snooze".json, "item" to action.item.json, "until" to action.ms.json)
            is TodoAction.SnoozeForDesk -> jsonObjectOf("do" to "desk".json, "item" to action.item.json)
            is TodoAction.Unsnooze -> jsonObjectOf("do" to "unsnooze".json, "item" to action.item.json)
            is TodoAction.Note -> jsonObjectOf("do" to "note".json, "item" to action.item.json, "text" to action.text.json, "key" to action.key.json)
            is TodoAction.Done -> jsonObjectOf("do" to "done".json, "item" to action.item.json, "text" to action.text.json)
        }

        internal fun actionFromJson(json: JsonElement): TodoAction? = lenient {
            val o = json.asObject()
            val item = o.required("item") { it.asString() }
            when (o.required("do") { it.asString() }) {
                "snooze" -> TodoAction.SnoozeUntil(item, o.required("until") { it.asLong() })
                "desk" -> TodoAction.SnoozeForDesk(item)
                "unsnooze" -> TodoAction.Unsnooze(item)
                "note" -> TodoAction.Note(item, o.required("text") { it.asString() }, o.required("key") { it.asString() })
                "done" -> TodoAction.Done(item, o.optional("text") { it.asString() })
                else -> null
            }
        }
    }
}

/** What the fleet said about an answer, who it was for, and when (ms). */
data class TodoNote(val from: String?, val text: String, val at: Long) {
    /** One line: "docs on server: …". */
    val line: String get() = if (from != null) "$from: $text" else text
}

/** How long the fleet's note about an answer stays shown, as a conversation shows it. */
private const val NOTE_SHOWN_MS = 10 * 60 * 1000L

/** The message ID a sealed note or follow-up goes under: the same for every try of it, so the node takes it once. */
internal fun sealedID(key: String): String = "todo-$key".take(64)

/** What a follow-up's words follow when the plane didn't say: its kind and title. */
private fun fallbackPrefix(item: DoneItem): String = "A follow-up on \"${item.heading}\": "
