package ai.fleetlayer.mobile.core

import kotlin.time.Clock
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * What the person wrote and the phone hasn't delivered yet.
 *
 * Rules (the design's "offline queue"): messages to one session go in order; each has its own ID, which the control
 * plane remembers, so a retry is never typed twice; one the control plane can't deliver yet is tried again under the
 * same ID, with its reason shown; one whose outcome isn't known, or whose text was left in the session's input line
 * too long, stops for the person to decide and is never sent again or thrown away by itself.
 */
@Serializable(with = OutboxMessage.Serializer::class)
data class OutboxMessage(
    /** The message ID sent to the control plane. */
    val id: String,
    /** `<tab or ID>@<node>`. */
    val to: String,
    val text: String,
    val createdAt: Instant,
    /**
     * No longer sent or set: says carry no condition on the session's state. Kept so an outbox saved by an older
     * version still loads.
     */
    val ifStatusChangedAt: String?,
    val state: State = State.Queued,
    /** Its pictures: the names the app keeps them under on the phone. Their bytes are read when it's sent. */
    val images: List<String>? = null,
    /**
     * A try went out and no answer said what happened to it. Its words stay as they are until one does: the control
     * plane may already hold this ID with them.
     */
    val unanswered: Boolean = false,
    /**
     * Why the last try didn't go through, when trying again later is right ("someone is typing in it"): shown under a
     * message that keeps waiting, so the person isn't left guessing.
     */
    val waiting: String? = null,
    /**
     * The last try left this message's own text in the session's input line (the next try only presses Enter).
     * Deleting it then takes the text back out first.
     */
    val left: Boolean? = null,
    /**
     * The last try was refused because the session's input line holds text Fleetlayer didn't type there: nothing
     * goes until it's sent or cleared, so the chat offers to clear it.
     */
    val inputLine: Boolean? = null,
    /** Its files: the names they go under and are kept under on the phone. Their bytes are read when it's sent. */
    val files: List<OutboxFile>? = null,
    /**
     * When it stopped because its text left in the input line was gone from there (sent or cleared in the terminal):
     * once the session takes a turn after this, or a later message to it goes through, it's settled and leaves.
     */
    val heldAt: Instant? = null,
    /**
     * Stopped with its text still held in the session's input box (sc-10153): someone's text is beside it, or the node
     * couldn't check it. Send anyway presses Enter on the box, Retry sends it again under the same ID.
     */
    val inBox: Boolean? = null,
    /** The fleet listed it as held in the box (`leftSays`): once it isn't, it was dealt with there. */
    val listed: Boolean? = null,
) {
    val isLeftGone: Boolean get() = state == State.Held(Held.LEFT_GONE)

    /** Stopped, and its text is still in the session's input box for Send anyway to enter. */
    val isHeldInBox: Boolean get() = isLeftGone && inBox == true

    enum class Held(val raw: String) {
        /**
         * The session took a turn after this was written. From before says stopped carrying that condition: one saved
         * in this state is simply sent.
         */
        MOVED_ON("movedOn"),

        /**
         * Its text was typed into the session's input line and not entered, and is no longer the control plane's to
         * enter: it waited too long, or was sent or cleared there.
         */
        LEFT_GONE("leftGone"),

        /** It was sent and no answer came back: it may have been typed. */
        OUTCOME_UNKNOWN("outcomeUnknown");

        companion object {
            fun fromJson(json: JsonElement): Held = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: notShaped("not a hold: $raw") }
        }
    }

    sealed interface State {
        data object Queued : State

        data object Sending : State

        data class Held(val why: OutboxMessage.Held) : State

        data class Failed(val why: String) : State

        /** As the iPhone app wrote it: `{"queued":{}}`, `{"held":{"_0":"movedOn"}}`, `{"failed":{"_0":"…"}}`. */
        fun toJson(): JsonElement = when (this) {
            Queued -> jsonObjectOf("queued" to JsonObject(emptyMap()))
            Sending -> jsonObjectOf("sending" to JsonObject(emptyMap()))
            is Held -> jsonObjectOf("held" to jsonObjectOf("_0" to JsonPrimitive(why.raw)))
            is Failed -> jsonObjectOf("failed" to jsonObjectOf("_0" to why.json))
        }

        companion object {
            /** One key, naming the state; anything else doesn't read. */
            fun fromJson(json: JsonElement): State {
                val o = json.asObject()
                if (o.size != 1) notShaped("expected one state")
                val (key, value) = o.entries.first()
                val payload = value.asObject()
                return when (key) {
                    "queued" -> Queued
                    "sending" -> Sending
                    "held" -> Held(payload.required("_0") { OutboxMessage.Held.fromJson(it) })
                    "failed" -> Failed(payload.required("_0") { it.asString() })
                    else -> notShaped("not a state: $key")
                }
            }
        }
    }

    fun toJson(): JsonElement = jsonObjectOf(
        "id" to id.json, "to" to to.json, "text" to text.json, "createdAt" to createdAt.toSavedJson(),
        "ifStatusChangedAt" to ifStatusChangedAt.json, "state" to state.toJson(), "unanswered" to unanswered.json,
        "waiting" to waiting.json, "left" to left.json, "images" to images.json, "inputLine" to inputLine.json,
        "files" to files?.let { list -> JsonArray(list.map { it.toJson() }) },
        "heldAt" to heldAt?.toSavedJson(), "inBox" to inBox?.json, "listed" to listed?.json,
    )

    companion object {
        /** A new message's ID: the phone makes one for each message, and the control plane types each at most once. */
        @OptIn(ExperimentalUuidApi::class)
        fun newID(): String = Uuid.random().toString().lowercase()

        fun fromJson(json: JsonElement): OutboxMessage {
            val o = json.asObject()
            return OutboxMessage(
                id = o.required("id") { it.asString() },
                to = o.required("to") { it.asString() },
                text = o.required("text") { it.asString() },
                createdAt = o.required("createdAt") { it.asSavedTime() },
                ifStatusChangedAt = o.optional("ifStatusChangedAt") { it.asString() },
                state = o.required("state") { State.fromJson(it) },
                unanswered = o.required("unanswered") { it.asBoolean() },
                waiting = o.optional("waiting") { it.asString() },
                left = o.optional("left") { it.asBoolean() },
                images = o.optional("images") { list -> list.asList { it.asString() } },
                inputLine = o.optional("inputLine") { it.asBoolean() },
                files = o.optional("files") { list -> list.asList { OutboxFile.fromJson(it) } },
                heldAt = o.optional("heldAt") { it.asSavedTime() },
                inBox = o.optional("inBox") { it.asBoolean() },
                listed = o.optional("listed") { it.asBoolean() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<OutboxMessage>("ai.fleetlayer.mobile.core.OutboxMessage", { OutboxMessage.fromJson(it) }, { it.toJson() })
}

/**
 * A file going with a message: the name it goes under (made safe, as the agent gets it), the name the app keeps its
 * bytes under on the phone (empty for one only named under a message already delivered), and how many bytes it is.
 */
@Serializable(with = OutboxFile.Serializer::class)
data class OutboxFile(val name: String, val stored: String, val size: Int) {
    fun toJson(): JsonElement = jsonObjectOf("name" to name.json, "stored" to stored.json, "size" to JsonPrimitive(size))

    companion object {
        fun fromJson(json: JsonElement): OutboxFile {
            val o = json.asObject()
            return OutboxFile(
                name = o.required("name") { it.asString() },
                stored = o.required("stored") { it.asString() },
                size = o.required("size") { it.asInt() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<OutboxFile>("ai.fleetlayer.mobile.core.OutboxFile", { OutboxFile.fromJson(it) }, { it.toJson() })
}

/**
 * The pictures and files picked for a session's next message and not sent yet: kept with its draft. A picture is
 * named by the name it's kept under, which is also its [OutboxFile.stored].
 */
data class DraftFiles(val pictures: List<OutboxFile> = emptyList(), val files: List<OutboxFile> = emptyList()) {
    val isEmpty: Boolean get() = pictures.isEmpty() && files.isEmpty()

    /** The names they're kept under on the phone. */
    val stored: List<String> get() = pictures.map { it.stored } + files.map { it.stored }

    /** Their bytes together. */
    val size: Int get() = pictures.sumOf { it.size } + files.sumOf { it.size }

    /** Another draft's after these: one moved onto a session that had its own. */
    operator fun plus(other: DraftFiles) = DraftFiles(pictures + other.pictures, files + other.files)

    fun toJson(): JsonElement = jsonObjectOf(
        "pictures" to JsonArray(pictures.map { it.toJson() }),
        "files" to JsonArray(files.map { it.toJson() }),
    )

    companion object {
        fun fromJson(json: JsonElement): DraftFiles {
            val o = json.asObject()
            return DraftFiles(
                pictures = o.optional("pictures") { list -> list.asList { OutboxFile.fromJson(it) } } ?: emptyList(),
                files = o.optional("files") { list -> list.asList { OutboxFile.fromJson(it) } } ?: emptyList(),
            )
        }
    }
}

/** How one try at sending went. */
sealed interface SendOutcome {
    /** Typed. `first`: messages held in the session's box that were entered ahead of it (`sentFirst`). */
    data class Sent(val first: List<String> = emptyList()) : SendOutcome

    /** The session moved on since it was written (409 `moved_on`). */
    data object MovedOn : SendOutcome

    /**
     * Whether it was typed isn't known: the session's machine took it and didn't answer in time, or its link dropped
     * mid-say, or an earlier try went that way (409 `outcome_unknown`). The control plane never types this ID twice.
     * `askAgain`: a later try of the same ID may find out (sc-10645: the control plane asks the node, which says whether
     * it was typed; the machine was offline or still typing it), so it goes again quietly. Otherwise the person decides.
     * With why, in words, when this try is the one that went unanswered.
     */
    data class OutcomeUnknown(val why: String? = null, val askAgain: Boolean = false) : SendOutcome

    /**
     * Nothing was typed and trying again later is right: the session is working, the node is offline, too many
     * requests. The ID is free again. With the control plane's reason, when it gave one. `left`: this message's own
     * text is in the session's input line, kept for the next try.
     */
    data class TryLater(val why: String?, val left: Boolean = false, val inputLine: Boolean = false) : SendOutcome

    /**
     * Its text was left in the input line and is gone from there, or can't be entered any more (409 `left_gone`): the
     * person decides.
     */
    data class LeftGone(val why: String, val inBox: Boolean = false) : SendOutcome

    /**
     * No answer from the control plane (no connection, a timeout, a proxy's error). It may have the message: the same
     * ID is sent again, and its answer says which.
     */
    data object NoAnswer : SendOutcome

    /** Refused for good (not allowed, no such session, text that can't be said). */
    data class Refused(val why: String) : SendOutcome

    /** How a try's record names it, as the iPhone app wrote it: `tryLater(Optional("working"), left: false)`. */
    val description: String
        get() = when (this) {
            is Sent -> "sent"
            MovedOn -> "movedOn"
            is OutcomeUnknown -> "outcomeUnknown"
            is TryLater -> "tryLater(${why?.let { "Optional(${quoted(it)})" } ?: "nil"}, left: $left)"
            is LeftGone -> "leftGone(${quoted(why)}${if (inBox) ", inBox" else ""})"
            NoAnswer -> "noAnswer"
            is Refused -> "refused(${quoted(why)})"
        }

    companion object {
        /** From the control plane's answer to `POST /v1/sessions/say`. */
        fun from(status: Int, body: ByteArray): SendOutcome {
            val parsed = lenient { readJson(body.decodeToString()) { SayRefusal.fromJson(it) } }
            val text = parsed?.message ?: body.decodeToString()
            return when (status) {
                in 200 until 300 -> Sent(lenient { readJson(body.decodeToString()) { SayDone.fromJson(it) } }?.sentFirst ?: emptyList())
                409 -> when {
                    parsed?.error == "moved_on" -> MovedOn
                    parsed?.error == "outcome_unknown" -> OutcomeUnknown(askAgain = parsed.askAgain == true)
                    parsed?.error == "left_gone" -> LeftGone(text.prefixCharacters(300))
                    // Its text is in the session's input box (beside someone's typing, under a prompt, after the screen
                    // changed, as a pasted block the node can't check): held for the person, whatever the reason, which
                    // is only the why. Send anyway enters what the box holds; Retry sends it again.
                    parsed?.typed == "left" || parsed?.reason == "left_unchecked" -> LeftGone(text.prefixCharacters(300), inBox = true)
                    // Nothing of this one typed: an earlier message is held in the box, and this one waits for it.
                    parsed?.reason == "earlier_left" -> TryLater(EARLIER_LEFT)
                    // Not delivered yet (it's blocked on a prompt, someone is typing in it, the screen changed).
                    else -> TryLater(
                        if (text.isEmpty()) null else text.prefixCharacters(200),
                        left = parsed?.typed == "left",
                        // Someone else's text in the input line (none of this message was typed): the person can clear it.
                        inputLine = parsed?.reason == "typing" && parsed.typed != "left",
                    )
                }
                // The node isn't linked; any other 503 is the control plane restarting (a deploy): no answer yet.
                503 -> if (APIError.saysNodeOffline(body)) TryLater(OFFLINE) else NoAnswer
                429 -> TryLater(null)
                // The node took it and didn't answer in time, or its link dropped (sc-10531): it may have been typed.
                // A proxy's own 504 (no node error in it) is no answer, as before.
                504 -> if (parsed?.code != null) OutcomeUnknown(unanswered(text), askAgain = true) else NoAnswer
                in 500 until 600 -> NoAnswer
                // Typed into the input line, then refused because the line read something else: the text is there and
                // not the control plane's to enter, as with left_gone, so it's held, not failed.
                else -> when {
                    parsed?.reason == "typing" || parsed?.typed == "left" -> LeftGone(text.prefixCharacters(300), inBox = true)
                    parsed?.typed == "none" || parsed?.typed == "taken_back" -> Refused(text)
                    // The node answered with an error that isn't a refusal (a say that timed out on its link, a link
                    // that closed mid-say, a step that failed after typing began): the control plane records its
                    // outcome as unknown (`sends::finish`), and so does the phone, rather than calling it refused. The
                    // next try of the same ID has the control plane ask the node how it went.
                    parsed?.typed != null || (parsed?.code != null && parsed.code !in NOTHING_TYPED) -> OutcomeUnknown(unanswered(text), askAgain = true)
                    else -> Refused(text)
                }
            }
        }

        const val OFFLINE = "its machine is offline"

        /** A message whose outcome the control plane can still find out: it goes again under its ID to ask. */
        const val CHECKING = "checking whether it went"

        /** The node's refusals that typed nothing (`sends::nothing_typed`): the control plane frees the ID. */
        private val NOTHING_TYPED = setOf(-32602L, -32011L, -32012L, -32014L, -32016L, -32010L, -32002L, -32013L, -32601L)

        /** An unanswered try's why, in the person's words. */
        private fun unanswered(text: String): String = when {
            "didn't answer within" in text -> "Its machine didn't answer in time"
            "closed" in text || "went away" in text -> "The link to its machine dropped"
            else -> text.prefixCharacters(200).trimEnd('.')
        }

        const val EARLIER_LEFT = "An earlier message is held in this session's input box. Send it or delete it first."

        private fun quoted(text: String): String =
            "\"" + text.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n").replace("\r", "\\r").replace("\t", "\\t") + "\""
    }
}

/** What a say that went through says: the held messages entered ahead of it. */
private class SayDone(val sentFirst: List<String>?) {
    companion object {
        fun fromJson(json: JsonElement): SayDone = SayDone(json.asObject().optional("sentFirst") { list -> list.asList { it.asString() } })
    }
}

/** What a refused say says: its code, its message, and what was typed. */
private class SayRefusal(
    val error: String?,
    val message: String?,
    val typed: String?,
    val reason: String?,
    val code: Long?,
    val askAgain: Boolean? = null,
) {
    companion object {
        fun fromJson(json: JsonElement): SayRefusal {
            val o = json.asObject()
            val data = o.optional("data") { it.asObject() }
            return SayRefusal(
                error = o.optional("error") { it.asString() },
                message = o.optional("message") { it.asString() },
                typed = data?.optional("typed") { it.asString() },
                reason = data?.optional("reason") { it.asString() },
                code = lenient { o.optional("code") { it.asLong() } },
                askAgain = lenient { o.optional("askAgain") { it.asBoolean() } },
            )
        }
    }
}

/**
 * The messages waiting to go, oldest first.
 *
 * It changes in place, like a value being edited: take a `copy()` before handing it to something that keeps it.
 */
@Serializable(with = Outbox.Serializer::class)
class Outbox private constructor(messages: List<OutboxMessage>) {
    constructor() : this(emptyList())

    /** Oldest first. */
    var messages: List<OutboxMessage> = messages
        private set

    fun copy(): Outbox = Outbox(messages)

    /** Adds `message`, once: two with one ID would never leave (sending one leaves the other waiting behind it). */
    fun enqueue(message: OutboxMessage) {
        if (messages.any { it.id == message.id }) return
        messages = messages + message
    }

    fun pending(to: String): List<OutboxMessage> = messages.filter { it.to == to }

    /**
     * The next message to send to `to`: its oldest still to go, when that one is queued. One being sent keeps the ones
     * behind it waiting, so nothing arrives out of order, and so does one held in the session's input box, which the
     * node takes nothing more past until it's sent or cleared. One stopped any other way (refused, its outcome
     * unknown, its text gone from the box) stays for the person to decide and lets the rest go (sc-10512): the node
     * never types a message beside text already in the box, so nothing lands on top of it.
     */
    fun next(to: String): OutboxMessage? {
        val first = messages.firstOrNull { it.to == to && it.holdsBack } ?: return null
        return if (first.state == OutboxMessage.State.Queued) first else null
    }

    /** Every session with a message ready to go. */
    val ready: List<String>
        get() {
            val seen = HashSet<String>()
            return messages.mapNotNull { m -> if (m.holdsBack && seen.add(m.to) && m.state == OutboxMessage.State.Queued) m.to else null }
        }

    /** Whether this message keeps the later ones to its session waiting ([next]). */
    private val OutboxMessage.holdsBack: Boolean
        get() = state == OutboxMessage.State.Queued || state == OutboxMessage.State.Sending || isHeldInBox ||
            // From before says stopped carrying a condition: an outbox saved then is sent in order once it loads.
            state == OutboxMessage.State.Held(OutboxMessage.Held.MOVED_ON)

    fun sending(id: String) {
        update(id) { it.copy(state = OutboxMessage.State.Sending, unanswered = true) }
    }

    fun record(id: String, outcome: SendOutcome, now: Instant = Clock.System.now()) {
        when (outcome) {
            is SendOutcome.Sent -> {
                // A later message went through: whatever was left in the input line before it is behind the session,
                // entered just ahead of it (`first`) or gone from there.
                val to = messages.firstOrNull { it.id == id }?.to
                messages = messages.filter { it.id != id && it.id !in outcome.first && !(it.to == to && it.isLeftGone) }
            }
            SendOutcome.MovedOn -> update(id) { it.copy(state = OutboxMessage.State.Held(OutboxMessage.Held.MOVED_ON)) }
            // The control plane can still find out (sc-10645): it goes again under the same ID, never typed twice,
            // and its words stay as they were sent.
            is SendOutcome.OutcomeUnknown -> if (outcome.askAgain) {
                update(id) { it.copy(state = OutboxMessage.State.Queued, unanswered = true, waiting = SendOutcome.CHECKING, left = false) }
            } else {
                update(id) { it.copy(state = OutboxMessage.State.Held(OutboxMessage.Held.OUTCOME_UNKNOWN), waiting = outcome.why, left = false) }
            }
            is SendOutcome.TryLater -> update(id) {
                it.copy(
                    state = OutboxMessage.State.Queued, unanswered = false, waiting = outcome.why, left = outcome.left,
                    inputLine = outcome.inputLine.takeIf { b -> b },
                )
            }
            is SendOutcome.LeftGone -> update(id) {
                it.copy(
                    state = OutboxMessage.State.Held(OutboxMessage.Held.LEFT_GONE), waiting = outcome.why, left = false, heldAt = now,
                    inBox = outcome.inBox.takeIf { b -> b },
                )
            }
            // The last reason the fleet gave still stands; with none, that no answer came.
            SendOutcome.NoAnswer -> update(id) { it.copy(state = OutboxMessage.State.Queued, waiting = it.waiting ?: NO_ANSWER) }
            is SendOutcome.Refused -> update(id) { it.copy(state = OutboxMessage.State.Failed(outcome.why)) }
        }
    }

    /**
     * The app was closed while messages were on their way. Each goes again under the same ID, which is typed at most
     * once: the control plane answers that it was sent, or that it can't tell.
     */
    fun recover() {
        messages = messages.map { m ->
            if (m.state == OutboxMessage.State.Sending || m.state == OutboxMessage.State.Held(OutboxMessage.Held.MOVED_ON)) {
                m.copy(state = OutboxMessage.State.Queued)
            } else {
                m
            }
        }
    }

    /**
     * The messages stopped as left and gone that their session has moved past: it took a turn after they stopped
     * (`changedAt`, by session address), so what was in its input line was dealt with there.
     */
    fun settled(changedAt: Map<String, Instant>): List<String> = messages.filter { m ->
        val held = m.heldAt
        val changed = changedAt[m.to]
        m.isLeftGone && m.inBox != true && held != null && changed != null && changed > held
    }.map { it.id }

    /**
     * Follows what the fleet says of the messages stopped in a session's input box (`leftSays`, `resolvedSays`,
     * sc-10153). One entered there leaves (its ID is returned: it was sent). One cleared there, or no longer listed
     * after it was, is gone: the notice offers Send again. One listed is held, for Send anyway.
     */
    fun follow(sessions: List<Session>): List<String> {
        val by = sessions.associateBy { it.address }
        val sent = mutableListOf<String>()
        for (m in messages) {
            if (!m.isLeftGone) continue
            val s = by[m.to] ?: continue
            if (s.leftSays == null && s.resolvedSays == null && m.listed != true) continue
            when {
                s.resolvedSays?.get(m.id) == "sent" -> sent += m.id
                s.resolvedSays?.get(m.id) == "gone" -> gone(m.id)
                s.leftSays?.contains(m.id) == true -> update(m.id) { it.copy(inBox = true, listed = true) }
                m.listed == true -> gone(m.id)
            }
        }
        messages = messages.filter { it.id !in sent }
        return sent
    }

    /** Its text is no longer in the session's input box, and it wasn't sent: Send again (a new ID) or Delete. */
    fun gone(id: String, why: String = GONE) {
        update(id) { it.copy(inBox = null, listed = null, left = false, waiting = why) }
    }

    /** Sent again under the same ID (Retry): the node presses Enter on it, types it again, or says it's gone. */
    fun retry(id: String) {
        update(id) { it.copy(state = OutboxMessage.State.Queued, unanswered = false, waiting = null, inputLine = null, inBox = null, listed = null) }
    }

    /** The input line that held this message up was cleared: it goes on the next try, with nothing more said. */
    fun clearInputLine(id: String) {
        update(id) { it.copy(inputLine = null, waiting = null) }
    }

    /**
     * The person says to send a stopped message again. One whose outcome isn't known, or whose text was left and is
     * gone, goes under a new ID (`newID`), since the old one is never typed again.
     */
    fun sendAnyway(id: String, newID: String) {
        update(id) { m ->
            val stopped = m.state == OutboxMessage.State.Held(OutboxMessage.Held.OUTCOME_UNKNOWN) ||
                m.state == OutboxMessage.State.Held(OutboxMessage.Held.LEFT_GONE)
            m.copy(
                id = if (stopped) newID else m.id, unanswered = false, waiting = null, left = null, inputLine = null, ifStatusChangedAt = null,
                state = OutboxMessage.State.Queued,
            )
        }
    }

    /**
     * How many messages ahead of this one, for the same session, are held in its input box: it waits behind them
     * until they're sent or cleared there.
     */
    fun stoppedAhead(id: String): Int {
        val me = messages.indexOfFirst { it.id == id }
        if (me < 0) return 0
        return messages.subList(0, me).count { m -> m.to == messages[me].to && m.isHeldInBox }
    }

    /** Whether deleting this message must first take its text back out of the session's input line. */
    fun mustWithdraw(id: String): Boolean {
        val m = messages.firstOrNull { it.id == id } ?: return false
        return m.left == true || m.inBox == true || m.state == OutboxMessage.State.Held(OutboxMessage.Held.OUTCOME_UNKNOWN)
    }

    /** Says why a message is still here (a delete that couldn't go through yet). */
    fun note(id: String, why: String) {
        update(id) { it.copy(waiting = why) }
    }

    fun discard(id: String) {
        messages = messages.filter { it.id != id }
    }

    /**
     * Change a message's words while it waits. Not once a try has gone out unanswered: the same ID with other words
     * would be answered as the first ones.
     */
    fun edit(id: String, text: String) {
        update(id) { m -> if (m.unanswered) m else m.copy(text = text) }
    }

    private fun update(id: String, change: (OutboxMessage) -> OutboxMessage) {
        val i = messages.indexOfFirst { it.id == id }
        if (i < 0) return
        messages = messages.toMutableList().also { it[i] = change(it[i]) }
    }

    override fun equals(other: Any?): Boolean = other is Outbox && other.messages == messages

    override fun hashCode(): Int = messages.hashCode()

    override fun toString(): String = "Outbox($messages)"

    fun toJson(): JsonElement = jsonObjectOf("messages" to JsonArray(messages.map { it.toJson() }))

    companion object {
        /** What a stopped message says once its text is gone from the session's input box. */
        const val GONE = "It wasn't sent: its text was cleared from the session's input box."

        /** What a message says while it waits after a try that got no answer from the fleet at all. */
        const val NO_ANSWER = "no answer from your fleet, trying again"

        fun fromJson(json: JsonElement): Outbox =
            // An outbox saved with one ID twice (a shared message taken twice) keeps the first.
            Outbox(json.asObject().required("messages") { list -> list.asList { OutboxMessage.fromJson(it) } }.distinctBy { it.id })
    }

    object Serializer : JsonShapeSerializer<Outbox>("ai.fleetlayer.mobile.core.Outbox", { Outbox.fromJson(it) }, { it.toJson() })
}

/**
 * How long to wait before trying again what the control plane couldn't deliver yet: 2, 5, 10, 30, then every 60
 * seconds.
 */
class SayBackoff {
    var tries: Int = 0
        private set

    fun next(): Duration {
        val waits = listOf(2, 5, 10, 30, 60)
        val wait = waits[minOf(tries, waits.size - 1)].seconds
        tries += 1
        return wait
    }

    override fun equals(other: Any?): Boolean = other is SayBackoff && other.tries == tries

    override fun hashCode(): Int = tries
}

/** What came of taking a message's text back out of a session's input line. */
sealed interface Withdrawn {
    /** Taken out, already gone, or never there: the message can be deleted. */
    data object Clear : Withdrawn

    /** It was delivered after all. */
    data object Delivered : Withdrawn

    /**
     * It was waiting in the session's queue and has been taken out of it: its text, for the person to change. The
     * queue only comes out whole, so `others` are the texts of messages that came out with it and weren't put back:
     * they're said again.
     */
    data class Unqueued(val text: String, val others: List<String>) : Withdrawn

    /**
     * Taken out of the session's input line, where it sat with other messages of the person's that had come out of
     * the queue together: those came out with it (their IDs), and are said again.
     */
    data class TookOut(val with: List<String>) : Withdrawn

    /**
     * Not yet: a try is still running, or a prompt or menu is in the way. The message stays, with the control plane's
     * reason when it gave one, and the person asks again later.
     */
    data class NotYet(val why: String?) : Withdrawn
}

/** What came of Send anyway: Enter pressed on a session's input box holding a stopped message (sc-10153). */
sealed interface SentAnyway {
    /** Entered: these messages (this one, and any held beside it) were sent. */
    data class Sent(val with: List<String>) : SentAnyway

    /** The box was already empty (sent or cleared in the terminal): not sent, so Send again or Delete. */
    data object Gone : SentAnyway

    /** Nothing of it is held there now (its node restarted): not known to be sent, so Send again or Delete. */
    data object Nothing : SentAnyway

    /** Not now: a try is running, or a prompt or menu is in the way. With why, for the person. */
    data class NotYet(val why: String?) : SentAnyway
}
