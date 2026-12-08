package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull

/**
 * The plane's relay for typed-code enrolment (sc-10755, the control plane's `chain_enrolments`): it passes [EnrolMessage]s
 * between the device already on the chain (E) and the new one (N), and decides nothing. N's key goes on the chain only
 * in a link E signs, and N proves it. These are the requests and their answers as plain data; [Enrol] does the rest.
 *
 * - E (its device token): [start] answers [EnrolmentCode], the code the person types on N.
 * - N (no token): [join] answers [EnrolmentJoin], with the `flen_` token N's later calls carry.
 * - Both: [post] one message, [read] the other side's after a sequence number (the plane waits up to 30 s), [end].
 */
object EnrolRelay {
    private const val ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"

    /** The longest reason shown from the plane or the other side (the plane stores at most 300). */
    const val MAX_REASON = 300

    /** The largest message the plane relays. */
    const val MAX_MESSAGE = 8 * 1024

    /** A code as typed, the way the plane reads it: ten base32 characters, case and dashes and spaces ignored. */
    fun normalCode(typed: String): String? {
        val c = typed.filter { it != '-' && it != ' ' }.uppercase()
        return c.takeIf { it.length == 10 && it.all { ch -> ch in ALPHABET } }
    }

    /** A code as shown: `ABCDE-FGHIJ`. */
    fun showCode(code: String): String? = normalCode(code)?.let { "${it.take(5)}-${it.drop(5)}" }

    /** An enrolment's ID as the plane makes it: safe in a path. */
    internal fun idOk(id: String) = id.length in 1..64 && id.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' || it == '-' }

    private fun asNew(token: String?): Map<String, String> = token?.let { mapOf("Authorization" to "Bearer $it") } ?: emptyMap()

    /** E starts one, as the device with its token. */
    fun start(): APIRequest = APIRequest(method = "POST", path = "v1/chains/enrolments")

    /** N joins with the code the person typed; null when it can't be a code. */
    fun join(typed: String): APIRequest? {
        val code = normalCode(typed) ?: return null
        return APIRequest(method = "POST", path = "v1/chains/enrolments/join", body = requestBody(jsonObjectOf("code" to code.json)))
    }

    /** One message from this side: N passes the token its join gave (`newToken`), E passes null (its device token goes). */
    fun post(id: String, message: EnrolMessage, newToken: String? = null): APIRequest? {
        if (!idOk(id)) return null
        val body = requestBody(message.toJson())
        if (body.size > MAX_MESSAGE) return null
        return APIRequest(method = "POST", path = "v1/chains/enrolments/$id/messages", body = body, headers = asNew(newToken))
    }

    /** The other side's messages after `after`, and how it ended if it has. */
    fun read(id: String, after: Long, newToken: String? = null): APIRequest? {
        if (!idOk(id) || after < 0) return null
        return APIRequest(path = "v1/chains/enrolments/$id/messages", query = listOf(QueryItem("after", after.toString())), headers = asNew(newToken))
    }

    /** This side stops. */
    fun end(id: String, newToken: String? = null): APIRequest? =
        if (idOk(id)) APIRequest(method = "DELETE", path = "v1/chains/enrolments/$id", headers = asNew(newToken)) else null

    /**
     * A handle as `Join <handle>'s chain?` may show it: a person's handle (the plane's word, never trusted) that is
     * 64 characters or fewer, has no spaces and hides nothing. Null: show the person's ID instead, or nothing.
     */
    fun handleShown(handle: String?): String? = handle?.takeIf {
        it.length in 1..64 && it.none { c -> c.isWhitespace() } && DeviceChain.shownSafely(it)
    }

    /** A reason from the plane or the other side, shown only when it's short and hides nothing. */
    fun reasonShown(reason: String?): String? = reason?.trim()?.takeIf {
        it.isNotEmpty() && it.characterCount() <= MAX_REASON && DeviceChain.shownSafely(it)
    }

    /**
     * What to tell the person when the plane refused a call: our own words for what we know, its reason only when
     * [reasonShown] passes it. `final` says whether trying the same again could work.
     */
    fun refusal(status: Int, body: String, joining: Boolean): RelayRefusal = when (status) {
        404 if joining -> RelayRefusal("That code isn't waiting on this fleet. Check it, or start again on the other device.", final = false)
        404 -> RelayRefusal("This fleet doesn't add devices with a code, or this attempt is gone.", final = true)
        409 if joining -> RelayRefusal(
            "Someone else used this code. Start again on the device that's already yours, and type the new code only here.",
            final = true,
        )
        410 -> RelayRefusal("This attempt has ended. Start again.", final = true)
        429 -> RelayRefusal(reasonShown(body) ?: "Too many tries. Wait a few minutes, then start again.", final = true)
        401 -> RelayRefusal("This phone isn't signed in to that fleet.", final = true)
        else -> RelayRefusal(reasonShown(body) ?: "The fleet couldn't take that (error $status).", final = true)
    }
}

/** What to say about a refused relay call, and whether trying again could work. */
data class RelayRefusal(val words: String, val final: Boolean)

/** `POST /v1/chains/enrolments`: the code to type on the new device, until `expires` (seconds since 1970). */
data class EnrolmentCode(val id: String, val code: String, val expires: Long) {
    companion object {
        fun fromJson(json: JsonElement): EnrolmentCode {
            val o = json.asObject()
            val id = o.required("id") { it.asString() }
            val code = o.required("code") { it.asString() }
            if (!EnrolRelay.idOk(id)) notShaped("an enrolment's ID")
            return EnrolmentCode(id, EnrolRelay.showCode(code) ?: notShaped("a code is ten base32 characters"), o.required("expires") { it.asLong() })
        }
    }
}

/** `POST /v1/chains/enrolments/join`: the token for N's later calls, and whose chain the plane says it is. */
data class EnrolmentJoin(val id: String, val token: String, val person: String, val handle: String?, val expires: Long) {
    override fun toString(): String = "EnrolmentJoin($id, person=$person, handle=$handle)"

    companion object {
        fun fromJson(json: JsonElement): EnrolmentJoin {
            val o = json.asObject()
            val id = o.required("id") { it.asString() }
            val token = o.required("token") { it.asString() }
            val person = o.required("person") { it.asString() }
            if (!EnrolRelay.idOk(id)) notShaped("an enrolment's ID")
            if (!token.startsWith("flen_")) notShaped("an enrolment token")
            if (!DeviceChain.isPerson(person)) notShaped("a person's ID")
            return EnrolmentJoin(id, token, person, o.optional("handle") { it.asString() }, o.required("expires") { it.asLong() })
        }
    }
}

/** How an enrolment ended, as the relay says: the outcome, and the code and reason of a cancel. */
data class EnrolmentEnding(val outcome: String, val code: String?, val reason: String?)

/** `GET …/messages`: the other side's messages, in order, and the ending once there is one. */
data class RelayRead(val messages: List<Pair<Long, EnrolMessage>>, val ended: EnrolmentEnding?) {
    /** The last sequence number read, for the next read. */
    fun last(after: Long): Long = messages.maxOfOrNull { it.first } ?: after

    companion object {
        /**
         * The answer as its text: an object anywhere in it that names a field twice ends it, as [EnrolMessage.parse]
         * refuses (a parsed answer has already dropped one of the two).
         */
        fun parse(text: String, after: Long): RelayRead {
            if (EnrolMessage.repeatsAKey(text)) throw Enrol.unexpected("a message that names a field twice")
            val json = try {
                kotlinx.serialization.json.Json.parseToJsonElement(text)
            } catch (_: kotlinx.serialization.SerializationException) {
                throw Enrol.unexpected("an answer that isn't JSON")
            }
            return fromJson(json, after)
        }

        /** A message that isn't one of [EnrolMessage]'s shapes ends it ([Enrol.unexpected]); so does a sequence out of order. */
        internal fun fromJson(json: JsonElement, after: Long): RelayRead {
            val o = json.asObject()
            var seen = after
            val messages = o.required("messages") { it.asArray() }.map { e ->
                val m = e.asObject()
                val seq = m.required("seq") { it.asLong() }
                if (seq <= seen) throw Enrol.unexpected("a message out of order")
                seen = seq
                seq to EnrolMessage.parse(m.required("message") { it }.toString())
            }
            val ended = o["ended"]?.takeIf { it != JsonNull }?.let { e ->
                val m = e.asObject()
                EnrolmentEnding(
                    m.required("outcome") { it.asString() },
                    m.optional("code") { it.asString() },
                    m.optional("reason") { it.asString() },
                )
            }
            return RelayRead(messages, ended)
        }
    }
}
