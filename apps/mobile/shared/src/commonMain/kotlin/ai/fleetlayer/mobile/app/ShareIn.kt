package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.find
import ai.fleetlayer.mobile.core.fold
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.statusMark
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.asBoolean
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.required
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.time.Clock
import kotlin.time.Instant
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * What the share sheet needs from the app, kept where both can read it (an App Group's folder on iOS): each fleet the
 * phone is signed in to, its sessions as last heard, and the one opened last. The app writes it ([Handoff.keep]); the
 * share sheet reads it to show the list at once, before the fleet answers.
 */
data class Handoff(
    val fleets: List<HandoffFleet> = emptyList(),
    /** How the person has the status marks drawn (their colours, pulse or dot), so the share sheet's look like the app's. */
    val look: ViewSettings? = null,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "fleets" to JsonArray(fleets.map { it.toJson() }),
        "look" to look?.let { jsonObjectOf("working" to JsonPrimitive(it.working.raw), "colours" to it.colours.toJson(), "still" to JsonPrimitive(it.still)) },
    )

    /** This one with a fleet's entry replaced (or added), the others kept as they were. */
    fun with(fleet: HandoffFleet): Handoff =
        copy(fleets = fleets.filter { it.account.id != fleet.account.id || it.account.address != fleet.account.address } + fleet)

    /** Only the fleets still signed in to. */
    fun keeping(accounts: List<Account>): Handoff = copy(fleets = fleets.filter { f -> accounts.any { it.id == f.account.id && it.address == f.account.address } })

    companion object {
        const val FILE = "share.json"

        fun read(folder: Folder): Handoff = folder.read(FILE)?.let { bytes ->
            runCatching { fromJson(Json.parseToJsonElement(bytes.decodeToString())) }.getOrNull()
        } ?: Handoff()

        fun fromJson(json: JsonElement): Handoff {
            val o = json.asObject()
            return Handoff(
                fleets = o.optional("fleets") { (it as JsonArray).mapNotNull { f -> runCatching { HandoffFleet.fromJson(f) }.getOrNull() } } ?: emptyList(),
                // Read as settings: the fields it doesn't carry keep their defaults.
                look = lenient { o.optional("look") { ViewSettings.fromJson(it) } },
            )
        }

        /** Writes `handoff` to `folder`, nothing when it's what's there already. */
        fun keep(folder: Folder, handoff: Handoff) {
            val bytes = handoff.toJson().toString().encodeToByteArray()
            if (folder.read(FILE)?.contentEquals(bytes) == true) return
            folder.write(FILE, bytes)
        }
    }
}

/** One fleet in the [Handoff]: its sessions, most recently opened first is the share sheet's job, and the last one opened. */
data class HandoffFleet(val account: Account, val sessions: List<HandoffSession>, val last: String? = null) {
    fun toJson(): JsonElement = jsonObjectOf(
        "id" to account.id.json,
        "address" to account.address.json,
        "handle" to account.handle.json,
        "sessions" to JsonArray(sessions.map { it.toJson() }),
        "last" to last.json,
    )

    companion object {
        fun fromJson(json: JsonElement): HandoffFleet {
            val o = json.asObject()
            return HandoffFleet(
                account = Account(
                    id = o.required("id") { it.asString() },
                    address = o.required("address") { it.asString() },
                    handle = o.optional("handle") { it.asString() } ?: "",
                ),
                sessions = o.optional("sessions") { (it as JsonArray).mapNotNull { s -> runCatching { HandoffSession.fromJson(s) }.getOrNull() } } ?: emptyList(),
                last = o.optional("last") { it.asString() },
            )
        }
    }
}

/** A session as the share sheet lists it: where messages go, its name and machine, and whether it needs the person. */
data class HandoffSession(
    val address: String,
    val name: String,
    val node: String,
    val status: String? = null,
    /** Its mark in the app's list (unread, read, muted…), as it was when written. */
    val mark: StatusMark? = null,
) {
    fun toJson(): JsonElement =
        jsonObjectOf("address" to address.json, "name" to name.json, "node" to node.json, "status" to status.json, "mark" to mark?.raw.json)

    /** The mark to draw: the one written, or what the status alone says. */
    val shownMark: StatusMark
        get() = mark ?: when (status) {
            Status.BLOCKED.raw -> StatusMark.NEEDS_YOU
            Status.WORKING.raw -> StatusMark.WORKING
            else -> StatusMark.READ
        }

    companion object {
        /** Without "just finished": it would be out of date by the time the share sheet shows it. */
        fun of(session: Session, now: Instant = DisplayClock.now) =
            HandoffSession(session.address, session.name, session.node, session.status.raw, statusMark(session, now, justFinished = null))

        fun fromJson(json: JsonElement): HandoffSession {
            val o = json.asObject()
            return HandoffSession(
                address = o.required("address") { it.asString() },
                name = o.required("name") { it.asString() },
                node = o.required("node") { it.asString() },
                status = o.optional("status") { it.asString() },
                mark = o.optional("mark") { m -> StatusMark.entries.firstOrNull { it.raw == m.asString() } },
            )
        }
    }
}

/**
 * The share sheet: pictures (and words, if the person adds some) from another app, sent to a session the person
 * picks. The list comes from the [Handoff] at once and from the fleet when it answers; the session opened last in the
 * app, or the one a suggestion named ([suggested]), is picked to start with. Nothing goes until [send].
 */
class ShareIn(
    handoff: Handoff,
    private val tokens: TokenStore,
    private val transport: (Endpoint) -> Transport,
    private val shrink: suspend (ByteArray, Int) -> ByteArray?,
    suggested: String? = null,
    /** Where a message sent from here is left for the app to show in its conversation ([SharedMessage]). */
    private val sentFolder: Folder? = null,
) {
    /** The fleets the phone holds a token for. */
    val fleets: List<HandoffFleet> = handoff.fleets.filter { tokens.token(it.account.tokenName) != null }

    var fleet: HandoffFleet? by mutableStateOf(
        fleets.firstOrNull { f -> suggested != null && f.sessions.any { it.address == suggested } } ?: fleets.firstOrNull(),
    )
        private set

    /** The sessions to pick from: the last one opened first, then those that need the person, then the rest. */
    var sessions: List<HandoffSession> by mutableStateOf(order(fleet?.sessions ?: emptyList(), fleet?.last))
        private set

    /** How the marks are drawn: as the person has them in the app. */
    val look: ViewSettings = handoff.look ?: ViewSettings()

    /** The words in the Filter box: only sessions whose name or machine has them are listed. */
    var filter: String by mutableStateOf("")
        private set

    /** The [sessions] the filter lets through. */
    val listed: List<HandoffSession>
        get() {
            val wanted = filter.trim()
            if (wanted.isEmpty()) return sessions
            val term = fold(wanted).text
            return sessions.filter { fold(it.name).find(term) != null || fold(it.node).find(term) != null }
        }

    /** Filters the list; when the chosen session is filtered out, the first one left is chosen, so Send sends to one shown. */
    fun filter(words: String) {
        filter = words
        val left = listed
        if (left.isNotEmpty() && left.none { it.address == chosen }) chosen = left.first().address
    }

    var chosen: String? by mutableStateOf(suggested ?: fleet?.last?.takeIf { last -> sessions.any { it.address == last } } ?: sessions.firstOrNull()?.address)

    var state: ShareState by mutableStateOf(ShareState.Ready)
        private set

    /** The sessions as the fleet last answered, for what each takes (how many pictures, how big). */
    private var live: Map<String, Session> = emptyMap()

    fun show(next: HandoffFleet) {
        if (next == fleet) return
        fleet = next
        live = emptyMap()
        sessions = order(next.sessions, next.last)
        chosen = next.last?.takeIf { last -> sessions.any { it.address == last } } ?: sessions.firstOrNull()?.address
    }

    /** Asks the fleet for its sessions as they are now. Keeps the list it has when there's no answer. */
    suspend fun refresh() {
        val shown = fleet ?: return
        val client = client(shown) ?: return
        val answer = runCatching { client.fleet() }.getOrNull() ?: return
        if (fleet != shown) return
        val running = answer.sessions.filter { it.running }
        live = running.associateBy { it.address }
        val now = DisplayClock.now
        sessions = order(running.map { HandoffSession.of(it, now) }, shown.last)
        if (chosen == null || sessions.none { it.address == chosen }) chosen = sessions.firstOrNull()?.address
    }

    /** Sends `text` and `pictures` to the chosen session. True once the fleet has it. */
    suspend fun send(text: String, pictures: List<ByteArray>): Boolean {
        val shown = fleet ?: return false
        val to = chosen ?: return false
        val client = client(shown) ?: return failed("Sign in to ${shown.account.host} in Fleetlayer first.")
        state = ShareState.Sending
        val session = live[to]
        val most = session?.mostPictures ?: SayImage.MOST
        if (pictures.size > most) return failed(if (most == 1) "This session takes one picture at a time." else "This session takes up to $most pictures at a time.")
        val each = session?.pictureBytes ?: minOf(SayImage.MAX_BYTES, SayImage.MAX_TOTAL / maxOf(1, pictures.size))
        val images = pictures.map { bytes -> shrink(bytes, each)?.let(SayImage::from) ?: return failed("One of these pictures can't be sent.") }
        val message = OutboxMessage(
            id = OutboxMessage.newID(), to = to, text = Sayable.normal(text), createdAt = Clock.System.now(), ifStatusChangedAt = null,
            images = images.indices.map { "shared-$it" }.ifEmpty { null },
        )
        val shared = SharedMessage(shown.account, message.id, to, message.text, message.createdAt)
        return when (val outcome = client.say(message, images)) {
            SendOutcome.Sent -> {
                sentFolder?.let { shared.leave(it, images) }
                state = ShareState.Sent
                true
            }
            // As the chat does: kept to go again, here by the app, which takes it from the App Group when it next runs.
            // The same ID goes again, so a try the control plane already holds isn't typed twice.
            SendOutcome.NoAnswer -> queue(shared, images, "Couldn't reach ${shown.account.host}", unanswered = true)
                ?: failed("Couldn't reach ${shown.account.host}. Try again.")
            is SendOutcome.TryLater -> queue(shared, images, outcome.why, left = outcome.left)
                ?: failed(outcome.why ?: "The session can't take it now. Try again.")
            is SendOutcome.Refused -> failed(outcome.why)
            is SendOutcome.LeftGone -> failed(outcome.why)
            else -> failed(outcome.description)
        }
    }

    /** Leaves `shared` for the app to send once the session can take it; null when there's nowhere to leave it. */
    private fun queue(shared: SharedMessage, images: List<SayImage>, why: String?, unanswered: Boolean = false, left: Boolean = false): Boolean? {
        val folder = sentFolder ?: return null
        val queued = shared.copy(queued = true, waiting = why, unanswered = unanswered, left = left)
        if (!queued.leave(folder, images)) return null
        state = ShareState.Queued(why)
        return true
    }

    private fun failed(why: String): Boolean {
        state = ShareState.Failed(why)
        return false
    }

    private fun client(fleet: HandoffFleet): Client<Transport>? {
        val token = tokens.token(fleet.account.tokenName) ?: return null
        return Client(transport(Endpoint(fleet.account.address, token)))
    }

    companion object {
        fun order(sessions: List<HandoffSession>, last: String?): List<HandoffSession> {
            fun rank(s: HandoffSession): Int = when {
                s.address == last -> 0
                s.status == Status.BLOCKED.raw -> 1
                s.status == Status.WORKING.raw -> 2
                else -> 3
            }
            return sessions.withIndex().sortedWith(compareBy({ rank(it.value) }, { it.index })).map { it.value }
        }
    }
}

/**
 * The system's suggestions in its share sheet: the sessions the person opens, offered first when they share something
 * (iOS's donated `INSendMessageIntent`s, Android's sharing shortcuts). A fleet's go when the phone signs out of it.
 */
interface ShareSuggestions {
    fun opened(fleet: Account, session: HandoffSession)

    fun forget(fleet: Account)
}

sealed interface ShareState {
    data object Ready : ShareState
    data object Sending : ShareState
    data object Sent : ShareState

    /** Not delivered yet: left for the app, which sends it as it sends its own waiting messages. With why, if known. */
    data class Queued(val why: String?) : ShareState
    data class Failed(val why: String) : ShareState
}

/**
 * A message the share sheet sent, left in the App Group's folder until the app takes it ([take]): the app keeps it
 * as one of its own sent messages, so the conversation shows its pictures over the session's copy, as it does for a
 * message sent from the app. Its pictures are files beside it, `<id>-<n>`.
 */
data class SharedMessage(
    val account: Account,
    val id: String,
    val to: String,
    val text: String,
    val at: Instant,
    /** Not delivered yet: the app puts it in its outbox, to go as its own waiting messages do. */
    val queued: Boolean = false,
    /** Why the share sheet's try didn't go through, shown under it while it waits. */
    val waiting: String? = null,
    /** The share sheet's try got no answer: the control plane may hold this ID. */
    val unanswered: Boolean = false,
    /** The share sheet's try left its text in the session's input line. */
    val left: Boolean = false,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "fleet" to account.id.json,
        "address" to account.address.json,
        "handle" to account.handle.json,
        "id" to id.json,
        "to" to to.json,
        "text" to text.json,
        "at" to at.toString().json,
        "queued" to (if (queued) JsonPrimitive(true) else null),
        "waiting" to waiting?.json,
        "unanswered" to (if (unanswered) JsonPrimitive(true) else null),
        "left" to (if (left) JsonPrimitive(true) else null),
    )

    /**
     * Leaves this message and its pictures in `folder`. False when it couldn't: a sent one then loses only its
     * pictures over its copy; the share sheet says a queued one wasn't sent.
     */
    fun leave(folder: Folder, images: List<SayImage>): Boolean {
        if (!fileName(id)) return false
        images.forEachIndexed { n, image ->
            val bytes = runCatching { kotlin.io.encoding.Base64.Default.decode(image.data) }.getOrNull() ?: return false
            if (!folder.write("$id-$n", bytes)) return false
        }
        return folder.write("$id.json", toJson().toString().encodeToByteArray())
    }

    companion object {
        /** Every message the share sheet left for `account`, with its pictures, taken out of `folder`. */
        fun take(folder: Folder, account: Account): List<Pair<SharedMessage, List<ByteArray>>> {
            val names = folder.names()
            val out = mutableListOf<Pair<SharedMessage, List<ByteArray>>>()
            for (name in names.filter { it.endsWith(".json") }) {
                val message = lenient {
                    val o = Json.parseToJsonElement(folder.read(name)?.decodeToString() ?: return@lenient null).asObject()
                    SharedMessage(
                        Account(o.required("fleet") { it.asString() }, o.required("address") { it.asString() }, o.required("handle") { it.asString() }),
                        o.required("id") { it.asString() },
                        o.required("to") { it.asString() },
                        o.required("text") { it.asString() },
                        Instant.parse(o.required("at") { it.asString() }),
                        queued = o.optional("queued") { it.asBoolean() } ?: false,
                        waiting = o.optional("waiting") { it.asString() },
                        unanswered = o.optional("unanswered") { it.asBoolean() } ?: false,
                        left = o.optional("left") { it.asBoolean() } ?: false,
                    )
                }
                if (message != null && (message.account.id != account.id || message.account.address != account.address)) continue
                val pictures = names.filter { it.startsWith("${name.removeSuffix(".json")}-") }.sorted()
                if (message != null) out += message to pictures.mapNotNull { folder.read(it) }
                for (picture in pictures) folder.remove(picture)
                folder.remove(name)
            }
            return out
        }
    }
}
