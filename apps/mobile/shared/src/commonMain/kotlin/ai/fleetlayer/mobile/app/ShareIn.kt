package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.Transport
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
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement

/**
 * What the share sheet needs from the app, kept where both can read it (an App Group's folder on iOS): each fleet the
 * phone is signed in to, its sessions as last heard, and the one opened last. The app writes it ([Handoff.keep]); the
 * share sheet reads it to show the list at once, before the fleet answers.
 */
data class Handoff(val fleets: List<HandoffFleet> = emptyList()) {
    fun toJson(): JsonElement = jsonObjectOf("fleets" to JsonArray(fleets.map { it.toJson() }))

    /** This one with a fleet's entry replaced (or added), the others kept as they were. */
    fun with(fleet: HandoffFleet): Handoff =
        Handoff(fleets.filter { it.account.id != fleet.account.id || it.account.address != fleet.account.address } + fleet)

    /** Only the fleets still signed in to. */
    fun keeping(accounts: List<Account>): Handoff = Handoff(fleets.filter { f -> accounts.any { it.id == f.account.id && it.address == f.account.address } })

    companion object {
        const val FILE = "share.json"

        fun read(folder: Folder): Handoff = folder.read(FILE)?.let { bytes ->
            runCatching { fromJson(Json.parseToJsonElement(bytes.decodeToString())) }.getOrNull()
        } ?: Handoff()

        fun fromJson(json: JsonElement): Handoff =
            Handoff(json.asObject().optional("fleets") { (it as JsonArray).mapNotNull { f -> runCatching { HandoffFleet.fromJson(f) }.getOrNull() } } ?: emptyList())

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
data class HandoffSession(val address: String, val name: String, val node: String, val status: String? = null) {
    fun toJson(): JsonElement = jsonObjectOf("address" to address.json, "name" to name.json, "node" to node.json, "status" to status.json)

    companion object {
        fun of(session: Session) = HandoffSession(session.address, session.name, session.node, session.status.raw)

        fun fromJson(json: JsonElement): HandoffSession {
            val o = json.asObject()
            return HandoffSession(
                address = o.required("address") { it.asString() },
                name = o.required("name") { it.asString() },
                node = o.required("node") { it.asString() },
                status = o.optional("status") { it.asString() },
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
        sessions = order(running.map(HandoffSession::of), shown.last)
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
        return when (val outcome = client.say(message, images)) {
            SendOutcome.Sent -> {
                state = ShareState.Sent
                true
            }
            SendOutcome.NoAnswer -> failed("Couldn't reach ${shown.account.host}. Try again.")
            is SendOutcome.TryLater -> failed(outcome.why ?: "The session can't take it now. Try again.")
            is SendOutcome.Refused -> failed(outcome.why)
            else -> failed(outcome.description)
        }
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
    data class Failed(val why: String) : ShareState
}
