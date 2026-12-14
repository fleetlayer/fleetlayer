package ai.fleetlayer.mobile.core

import kotlin.coroutines.cancellation.CancellationException
import kotlin.io.encoding.Base64
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** One `name=value` of a request's query; a value of null is the name alone. */
data class QueryItem(val name: String, val value: String?)

/** One HTTP request to the control plane, as plain data: the app's networking sends it, tests read it. */
class APIRequest(
    val method: String = "GET",
    val path: String,
    val query: List<QueryItem> = emptyList(),
    val body: ByteArray? = null,
    /** Headers of its own, beside the device's token (an approver key's signature). */
    val headers: Map<String, String> = emptyMap(),
    /** How long it may go without a byte, when that's longer than the app's usual wait. */
    val waitMillis: Long? = null,
) {
    /** Its address at a control plane at `base` (`https://fleet.example` or `https://fleet.example/base/`). */
    fun url(base: String): String {
        val joined = if (base.endsWith("/")) base + encode(path, PATH_ALLOWED) else base + "/" + encode(path, PATH_ALLOWED)
        if (query.isEmpty()) return joined
        // "+" is encoded too: a server reads it as a space.
        return joined + "?" + query.joinToString("&") { item ->
            encode(item.name, QUERY_VALUE_ALLOWED) + (item.value?.let { "=" + encode(it, QUERY_VALUE_ALLOWED) } ?: "")
        }
    }

    /**
     * Every header the request goes with, as the device with this token (none: only its own headers): the token, its
     * own headers, and the body's type when it has one.
     */
    fun allHeaders(token: String?): Map<String, String> = buildMap {
        if (token != null) put("Authorization", "Bearer $token")
        put(CONTRACT_HEADER, APP_API_OFFER)
        putAll(headers)
        if (body != null) put("Content-Type", "application/json")
    }

    override fun equals(other: Any?): Boolean =
        other is APIRequest && other.method == method && other.path == path && other.query == query &&
            other.headers == headers && (other.body?.contentEquals(body) ?: (body == null))

    override fun hashCode(): Int = ((method.hashCode() * 31 + path.hashCode()) * 31 + query.hashCode()) * 31 + headers.hashCode()

    override fun toString(): String = "APIRequest($method $path $query${body?.let { " " + it.decodeToString() } ?: ""})"

    companion object {
        val me = APIRequest(path = "v1/me")

        /** What the control plane speaks, and its capabilities: answered whatever the request offers, with no sign-in. */
        val contracts = APIRequest(path = "v1/contracts")
        val fleet = APIRequest(path = "v1/fleet")
        val devices = APIRequest(path = "v1/devices")

        /** The newest readings about Claude accounts' usage, and the ones that name the accounts. */
        val usage = APIRequest(path = "v1/readings", query = listOf(QueryItem("kind", "claude.usage,claude.signin_age")))

        /** Marks a session read or unread (until it next changes status), or muted. */
        val view = APIRequest(path = "v1/me/view")

        /**
         * The fleet once it differs from the one `etag` named, waiting up to `wait` seconds (60 at most) for that; with
         * `reader`, the sealed names sealed to that sealing key ID.
         */
        fun fleet(unless: String, wait: Int, reader: String? = null): APIRequest = APIRequest(
            path = "v1/fleet",
            query = listOfNotNull(QueryItem("unless", unless), QueryItem("wait", wait.toString()), reader?.let { QueryItem("reader", it) }),
        )

        /** The fleet now; with `reader`, the sealed names sealed to that sealing key ID. */
        fun fleet(reader: String?): APIRequest = if (reader == null) fleet else APIRequest(path = "v1/fleet", query = listOf(QueryItem("reader", reader)))

        fun removeDevice(id: String): APIRequest = APIRequest(method = "DELETE", path = "v1/devices/$id")

        /**
         * A page of a session's timeline. `agentId` reads one of its subagents. `tail` is how far back to look, in
         * bytes of the transcript (for the newest page and for an older one): a small one makes a small, fast answer;
         * without it the server looks back 2 MiB.
         */
        fun timeline(to: String, request: Timeline.Request, tail: Long? = null, agentId: String? = null, nonce: String? = null): APIRequest {
            val query = mutableListOf(QueryItem("to", to))
            when (request) {
                Timeline.Request.Newest -> {}
                is Timeline.Request.After -> query.add(QueryItem("after", request.cursor.toString()))
                is Timeline.Request.Before -> query.add(QueryItem("before", request.cursor.toString()))
            }
            if (tail != null && request.takesTail) query.add(QueryItem("tail", tail.toString()))
            if (agentId != null) query.add(QueryItem("agentId", agentId))
            if (nonce != null) query.add(QueryItem("nonce", nonce))
            return APIRequest(path = "v1/sessions/timeline", query = query)
        }

        /** The agents a session started that have conversations of their own. */
        fun subagents(to: String, nonce: String? = null): APIRequest =
            APIRequest(path = "v1/sessions/subagents", query = listOfNotNull(QueryItem("to", to), nonce?.let { QueryItem("nonce", it) }))

        /** The whole record an item came from (a tool call's input, a result's output, text an item cut). */
        fun record(to: String, of: ItemID, agentId: String? = null, nonce: String? = null): APIRequest {
            val query = mutableListOf(QueryItem("to", to), QueryItem("at", of.offset.toString()))
            if (agentId != null) query.add(QueryItem("agentId", agentId))
            if (nonce != null) query.add(QueryItem("nonce", nonce))
            return APIRequest(path = "v1/sessions/record", query = query)
        }

        fun image(to: String, image: ShownImage, item: ItemID, agentId: String? = null, offset: Int = 0, nonce: String? = null): APIRequest {
            val query = mutableListOf(QueryItem("to", to), QueryItem("at", item.offset.toString()), QueryItem("path", image.path))
            if (agentId != null) query.add(QueryItem("agentId", agentId))
            if (offset > 0) query.add(QueryItem("offset", offset.toString()))
            if (nonce != null) query.add(QueryItem("nonce", nonce))
            return APIRequest(path = "v1/sessions/image", query = query)
        }

        /**
         * Sends a message from the outbox. Its ID means it's typed at most once however often this is sent. `images`
         * and `files` are the message's pictures and files, read from the phone's storage for this try.
         */
        fun say(
            message: OutboxMessage,
            images: List<SayImage> = emptyList(),
            files: List<SayFile> = emptyList(),
            sealed: String? = null,
        ): APIRequest {
            // No condition on the session's state: a working session queues what's said to it.
            val body = if (sealed != null) {
                // Sealed to the session's node (sc-10486): the words, pictures and files go only inside it.
                jsonObjectOf(
                    "to" to message.to.json, "text" to "".json, "from" to "the phone".json,
                    "messageId" to message.id.json, "sealed" to sealed.json,
                )
            } else {
                jsonObjectOf(
                    "to" to message.to.json, "text" to message.text.json, "from" to "the phone".json,
                    "messageId" to message.id.json, "images" to images.takeIf { it.isNotEmpty() }?.let { list -> JsonArray(list.map { it.toJson() }) },
                    "files" to files.takeIf { it.isNotEmpty() }?.let { list -> JsonArray(list.map { it.toJson() }) },
                )
            }
            return APIRequest(method = "POST", path = "v1/sessions/say", body = requestBody(body))
        }

        /** Stops a working session's turn, as Esc does in its terminal. */
        fun interrupt(to: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/interrupt", body = requestBody(jsonObjectOf("to" to to.json)))

        /** Restarts a session: closed and resumed by its ID in the same tab and folder, once its turn ends (sc-10353). */
        fun restart(to: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/restart", body = requestBody(jsonObjectOf("to" to to.json)))

        /** Restarts a node's Claude Code and Codex sessions one at a time, or only those that need it (sc-10469). */
        fun restartNode(node: String, needed: Boolean): APIRequest = APIRequest(
            method = "POST", path = "v1/nodes/restart",
            body = requestBody(jsonObjectOf("node" to node.json, "needed" to needed.json)),
        )

        /** Stops a node's rolling restart this person started: the session under way finishes, no other starts (sc-10491). */
        fun stopNodeRestart(node: String): APIRequest =
            APIRequest(method = "DELETE", path = "v1/nodes/restart", query = listOf(QueryItem("node", node)))

        /** Takes a message's own text back out of the session's input line, so the next one can go. */
        fun withdraw(to: String, messageId: String): APIRequest = APIRequest(
            method = "POST", path = "v1/sessions/withdraw",
            body = requestBody(jsonObjectOf("to" to to.json, "messageId" to messageId.json)),
        )

        /** Presses Enter on a session's input box holding a stopped message, with whatever is beside it (sc-10153). */
        fun sendAnyway(to: String, messageId: String): APIRequest = APIRequest(
            method = "POST", path = "v1/sessions/send-anyway",
            body = requestBody(jsonObjectOf("to" to to.json, "messageId" to messageId.json)),
        )

        /** Moves a session to another model, as its person (sc-10673): `model` is a choice's value. */
        fun setModel(to: String, model: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/model", body = requestBody(jsonObjectOf("to" to to.json, "model" to model.json)))

        /** Renames a session's tab, as its person (sc-12754). */
        fun rename(to: String, tab: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/rename", body = requestBody(jsonObjectOf("to" to to.json, "tab" to tab.json)))

        /** Types one of a session's slash commands into it, as its person (sc-10689). */
        fun sessionCommand(to: String, command: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/command", body = requestBody(jsonObjectOf("to" to to.json, "command" to command.json)))

        /** Empties a session's input line of text Fleetlayer didn't type there, which holds every message up. */
        fun clearInput(to: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/clear-input", body = requestBody(jsonObjectOf("to" to to.json)))

        /** Has a working session read what's queued in it now; its running work goes to the background. */
        fun sendNow(to: String): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/send-now", body = requestBody(jsonObjectOf("to" to to.json)))

        fun answer(to: String, prompt: String, answers: List<PromptAnswer>): APIRequest = APIRequest(
            method = "POST", path = "v1/sessions/answer",
            body = requestBody(jsonObjectOf("to" to to.json, "prompt" to prompt.json, "answers" to JsonArray(answers.map { it.toJson() }))),
        )

        /** Answers a question; with [dismiss], dismisses it instead (no answers): it ends, and its asker is told. */
        fun answerForm(to: String, form: String, version: Int, answers: List<FormAnswer>, dismiss: Boolean = false): APIRequest = APIRequest(
            method = "POST", path = "v1/sessions/form-answer",
            body = requestBody(
                jsonObjectOf(
                    "to" to to.json, "formId" to form.json, "version" to JsonPrimitive(version), "answers" to formAnswersJson(answers),
                    "dismiss" to (if (dismiss) JsonPrimitive(true) else null),
                ),
            ),
        )

        /** Replaces the person's view; `rev` is the one this change was made from. */
        fun putView(view: FleetView, rev: Int?): APIRequest =
            APIRequest(method = "PUT", path = "v1/me/view", body = requestBody(jsonObjectOf("view" to view.toJson(), "rev" to rev.json)))

        fun mark(session: Session, read: Boolean? = null, muted: Boolean? = null): APIRequest {
            val body = jsonObjectOf(
                "node" to session.node.json, "sessionId" to session.sessionId.json, "read" to read.json, "muted" to muted.json,
            )
            return APIRequest(method = "POST", path = "v1/sessions/mark", body = requestBody(body))
        }

        val startOptions: APIRequest = APIRequest(path = "v1/sessions/start")

        /**
         * A start waits as long as the machine does: the control plane gives the node 170 seconds, so the app gives
         * the control plane 180 (sc-12521).
         */
        fun start(session: NewSession): APIRequest =
            APIRequest(method = "POST", path = "v1/sessions/start", body = requestBody(session.toJson()), waitMillis = START_WAIT_MILLIS)

        const val START_WAIT_MILLIS = 180_000L

        fun resume(session: Session): APIRequest = APIRequest(
            method = "POST", path = "v1/sessions/resume",
            body = requestBody(jsonObjectOf("node" to session.node.json, "sessionId" to session.sessionId.json)),
        )

        // Characters a path or a query value keeps as they are; everything else is percent-encoded (UTF-8).
        private const val UNRESERVED = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
        private const val PATH_ALLOWED = "$UNRESERVED!$&'()*+,;=:@/"

        /** A query's characters, without the ones that would end a value or a pair: `&`, `=`, `+` and `#`. */
        private const val QUERY_VALUE_ALLOWED = "$UNRESERVED!$'()*,;:@/?"

        private fun encode(text: String, allowed: String): String = buildString {
            for (byte in text.encodeToByteArray()) {
                val b = byte.toInt() and 0xff
                if (b < 0x80 && allowed.indexOf(b.toChar()) >= 0) {
                    append(b.toChar())
                } else {
                    append('%').append(HEX_UPPER[b shr 4]).append(HEX_UPPER[b and 15])
                }
            }
        }

        private const val HEX_UPPER = "0123456789ABCDEF"
    }
}

/** A request's body: JSON with its keys in order at every level, as the iPhone app wrote them. */
internal fun requestBody(json: JsonElement): ByteArray = json.sortedKeys().toString().encodeToByteArray()

internal fun JsonElement.sortedKeys(): JsonElement = when (this) {
    is JsonObject -> JsonObject(
        LinkedHashMap<String, JsonElement>().also { out ->
            for (key in keys.sortedWith(::compareCodePoints)) out[key] = getValue(key).sortedKeys()
        },
    )
    is JsonArray -> JsonArray(map { it.sortedKeys() })
    else -> this
}

/** Why a request didn't give what was asked for. */
sealed class APIError(message: String) : Exception(message) {
    /** No answer: no connection, a timeout, the control plane unreachable. Nothing is known about what happened. */
    data object Unreachable : APIError("unreachable")

    /** The device was removed or its token is no longer good: sign in again. */
    data object SignedOut : APIError("signed out")

    /**
     * [opened]: the session did open, and waits at a screen only someone at the computer can answer, such as Claude
     * Code's first-run setup (the error's `data.mayHaveArrived`, with its `node` and `tab`, sc-12519).
     */
    data class Refused(val reason: String, val opened: Started? = null) : APIError(reason)

    data object NotFound : APIError("not found")

    /** 409: the thing asked about has changed (a prompt that's gone, a session that's working). [code] is the answer's `error`, when it names one (`ended`). */
    data class Conflict(val reason: String, val code: String? = null) : APIError(reason)

    data object TooManyRequests : APIError("too many requests")

    /** The session's node is offline. */
    data object NodeOffline : APIError("node offline")

    data class Server(val status: Int) : APIError("server error $status")

    /** An answer this version of the app can't read. */
    data object Unreadable : APIError("unreadable")

    /**
     * 426: the control plane and this app speak no version of the app API in common. [reason] is the plane's sentence
     * saying which to upgrade; [upgrade] names that side (`app` or `control plane`), [release] the first release that
     * would do, when it's known.
     */
    data class VersionMismatch(val reason: String, val upgrade: String? = null, val release: String? = null) : APIError(reason) {
        /** Whether it's this app that has to be updated. */
        val appIsBehind: Boolean get() = upgrade == "app"
    }

    /** Whether asking again later, unchanged, may work. */
    val isTemporary: Boolean
        get() = when (this) {
            Unreachable, TooManyRequests, NodeOffline, is Server -> true
            else -> false
        }

    companion object {
        /**
         * Whether a 503 is the control plane saying the node isn't linked (its `NOT_HERE` error, -32010, or its
         * "node … is offline"), not a proxy's 503 while the control plane itself restarts for a deploy: that one says
         * nothing about the machine, which the phone showed as offline beside a green dot (7 Dec 2026).
         */
        fun saysNodeOffline(body: ByteArray): Boolean {
            val text = body.decodeToString()
            val code = lenient { readJson(text) { json -> json.asObject().optional("code") { it.asLong() } } }
            return code == -32010L || NODE_OFFLINE.containsMatchIn(text)
        }

        private val NODE_OFFLINE = Regex("""^node \S.* is offline$""")

        /**
         * The session a refused start opened anyway: the error's `data` says `mayHaveArrived` and names its node, its tab
         * and, from sc-12890, the `screen` it waits at. Null when it doesn't, or names no tab (a node that seals its names
         * leaves the tab out).
         */
        private fun opened(body: ByteArray): Started? = lenient {
            readJson(body.decodeToString()) { json ->
                val data = json.asObject().optional("data") { it.asObject() } ?: return@readJson null
                if (data.optional("mayHaveArrived") { it.asBoolean() } != true) return@readJson null
                val node = data.optional("node") { it.asString() } ?: return@readJson null
                val tab = data.optional("tab") { it.asString() } ?: return@readJson null
                Started(node, tab, null, data.optional("screen") { it.asString() })
            }
        }

        /** The error an answer says, or null when it's a success (2xx). */
        fun from(status: Int, body: ByteArray): APIError? {
            val parsed = lenient {
                readJson(body.decodeToString()) { json ->
                    val o = json.asObject()
                    o.optional("message") { it.asString() } to o.optional("error") { it.asString() }
                }
            }
            val text = parsed?.first ?: parsed?.second ?: body.copyOf(minOf(400, body.size)).decodeToString()
            return when (status) {
                in 200 until 300 -> null
                426 -> {
                    val data = lenient { readJson(body.decodeToString()) { json -> json.asObject().optional("data") { it.asObject() } } }
                    VersionMismatch(
                        reason = text.ifBlank { "This app and the control plane don't speak the same version." },
                        upgrade = data?.let { d -> lenient { d.optional("upgrade") { it.asString() } } },
                        release = data?.let { d -> lenient { d.optional("release") { it.asString() } } },
                    )
                }
                401 -> SignedOut
                404 -> NotFound
                409 -> Conflict(text, parsed?.second)
                429 -> TooManyRequests
                503 -> if (saysNodeOffline(body)) NodeOffline else Server(status)
                in 500 until 600 -> Server(status)
                else -> Refused(text, opened(body))
            }
        }
    }
}

/** An answer's status and body. */
class TransportResponse(val status: Int, val body: ByteArray)

/**
 * What carries a request to the control plane and brings back its status and body. The app's is its HTTP client; a
 * test's is a function. It throws only when no answer came.
 */
interface Transport {
    suspend fun send(request: APIRequest): TransportResponse
}

/** The control plane, as one of this person's devices. */
class Client<T : Transport>(val transport: T) {
    /**
     * Opens transcript pages and search hits sealed to this device (sc-10392); null where the device can't (the demo,
     * no sealing key, no sign-in service). Every read carries a fresh nonce when it's set.
     */
    var sealed: SealedTranscripts? = null

    /**
     * This device's sealing key ID, named on every fleet read so the control plane passes on the sessions' sealed names
     * sealed to it (sc-10459); null where the device opens none. A plane that doesn't know it ignores it.
     */
    var reader: String? = null

    /**
     * A transcript read through `request(nonce)`, its answer read by `read`: a sealed page is opened and made into the
     * answer the route gives (`answer`); one this device can't open says so.
     */
    private suspend fun <V> transcript(
        to: String,
        request: (String?) -> APIRequest,
        range: (String) -> JsonObject,
        answer: (JsonObject) -> JsonElement,
        read: (JsonElement) -> V,
    ): V {
        val opener = sealed
        val nonce = opener?.nonce()
        val json = get(request(nonce)) { it }
        val o = json as? JsonObject
        val sealedPage = o?.get("sealed")?.let { it !is kotlinx.serialization.json.JsonNull } == true
        if (opener == null || nonce == null) {
            if (sealedPage) throw APIError.Refused(SealedTranscripts.sealedTo(runCatching { SealedTranscripts.split(to).second }.getOrDefault(to)))
            return wrapRead(json, read)
        }
        val chunk = try {
            opener.page(to, range(nonce), json)
        } catch (e: SealedPageProblem) {
            throw APIError.Refused(e.message ?: "Sealed.")
        } ?: return wrapRead(json, read)
        return wrapRead(answer(chunk), read)
    }

    private fun <V> wrapRead(json: JsonElement, read: (JsonElement) -> V): V = try {
        read(json)
    } catch (_: JsonShapeException) {
        throw APIError.Unreadable
    }

    /** The answer, or no answer at all as `Unreachable`. Cancelling the caller still cancels. */
    private suspend fun answer(request: APIRequest): TransportResponse = try {
        transport.send(request)
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        throw APIError.Unreachable
    }

    internal suspend fun raw(request: APIRequest): ByteArray {
        val answer = answer(request)
        APIError.from(answer.status, answer.body)?.let { throw it }
        return answer.body
    }

    internal suspend fun <V> get(request: APIRequest, read: (JsonElement) -> V): V {
        val body = raw(request)
        return try {
            readJson(body.decodeToString(throwOnInvalidSequence = true), read)
        } catch (_: JsonShapeException) {
            throw APIError.Unreadable
        } catch (_: CharacterCodingException) {
            throw APIError.Unreadable
        }
    }

    suspend fun view(): ViewAnswer = get(APIRequest.view) { ViewAnswer.fromJson(it) }

    /** Burn rates and forecasts over the last week. A control plane from before them answers `NotFound`. */
    suspend fun usageTrend(): UsageTrend =
        get(APIRequest(path = "v1/usage/trend", query = listOf(QueryItem("since", "7d")))) { UsageTrend.fromJson(it) }

    suspend fun usage(): List<AccountUsage> = claudeUsage(get(APIRequest.usage) { ReadingsAnswer.fromJson(it) }.readings)

    /** Saves the person's view. `Conflict` when another device changed it since `rev`: read it and try again. */
    suspend fun putView(view: FleetView, rev: Int?): ViewAnswer = get(APIRequest.putView(view, rev)) { ViewAnswer.fromJson(it) }

    suspend fun me(): Me = get(APIRequest.me) { Me.fromJson(it) }

    /** The capabilities the control plane's app API has: what this app may use beyond the version it offers. */
    suspend fun capabilities(): Set<String> = get(APIRequest.contracts) { appApiCapabilities(it) }

    suspend fun fleet(): Fleet = get(APIRequest.fleet(reader = reader)) { Fleet.fromJson(it) }

    /**
     * Waits up to `wait` seconds for the fleet to differ from `held`; null when it didn't. The transport's own timeout
     * must be longer than the wait.
     */
    suspend fun fleet(after: Fleet, wait: Int = 50): Fleet? {
        val etag = after.etag ?: return fleet()
        val answer = get(APIRequest.fleet(unless = etag, wait = wait, reader = reader)) { FleetAnswer.fromJson(it) }
        if (answer.unchanged == true) return null
        val nodes = answer.nodes ?: throw APIError.Unreadable
        val sessions = answer.sessions ?: throw APIError.Unreadable
        return Fleet(nodes = nodes, sessions = sessions, etag = answer.etag, view = answer.view, viewRev = answer.viewRev)
    }

    suspend fun timeline(to: String, request: Timeline.Request, tail: Long? = null, agentId: String? = null): TimelinePage =
        transcript(
            to,
            { nonce -> APIRequest.timeline(to, request, tail, agentId, nonce) },
            { nonce -> SealedReads.timeline(request, tail, agentId, nonce) },
            SealedReads::timelineAnswer,
        ) { TimelinePage.fromJson(it) }

    /** A session's subagents, newest first. `Conflict` from a node too old to list them. */
    suspend fun subagents(to: String): List<Subagent> =
        transcript(to, { APIRequest.subagents(to, it) }, SealedReads::subagents, SealedReads::subagentsAnswer) { json ->
            json.asObject().required("subagents") { list -> list.asList { Subagent.fromJson(it) } }
        }

    /** The record an item came from, as its harness wrote it (JSON). */
    suspend fun record(to: String, of: ItemID, agentId: String? = null): ByteArray {
        if (sealed == null) return raw(APIRequest.record(to, of, agentId))
        return transcript(
            to,
            { APIRequest.record(to, of, agentId, it) },
            { SealedReads.record(of.offset, agentId, it) },
            { SealedReads.recordAnswer(it, of.offset) },
        ) { it.toString().encodeToByteArray() }
    }

    /** An image a message shows, read a piece at a time. */
    suspend fun image(to: String, image: ShownImage, item: ItemID, agentId: String? = null): LoadedImage {
        var data = ByteArray(0)
        var count = 0
        var size: Int? = null
        while (true) {
            val at = count
            val piece = transcript(
                to,
                { APIRequest.image(to, image, item, agentId, offset = at, nonce = it) },
                { SealedReads.image(item.offset, image.path, at, agentId, it) },
                { SealedReads.imageAnswer(it, at) },
            ) { ImagePiece.fromJson(it) }
            // One image from start to end: the same length and type in every piece, each where the last one ended.
            val bytes = try {
                Base64.Default.decode(piece.data)
            } catch (_: IllegalArgumentException) {
                null
            }
            if (bytes == null || piece.offset != count || piece.size > IMAGE_MAX || (size != null && size != piece.size) ||
                bytes.isEmpty() || count + bytes.size > piece.size
            ) {
                throw APIError.Unreadable
            }
            if (size == null) data = ByteArray(piece.size)
            size = piece.size
            bytes.copyInto(data, count)
            count += bytes.size
            // Only what its first bytes say it is, and only a kind the app shows: checked as soon as they're here.
            val whole = count == piece.size
            if ((count >= 12 || whole) && (count - bytes.size < 12 || whole)) {
                if (imageType(data.copyOf(minOf(count, 12))) != piece.type) throw APIError.Unreadable
            }
            if (whole) return LoadedImage(type = piece.type, data = data)
        }
    }

    /** One try at sending an outbox message. Never throws: every way it can go is an outcome the outbox records. */
    suspend fun say(
        message: OutboxMessage,
        images: List<SayImage> = emptyList(),
        files: List<SayFile> = emptyList(),
        sealed: String? = null,
    ): SendOutcome {
        val answer = try {
            transport.send(APIRequest.say(message, images, files, sealed))
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return SendOutcome.NoAnswer
        }
        return SendOutcome.from(answer.status, answer.body)
    }

    /** Stops a working session's turn. `Conflict` when it isn't working, waits on a prompt or someone is typing in it. */
    suspend fun interrupt(to: String): Interrupted =
        if (get(APIRequest.interrupt(to)) { json -> json.asObject().required("done") { it.asString() } } == "stopped") {
            Interrupted.STOPPED
        } else {
            Interrupted.INTERRUPTED
        }

    /** Starts a node's rolling restart: what it's doing, in words. */
    suspend fun restartNode(node: String, needed: Boolean): String = get(APIRequest.restartNode(node, needed)) { json ->
        val n = json.asObject().required("sessions") { it.asInt() }
        "Restarting ${if (n == 1) "1 session" else "$n sessions"} on $node, one at a time"
    }

    /** Stops a node's rolling restart: how far it got, in words. */
    suspend fun stopNodeRestart(node: String): String = get(APIRequest.stopNodeRestart(node)) { json ->
        val o = json.asObject()
        "Stopping: ${o.required("done") { it.asInt() }} of ${o.required("of") { it.asInt() }} restarted"
    }

    /** Restarts a session, or has it restart when its turn ends: what happened, in words. */
    suspend fun restart(to: String): String = get(APIRequest.restart(to)) { json ->
        val o = json.asObject()
        val note = o.optional("note") { it.asString() }
        when (o.required("done") { it.asString() }) {
            "restarted" -> "Restarted"
            "restarting" -> "Restarts when this turn ends"
            "skipped" -> "Not restarted: ${note ?: "it was busy"}"
            else -> "The restart failed${note?.let { ": $it" } ?: ""}"
        }
    }

    /**
     * Takes a message's text back out of its session's input line before the message is deleted. A control plane from
     * before this existed (404) has nothing to take back.
     */
    suspend fun withdraw(to: String, messageId: String): Withdrawn {
        val answer = answer(APIRequest.withdraw(to, messageId))
        when (answer.status) {
            in 200 until 300 -> {
                val done = lenient { readJson(answer.body.decodeToString()) { Unqueued.fromJson(it) } }
                if (done?.done == "unqueued") return Withdrawn.Unqueued(done.text ?: "", others = done.others ?: emptyList())
                if (done?.done == "withdrawn" && !done.with.isNullOrEmpty()) return Withdrawn.TookOut(with = done.with)
                return Withdrawn.Clear
            }
            404 -> return Withdrawn.Clear
            409 -> {
                // Only `delivered` means it went in. Anything else (a try still running, a prompt in the way) keeps it.
                val refusal = lenient { readJson(answer.body.decodeToString()) { Refusal.fromJson(it) } }
                if (refusal?.error == "delivered") return Withdrawn.Delivered
                // Left in the input line where the node can't check it: nothing more to take back from here.
                if (refusal?.reason == "left_unchecked") return Withdrawn.Clear
                // The queue came out and couldn't go back: the person's messages sit in the session's input line.
                val inBox = refusal?.inBox
                if (!inBox.isNullOrEmpty()) {
                    return Withdrawn.NotYet(
                        if (inBox.size == 1) {
                            "It's in the session's input line now. Edit it again to take it out."
                        } else {
                            "Your ${inBox.size} waiting messages are in the session's input line now. Edit one again to take them out."
                        },
                    )
                }
                return Withdrawn.NotYet(refusal?.message)
            }
            else -> throw APIError.from(answer.status, answer.body) ?: APIError.Unreadable
        }
    }

    /**
     * Enters a session's input box that holds a stopped message (Send anyway). Throws only when there's no answer or
     * one it can't read: every answer the control plane gives is a [SentAnyway].
     */
    suspend fun sendAnyway(to: String, messageId: String): SentAnyway {
        val answer = answer(APIRequest.sendAnyway(to, messageId))
        return when (answer.status) {
            in 200 until 300 -> {
                val done = lenient { readJson(answer.body.decodeToString()) { Unqueued.fromJson(it) } }
                if (done?.done == "gone") SentAnyway.Gone else SentAnyway.Sent(done?.with ?: listOf(messageId))
            }
            409 -> {
                val refusal = lenient { readJson(answer.body.decodeToString()) { Refusal.fromJson(it) } }
                when {
                    refusal?.error == "nothing" -> SentAnyway.Nothing
                    refusal?.error == "delivered" -> SentAnyway.Sent(listOf(messageId))
                    refusal?.error == "in_flight" -> SentAnyway.NotYet("It's being sent right now. Try again in a moment.")
                    refusal?.reason == "prompt" || refusal?.reason == "menu" ->
                        SentAnyway.NotYet("The session is showing a ${refusal.reason}. Answer it first, then send this.")
                    else -> SentAnyway.NotYet(refusal?.message)
                }
            }
            // A control plane from before Send anyway: Retry or Delete still work.
            404 -> SentAnyway.NotYet("Your fleet can't do this yet. Retry, or delete it.")
            else -> throw APIError.from(answer.status, answer.body) ?: APIError.Unreadable
        }
    }

    /**
     * Moves a session to another model: the model it's on now, when the answer says. `Conflict` while it waits on a
     * prompt or holds unsent text; `Refused` for a model its harness doesn't offer; `NotFound` from a control plane
     * that can't do this yet.
     */
    suspend fun setModel(to: String, model: String): SessionModel? = get(APIRequest.setModel(to, model)) { json ->
        lenient { json.asObject().optional("model") { SessionModel.fromJson(it) } }
    }

    /**
     * Renames a session's tab: the name it has now, when the answer says. `Conflict` when another session has that name;
     * `Refused` when the person may not, or its machine can't; `NotFound` from a control plane that can't do this yet.
     */
    suspend fun rename(to: String, tab: String): String? = get(APIRequest.rename(to, tab)) { json ->
        lenient { json.asObject().optional("tab") { it.asString() } }
    }

    /**
     * Types one of a session's `commandList` into it. `Conflict` while it works, waits on a prompt or holds unsent text;
     * `Refused` for a command not in its list; `NotFound` from a control plane that can't do this yet.
     */
    suspend fun sessionCommand(to: String, command: String) {
        get(APIRequest.sessionCommand(to, command)) { }
    }

    /** Empties a session's input line. `Conflict` while a prompt or menu shows, or the line didn't read empty after. */
    suspend fun clearInput(to: String) {
        raw(APIRequest.clearInput(to))
    }

    suspend fun sendNow(to: String) {
        raw(APIRequest.sendNow(to))
    }

    suspend fun answer(to: String, prompt: String, answers: List<PromptAnswer>) {
        raw(APIRequest.answer(to, prompt, answers))
    }

    /** Answers a question on a session (sc-10149), or dismisses it: whether that was taken, and why not. */
    suspend fun answerForm(to: String, form: String, version: Int, answers: List<FormAnswer>, dismiss: Boolean = false): FormActed =
        get(APIRequest.answerForm(to, form, version, answers, dismiss)) { FormActed.fromJson(it) }

    suspend fun mark(session: Session, read: Boolean? = null, muted: Boolean? = null): SessionMark =
        get(APIRequest.mark(session, read, muted)) { json -> json.asObject().required("mark") { SessionMark.fromJson(it) } }

    /** Where the person may start a new session, and with what. */
    suspend fun startOptions(): StartOptions = get(APIRequest.startOptions) { StartOptions.fromJson(it) }

    /** Starts a new session as the person. */
    suspend fun start(session: NewSession): Started = get(APIRequest.start(session)) { Started.fromJson(it) }

    suspend fun resume(session: Session) {
        raw(APIRequest.resume(session))
    }

    suspend fun devices(): List<Device> =
        get(APIRequest.devices) { json -> json.asObject().required("devices") { list -> list.asList { Device.fromJson(it) } } }

    suspend fun removeDevice(id: String) {
        raw(APIRequest.removeDevice(id))
    }
}

private class FleetAnswer(
    val unchanged: Boolean?,
    val etag: String?,
    val nodes: List<Node>?,
    val sessions: List<Session>?,
    val view: FleetView?,
    val viewRev: Int?,
) {
    companion object {
        fun fromJson(json: JsonElement): FleetAnswer {
            val o = json.asObject()
            return FleetAnswer(
                unchanged = o.optional("unchanged") { it.asBoolean() },
                etag = o.optional("etag") { it.asString() },
                nodes = o.optional("nodes") { list -> list.asList { Node.fromJson(it) } },
                sessions = o.optional("sessions") { list -> list.asList { Session.fromJson(it) } },
                view = o.optional("view") { FleetView.fromJson(it) },
                viewRev = o.optional("viewRev") { it.asInt() },
            )
        }
    }
}

/** `GET` and `PUT /v1/me/view`. */
data class ViewAnswer(val rev: Int, val view: FleetView) {
    companion object {
        fun fromJson(json: JsonElement): ViewAnswer {
            val o = json.asObject()
            return ViewAnswer(rev = o.required("rev") { it.asInt() }, view = o.required("view") { FleetView.fromJson(it) })
        }
    }
}

/** `GET /v1/me`: who this device acts as. */
data class Me(val person: Person, val tenant: String, val device: ThisDevice, val push: PushOffer? = null) {
    data class Person(val id: String, val handle: String) {
        companion object {
            fun fromJson(json: JsonElement): Person {
                val o = json.asObject()
                return Person(id = o.required("id") { it.asString() }, handle = o.required("handle") { it.asString() })
            }
        }
    }

    data class ThisDevice(val id: String, val label: String? = null) {
        companion object {
            fun fromJson(json: JsonElement): ThisDevice {
                val o = json.asObject()
                return ThisDevice(id = o.required("id") { it.asString() }, label = o.optional("label") { it.asString() })
            }
        }
    }

    companion object {
        fun fromJson(json: JsonElement): Me {
            val o = json.asObject()
            return Me(
                person = o.required("person") { Person.fromJson(it) },
                tenant = o.required("tenant") { it.asString() },
                device = o.required("device") { ThisDevice.fromJson(it) },
                push = o.optional("push") { PushOffer.fromJson(it) },
            )
        }
    }
}

/** One of the person's devices. */
data class Device(
    val id: String,
    val label: String? = null,
    /** Milliseconds since 1970. */
    val createdAt: Long? = null,
    val lastUsedAt: Long? = null,
    /** Whether it's the one asking. */
    val current: Boolean? = null,
) {
    companion object {
        fun fromJson(json: JsonElement): Device {
            val o = json.asObject()
            return Device(
                id = o.required("id") { it.asString() },
                label = o.optional("label") { it.asString() },
                createdAt = o.optional("createdAt") { it.asLong() },
                lastUsedAt = o.optional("lastUsedAt") { it.asLong() },
                current = o.optional("current") { it.asBoolean() },
            )
        }
    }
}

/** What stopping a session did. */
enum class Interrupted {
    /** It reads idle now: whatever is waiting to be said can go. */
    STOPPED,

    /** Esc went in but it's still working, usually on a message that was queued in it. */
    INTERRUPTED,
}

/** A refusal: its code as `{error}`, or a JSON-RPC error's `message`, and what its `data` says. */
private class Refusal(val error: String?, val message: String?, val reason: String?, val inBox: List<String>?) {
    companion object {
        fun fromJson(json: JsonElement): Refusal {
            val o = json.asObject()
            val data = o.optional("data") { it.asObject() }
            return Refusal(
                error = o.optional("error") { it.asString() },
                message = o.optional("message") { it.asString() },
                reason = data?.optional("reason") { it.asString() },
                inBox = data?.optional("inBox") { list -> list.asList { held -> held.asObject().required("messageId") { it.asString() } } },
            )
        }
    }
}

private class Unqueued(val done: String?, val text: String?, val others: List<String>?, val with: List<String>?) {
    companion object {
        fun fromJson(json: JsonElement): Unqueued {
            val o = json.asObject()
            return Unqueued(
                done = o.optional("done") { it.asString() },
                text = o.optional("text") { it.asString() },
                others = o.optional("others") { list -> list.asList { other -> other.asObject().required("text") { it.asString() } } },
                with = o.optional("with") { list -> list.asList { it.asString() } },
            )
        }
    }
}

/** An agent a session started, with a conversation of its own. */
@Serializable(with = Subagent.Serializer::class)
data class Subagent(
    val agentId: String,
    /** What it was asked to do, in a few words. */
    val description: String? = null,
    val kind: String? = null,
    val startedAt: String? = null,
    val updatedAt: String? = null,
    val finished: Boolean? = null,
) {
    val id: String get() = agentId

    /**
     * Still at work: not finished, and its conversation grew in the last ten minutes (one that stopped growing was
     * most likely stopped).
     */
    fun running(now: Instant): Boolean {
        if (finished == true) return false
        val updated = parseTime(updatedAt) ?: return false
        return now - updated < 600.seconds
    }

    /** The name to show: what it was asked, else its kind, else the start of its ID. */
    val name: String get() = description ?: kind ?: agentId.prefixCharacters(8)

    fun toJson(): JsonElement = jsonObjectOf(
        "agentId" to agentId.json, "description" to description.json, "kind" to kind.json, "startedAt" to startedAt.json,
        "updatedAt" to updatedAt.json, "finished" to finished.json,
    )

    companion object {
        fun fromJson(json: JsonElement): Subagent {
            val o = json.asObject()
            return Subagent(
                agentId = o.required("agentId") { it.asString() },
                description = o.optional("description") { it.asString() },
                kind = o.optional("kind") { it.asString() },
                startedAt = o.optional("startedAt") { it.asString() },
                updatedAt = o.optional("updatedAt") { it.asString() },
                finished = o.optional("finished") { it.asBoolean() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<Subagent>("ai.fleetlayer.mobile.core.Subagent", { Subagent.fromJson(it) }, { it.toJson() })
}

/** Running ones first, then the newest. */
fun subagentOrder(list: List<Subagent>, now: Instant): List<Subagent> =
    list.withIndex().sortedWith { a, b ->
        val ra = a.value.running(now)
        val rb = b.value.running(now)
        if (ra != rb) return@sortedWith if (ra) -1 else 1
        val sa = a.value.startedAt ?: ""
        val sb = b.value.startedAt ?: ""
        if (sa != sb) compareCodePoints(sb, sa) else a.index.compareTo(b.index)
    }.map { it.value }

/** The header that offers, and answers, the versions of a contract an HTTP request speaks. */
const val CONTRACT_HEADER = "Fleetlayer-Contract"

/** The versions of the app API this app speaks: the oldest and newest, or one. */
const val APP_API_OFFER = "app-api=1"

/** The app API's capabilities in an answer from `GET /v1/contracts`; none when it isn't listed or can't be read. */
internal fun appApiCapabilities(json: JsonElement): Set<String> {
    val contracts = lenient { json.asObject().optional("contracts") { it.asArray() } } ?: return emptySet()
    val app = contracts.firstOrNull { c -> lenient { c.asObject().optional("name") { it.asString() } } == "app-api" } ?: return emptySet()
    val caps = lenient { app.asObject().optional("capabilities") { it.asArray() } } ?: return emptySet()
    return caps.mapNotNull { c -> lenient { c.asObject().optional("name") { it.asString() } } }.toSet()
}
