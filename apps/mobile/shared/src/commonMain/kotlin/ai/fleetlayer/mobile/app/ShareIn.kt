package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.AttachLimits
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.SealedSays
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.Node
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.SentAnyway
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.HexColour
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
import ai.fleetlayer.mobile.core.asInt
import ai.fleetlayer.mobile.core.asList
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.fileSize
import ai.fleetlayer.mobile.core.pictureFileName
import ai.fleetlayer.mobile.core.pictureLike
import ai.fleetlayer.mobile.core.sayFileName
import ai.fleetlayer.mobile.core.json
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.optional
import ai.fleetlayer.mobile.core.required
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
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
data class HandoffFleet(
    val account: Account,
    val sessions: List<HandoffSession>,
    val last: String? = null,
    /**
     * Who seals what the share sheet sends to this fleet: the approver key's ID and the sign-in service, as the app's
     * enrolment has them (sc-12541). Neither is a secret: the key itself stays in the Secure Enclave. Null when this
     * phone doesn't approve for the fleet, and then the share sheet sends in the clear.
     */
    val sealing: HandoffSealing? = null,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "id" to account.id.json,
        "address" to account.address.json,
        "handle" to account.handle.json,
        "pins" to Pins.json(account.pins),
        "sessions" to JsonArray(sessions.map { it.toJson() }),
        "last" to last.json,
        "sealing" to sealing?.let { jsonObjectOf("keyID" to it.keyID.json, "issuer" to it.issuer.json) },
    )

    companion object {
        fun fromJson(json: JsonElement): HandoffFleet {
            val o = json.asObject()
            return HandoffFleet(
                account = Account(
                    id = o.required("id") { it.asString() },
                    address = o.required("address") { it.asString() },
                    handle = o.optional("handle") { it.asString() } ?: "",
                    pins = Pins.read(o),
                ),
                sessions = o.optional("sessions") { (it as JsonArray).mapNotNull { s -> runCatching { HandoffSession.fromJson(s) }.getOrNull() } } ?: emptyList(),
                last = o.optional("last") { it.asString() },
                sealing = o.optional("sealing") { j ->
                    runCatching {
                        val x = j.asObject()
                        HandoffSealing(x.required("keyID") { it.asString() }, x.optional("issuer") { it.asString() })
                    }.getOrNull()
                },
            )
        }
    }
}

/** The approver key's ID and the fleet's sign-in service, for the share sheet to seal as the app does ([SealingAs]). */
data class HandoffSealing(val keyID: String, val issuer: String?)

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
 * Something another app shared, or the person picked: its name when it came with one, its bytes (null when it's over
 * what can be read, so it was never read), and how many bytes it is. `image`: the platform said it's a picture (the
 * photo library, the camera, a share of an image).
 */
class SharedItem(val name: String?, val bytes: ByteArray?, val size: Long, val image: Boolean = false) {
    /**
     * Whether it's a picture: by what the platform said or by its first bytes. A picture is always drawn afresh, or
     * refused when it can't be: never sent as it is, with its metadata.
     */
    val picture: Boolean get() = image || bytes?.let(::pictureLike) == true
}

/**
 * The share sheet: pictures and files (and words, if the person adds some) from another app, sent to a session the person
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
    /**
     * Seals what's sent to a fleet's sessions, as the app does, where this share sheet can (sc-12541): given the fleet
     * and where each address goes. Null for a fleet it can't seal for: then it goes in the clear, or waits for the app
     * when its machine takes only sealed messages.
     */
    private val sealingFor: (HandoffFleet, (String) -> SealTarget?) -> SaySealing? = { _, _ -> null },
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

    /** The machines as the fleet last answered, for which take sealed messages. */
    private var liveNodes: List<Node> = emptyList()

    /** The sealer for the fleet shown, made once for it. */
    private var sealer: Pair<HandoffFleet, SaySealing?>? = null

    private fun sealing(fleet: HandoffFleet): SaySealing? =
        sealer?.takeIf { it.first == fleet }?.second ?: sealingFor(fleet, ::sealTarget).also { sealer = fleet to it }

    /** Where a message to `to` goes, as the fleet last answered; null when it isn't listed. */
    private fun sealTarget(to: String): SealTarget? {
        val session = live[to] ?: live.values.firstOrNull { "${it.sessionId}@${it.node}" == to } ?: return null
        val node = liveNodes.firstOrNull { it.name == session.node }
        return SealTarget(session.node, session.sessionId, node?.linkCapabilities?.contains(SealedSays.CAPABILITY) == true)
    }

    fun show(next: HandoffFleet) {
        if (next == fleet) return
        fleet = next
        live = emptyMap()
        liveNodes = emptyList()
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
        liveNodes = answer.nodes
        val now = DisplayClock.now
        sessions = order(running.map { HandoffSession.of(it, now) }, shown.last)
        if (chosen == null || sessions.none { it.address == chosen }) chosen = sessions.firstOrNull()?.address
    }

    /**
     * The message last tried, with what goes with it: Send again sends it under the same ID while its words, session
     * and items are the same, so the control plane never types it twice, and Send anyway names it.
     */
    private var tried: Tried? = null

    private class Tried(
        val fleet: HandoffFleet,
        val text: String,
        val items: List<SharedItem>,
        val message: OutboxMessage,
        val shared: SharedMessage,
        val images: List<SayImage>,
        val files: List<SayFile>,
        val kept: List<SharedFile>,
    )

    /** Where what was typed is left for the app's draft when it isn't sent, under one name for this sheet. */
    private val draftID = OutboxMessage.newID()

    /**
     * Whether the chosen session takes files, so a message past the limit can go as one (sc-10565). A session the fleet
     * hasn't answered for yet is taken to: the fleet checks the file when it goes.
     */
    val takesFiles: Boolean
        get() = chosen?.let { live[it] }?.let { AttachLimits.of(it, it.takesPictures != false).files > 0 } ?: true

    /** Sends `text` and what was shared to the chosen session. True once the fleet has it, or the app will send it. */
    suspend fun send(text: String, items: List<SharedItem>): Boolean {
        val shown = fleet ?: return false
        val to = chosen ?: return false
        val client = client(shown) ?: return failed("Sign in to ${shown.account.host} in Fleetlayer first.", text)
        state = ShareState.Sending
        val again = tried?.takeIf { it.fleet == shown && it.message.to == to && it.text == text && it.items == items }
        val attempt = again ?: build(shown, to, text, items) ?: return false
        tried = attempt
        // Sealed where the machine and this phone can (sc-12541); the fleet's word on the machines comes first.
        if (live.isEmpty()) refresh()
        val sealing = sealing(shown)
        val sealed = sealing?.seal(attempt.message, attempt.images, attempt.files) ?: Sealing.Clear
        // A machine that takes sealed messages never gets one in the clear from here: the share sheet can't ask the
        // person, as the app does. It waits for the app, which seals it (or says why it can't) and sends it.
        if (sealed !is Sealing.Sealed && sealTarget(to)?.takesSealed == true) {
            val why = (sealed as? Sealing.TryLater)?.why ?: SEALED_BY_APP
            return queue(attempt, why) ?: failed(SaySealer.CANT_SEAL, text, keep = true)
        }
        val outcome = when (sealed) {
            is Sealing.Sealed -> client.say(attempt.message, sealed = sealed.sealed)
            Sealing.Clear -> client.say(attempt.message, attempt.images, attempt.files)
            // Sealed to before, and the machine isn't listed as taking sealed messages now: never in the clear.
            is Sealing.Refused -> return queue(attempt, SEALED_BY_APP) ?: failed(sealed.why, text, keep = true)
            is Sealing.TryLater -> return queue(attempt, sealed.why) ?: failed(sealed.why, text, keep = true)
        }
        // The fleet didn't say where it was going (no answer before it went), and the machine turned it away in the
        // clear: it may take only sealed messages, so the app tries, and says why if it can't.
        if (outcome is SendOutcome.Refused && sealed == Sealing.Clear && sealing != null && sealTarget(to) == null) {
            return queue(attempt, SEALED_BY_APP) ?: failed(outcome.why, text)
        }
        return when (outcome) {
            is SendOutcome.Sent -> sent(attempt)
            // As the chat does: kept to go again, here by the app, which takes it from the App Group when it next runs.
            // The same ID goes again, so a try the control plane already holds isn't typed twice.
            SendOutcome.NoAnswer -> queue(attempt, "Couldn't reach ${shown.account.host}", unanswered = true)
                ?: failed("Couldn't reach ${shown.account.host}. Try again.", text, keep = true)
            // The control plane can still find out whether it went: the app asks again under the same ID (sc-10645).
            is SendOutcome.OutcomeUnknown -> if (outcome.askAgain) {
                queue(attempt, SendOutcome.CHECKING, unanswered = true)
                    ?: failed("It may have gone already: look in the session before sending it again.", text, keep = true)
            } else {
                queue(attempt, outcome.why?.let { "$it: it may have gone already" } ?: "It may have gone already", unanswered = true)
                    ?: failed("It may have gone already: look in the session before sending it again.", text, keep = true)
            }
            is SendOutcome.TryLater -> queue(attempt, outcome.why, left = outcome.left)
                ?: failed(outcome.why ?: "The session can't take it now. Try again.", text, keep = true)
            // Its words are in the session's input box, not entered: Send anyway enters them.
            is SendOutcome.LeftGone -> if (outcome.inBox) held(outcome.why) else failed(outcome.why, text)
            is SendOutcome.Refused -> failed(outcome.why, text)
            SendOutcome.MovedOn -> failed("The session moved on. Send it again if it still fits.", text)
        }
    }

    /**
     * Enters what the session's input box holds of the message held there ([ShareState.Held]). True once it's sent.
     * The box emptied in the meantime (sent or cleared at the terminal) leaves it to the person to send again.
     */
    suspend fun sendAnyway(): Boolean {
        val attempt = tried ?: return false
        val held = state as? ShareState.Held ?: return false
        val client = client(attempt.fleet) ?: return failed("Sign in to ${attempt.fleet.account.host} in Fleetlayer first.", attempt.text)
        state = ShareState.Sending
        val answer = try {
            client.sendAnyway(attempt.message.to, attempt.message.id)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            state = held.copy(why = "Couldn't reach ${attempt.fleet.account.host}. Try again.")
            return false
        }
        return when (answer) {
            is SentAnyway.Sent -> sent(attempt)
            SentAnyway.Gone, SentAnyway.Nothing -> {
                // Not known to be sent: a new try goes under a new ID.
                tried = null
                failed("The session's input box is empty now: it was sent or cleared there. Look before sending it again.", attempt.text)
            }
            is SentAnyway.NotYet -> {
                state = ShareState.Held(answer.why ?: "Not now: try again in a moment.")
                false
            }
        }
    }

    /**
     * The person closed the sheet while a try had no answer yet: it's left for the app under the same ID, so whatever
     * the control plane makes of this try, the app's says the same and nothing is typed twice. False when there's
     * nothing in flight or nowhere to leave it.
     */
    fun leaveWaiting(): Boolean {
        if (state != ShareState.Sending) return false
        val attempt = tried ?: return false
        return queue(attempt, "No answer yet", unanswered = true) == true
    }

    /**
     * What's typed, kept as the app's draft for the chosen session once a try didn't go: closing the sheet then never
     * loses it. Cancelling before any try is the person's choice to drop it.
     */
    fun keepDraft(text: String) {
        val folder = sentFolder ?: return
        val to = chosen ?: return
        val shown = fleet ?: return
        if (text.isBlank() || state !is ShareState.Failed) return
        SharedMessage(shown.account, draftID, to, text, Clock.System.now(), draft = true).leave(folder, emptyList())
    }

    private fun sent(attempt: Tried): Boolean {
        sentFolder?.let {
            attempt.shared.leave(it, attempt.images)
            it.remove("$draftID.json")
        }
        tried = null
        state = ShareState.Sent
        return true
    }

    private fun held(why: String): Boolean {
        sentFolder?.remove("$draftID.json")
        state = ShareState.Held(why)
        return false
    }

    /** The message for `text` and `items` to `to`, checked against what the session takes; null (and why) when it can't go. */
    private suspend fun build(shown: HandoffFleet, to: String, text: String, items: List<SharedItem>): Tried? {
        val session = live[to]
        // A session the fleet hasn't answered for yet: what every node takes, and files left for the fleet to check.
        val limits = session?.let { AttachLimits.of(it, it.takesPictures != false) }
            ?: AttachLimits.UNKNOWN.copy(files = SayFile.MOST, total = SayImage.MAX_TOTAL)
        fun no(why: String): Tried? {
            failed(why, text)
            return null
        }
        val (pictures, others) = items.partition { it.picture && limits.pictures > 0 }
        others.firstOrNull { it.bytes == null || it.size > limits.fileBytes }?.let {
            return no("${it.name?.let(::sayFileName) ?: "One of these files"} is too big to send: at most ${fileSize(limits.fileBytes.toLong())} a file.")
        }
        if (others.isNotEmpty() && limits.files == 0) {
            return no(if (limits.pictures > 0) "This session takes pictures, not other files." else "This session takes words only.")
        }
        if (pictures.size > limits.pictures) {
            return no(if (limits.pictures == 1) "This session takes one picture at a time." else "This session takes up to ${limits.pictures} pictures at a time.")
        }
        if (others.size > limits.files) {
            return no(if (limits.files == 1) "This session takes one file at a time." else "This session takes up to ${limits.files} files at a time.")
        }
        // Each file's name and the bytes that go.
        val kept = mutableListOf<SharedFile>()
        for (item in others) {
            val bytes = item.bytes ?: return no("${item.name?.let(::sayFileName) ?: "One of these files"} is too big to send.")
            // A picture to a session that takes files but not pictures is still drawn afresh, so its metadata stays here.
            val (name, sent) = if (item.picture) pictureFileName(item.name) to shrink(bytes, limits.fileBytes) else (item.name ?: "file") to bytes
            val safe = sayFileName(name)
            if (sent == null || safe == null) return no("${item.name?.let(::sayFileName) ?: "One of these files"} can't be sent.")
            kept += SharedFile(safe, sent.size, sent)
        }
        val files = kept.map { SayFile.from(it.name, it.bytes!!) ?: return no("${it.name} can't be sent.") }
        val room = limits.total - kept.sumOf { it.size }
        val each = minOf(limits.pictureBytes, room / maxOf(1, pictures.size))
        if (room < 0 || (pictures.isNotEmpty() && each <= 0)) {
            return no("These come to over ${fileSize(limits.total.toLong())} together: send some in another message.")
        }
        val images = pictures.map { item ->
            val bytes = item.bytes ?: return no("One of these pictures is too big to read here.")
            shrink(bytes, each)?.let(SayImage::from) ?: return no("One of these pictures can't be sent.")
        }
        val message = OutboxMessage(
            id = OutboxMessage.newID(), to = to, text = Sayable.normal(text), createdAt = Clock.System.now(), ifStatusChangedAt = null,
            images = images.indices.map { "shared-$it" }.ifEmpty { null },
        )
        // Named under the message; the bytes stay with it only while it waits to go.
        val shared = SharedMessage(shown.account, message.id, to, message.text, message.createdAt, files = kept.map { it.copy(bytes = null) })
        return Tried(shown, text, items, message, shared, images, files, kept)
    }

    /** Leaves the message for the app to send once the session can take it; null when there's nowhere to leave it. */
    private fun queue(attempt: Tried, why: String?, unanswered: Boolean = false, left: Boolean = false): Boolean? {
        val folder = sentFolder ?: return null
        val queued = attempt.shared.copy(files = attempt.kept, queued = true, waiting = why, unanswered = unanswered, left = left)
        if (!queued.leave(folder, attempt.images)) return null
        folder.remove("$draftID.json")
        tried = null
        state = ShareState.Queued(why)
        return true
    }

    /**
     * Says why it didn't go. `keep`: the same message may still be held by the control plane, so a try again goes under
     * its ID; otherwise the next try is a new message. What was typed is kept as the app's draft meanwhile.
     */
    private fun failed(why: String, text: String = "", keep: Boolean = false): Boolean {
        if (!keep) tried = null
        state = ShareState.Failed(why)
        keepDraft(text)
        return false
    }

    private fun client(fleet: HandoffFleet): Client<Transport>? {
        val token = tokens.token(fleet.account.tokenName) ?: return null
        return Client(transport(Endpoint(fleet.account.address, token, fleet.account.pins)))
    }

    companion object {
        /** Why a message waits for the app to seal it: said after "Not delivered yet: ". */
        const val SEALED_BY_APP = "the app seals it first"

        fun order(sessions: List<HandoffSession>, last: String?): List<HandoffSession> {
            fun rank(s: HandoffSession): Int = when {
                s.address == last -> 0
                s.shownMark == StatusMark.NEEDS_YOU -> 1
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
    /** `icon`: the session's own (or the one a rule gives it), `picture` a saved picture's bytes; else its [initials]. */
    fun opened(fleet: Account, session: HandoffSession, icon: SessionIcon? = null, picture: ByteArray? = null)

    fun forget(fleet: Account)
}

/**
 * One or two letters for a name with no icon: the first letters of its first two words. "fleetlayer" is F,
 * "Fleetlayer mobile" FM.
 */
fun initials(name: String): String {
    val words = name.split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() }
    if (words.isEmpty()) return name.trim().take(1).uppercase()
    return words.take(2).joinToString("") { it.substring(0, if (it[0].isHighSurrogate() && it.length > 1) 2 else 1) }.uppercase()
}

/**
 * A share suggestion's picture when the session has no saved picture: its icon's colour (or one its name always gets),
 * dark or light ink on it, and its icon's glyph (`glyph`) or one or two characters: its icon's own, else its [initials].
 */
data class SuggestionArt(val fill: HexColour.Rgb, val ink: HexColour.Rgb, val text: String, val glyph: Boolean) {
    companion object {
        /** iOS's own colours, one per name, so a session keeps its colour from one share to the next. */
        private val fills = listOf("#0A84FF", "#30B0C7", "#34C759", "#5856D6", "#AF52DE", "#FF2D55", "#FF9500", "#A2845E")
            .map { HexColour.parse(it)!! }

        /** `glyphs`: an icon's character in the icon font by its name, null when this version doesn't carry it. */
        fun of(name: String, icon: SessionIcon?, glyphs: (String) -> String?): SuggestionArt {
            val fill = (icon?.colour ?: fills[name.fold(0) { h, c -> (h * 31 + c.code) and 0x7fffffff } % fills.size]).rgb
            val light = 0.299 * fill.red + 0.587 * fill.green + 0.114 * fill.blue > 0.6
            val ink = if (light) HexColour.Rgb(0.1, 0.1, 0.1) else HexColour.Rgb(1.0, 1.0, 1.0)
            icon?.icon?.let(glyphs)?.let { return SuggestionArt(fill, ink, it, glyph = true) }
            val text = icon?.text?.takeIf { it.isNotBlank() } ?: initials(name)
            return SuggestionArt(fill, ink, text, glyph = false)
        }
    }
}

sealed interface ShareState {
    data object Ready : ShareState
    data object Sending : ShareState
    data object Sent : ShareState

    /** Not delivered yet: left for the app, which sends it as it sends its own waiting messages. With why, if known. */
    data class Queued(val why: String?) : ShareState
    data class Failed(val why: String) : ShareState

    /** Its words are in the session's input box, not entered (a long first line, someone else's typing): with why. */
    data class Held(val why: String) : ShareState
}

/** A file that went with a shared message, or waits to: its name, its size, and its bytes while it waits. */
data class SharedFile(val name: String, val size: Int, val bytes: ByteArray? = null) {
    override fun equals(other: Any?): Boolean =
        other is SharedFile && other.name == name && other.size == size && (other.bytes?.contentEquals(bytes ?: return false) ?: (bytes == null))

    override fun hashCode(): Int = name.hashCode() * 31 + size
}

/**
 * A message the share sheet sent, left in the App Group's folder until the app takes it ([take]): the app keeps it
 * as one of its own sent messages, so the conversation shows its pictures over the session's copy, as it does for a
 * message sent from the app. Its pictures are files beside it, `<id>-<n>`, and a queued one's files `<id>-f<n>`.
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
    /** Its files: names and sizes, and the bytes of a queued one's, to go when the app sends it. */
    val files: List<SharedFile> = emptyList(),
    /** Not sent: what was typed, for the app's draft in that session. */
    val draft: Boolean = false,
) {

    fun toJson(): JsonElement = jsonObjectOf(
        "fleet" to account.id.json,
        "address" to account.address.json,
        "handle" to account.handle.json,
        "pins" to Pins.json(account.pins),
        "id" to id.json,
        "to" to to.json,
        "text" to text.json,
        "at" to at.toString().json,
        "queued" to (if (queued) JsonPrimitive(true) else null),
        "waiting" to waiting?.json,
        "unanswered" to (if (unanswered) JsonPrimitive(true) else null),
        "left" to (if (left) JsonPrimitive(true) else null),
        "draft" to (if (draft) JsonPrimitive(true) else null),
        "files" to files.takeIf { it.isNotEmpty() }?.let { list -> JsonArray(list.map { jsonObjectOf("name" to it.name.json, "size" to JsonPrimitive(it.size)) }) },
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
        files.forEachIndexed { n, file ->
            if (file.bytes != null && !folder.write("$id-f$n", file.bytes)) return false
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
                        Account(o.required("fleet") { it.asString() }, o.required("address") { it.asString() }, o.required("handle") { it.asString() }, Pins.read(o)),
                        o.required("id") { it.asString() },
                        o.required("to") { it.asString() },
                        o.required("text") { it.asString() },
                        Instant.parse(o.required("at") { it.asString() }),
                        queued = o.optional("queued") { it.asBoolean() } ?: false,
                        waiting = o.optional("waiting") { it.asString() },
                        unanswered = o.optional("unanswered") { it.asBoolean() } ?: false,
                        left = o.optional("left") { it.asBoolean() } ?: false,
                        draft = o.optional("draft") { it.asBoolean() } ?: false,
                        files = o.optional("files") { list ->
                            list.asList { f ->
                                val file = f.asObject()
                                SharedFile(file.required("name") { it.asString() }, file.required("size") { it.asInt() })
                            }
                        } ?: emptyList(),
                    )
                }
                if (message != null && (message.account.id != account.id || message.account.address != account.address)) continue
                val stem = "${name.removeSuffix(".json")}-"
                val beside = names.filter { it.startsWith(stem) }
                // Pictures are `<id>-<n>`, files `<id>-f<n>`.
                val pictures = beside.filter { n -> n.substring(stem.length).let { it.isNotEmpty() && it.all(Char::isDigit) } }.sortedBy { it.substring(stem.length).toInt() }
                if (message != null) {
                    val files = message.files.mapIndexed { n, f -> f.copy(bytes = if (message.queued) folder.read("${stem}f$n") else null) }
                    out += message.copy(files = files) to pictures.mapNotNull { folder.read(it) }
                }
                for (other in beside) folder.remove(other)
                folder.remove(name)
            }
            return out
        }
    }
}
