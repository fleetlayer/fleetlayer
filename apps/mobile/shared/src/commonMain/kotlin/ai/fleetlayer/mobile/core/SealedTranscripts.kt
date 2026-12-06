package ai.fleetlayer.mobile.core

import kotlin.coroutines.cancellation.CancellationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** Why a sealed transcript page can't be shown here, in words for the screen. */
class SealedPageProblem(why: String) : Exception(why)

/** Each node's signing key (raw Ed25519) as the fleet's sign-in service vouches for it; null when it vouches for none. */
fun interface SenderKeys {
    suspend fun of(node: String): ByteArray?
}

/** The nodes that have sent a sealed page or hit that opened here: a clear one from them is refused from then on. */
interface SealedSeen {
    fun has(node: String): Boolean

    fun add(node: String)
}

/** Kept in memory only (tests, and where nothing is kept). */
class MemorySealedSeen : SealedSeen {
    private val nodes = mutableSetOf<String>()

    override fun has(node: String): Boolean = node in nodes

    override fun add(node: String) {
        nodes += node
    }
}

/**
 * Transcript pages and search hits a node sealed to this device (sc-10323 step 2, sc-10392; docs/envelopes.md
 * § Sealed transcripts), opened with the checks a node makes (`fleetlayer-node` sealed_transcripts.rs): the sender is
 * the node asked, by the key the sign-in service vouches for (never the key the control plane lists); the subject is
 * that node and this request's own nonce; the range is the one the control plane was asked for; the session asked for
 * is among the names the page's session goes by; and what's outside matches what's inside. A clear page from a node
 * that sealed before is refused, so the control plane can't answer for it in its own words.
 */
class SealedTranscripts(
    /** This device's `age1pq1…` recipient, and opening an age file sealed to it. */
    private val recipient: () -> String?,
    private val open: (ByteArray) -> ByteArray?,
    private val keys: SenderKeys,
    private val seen: SealedSeen,
    private val crypto: PlaneRootCrypto,
) {
    /** A fresh nonce for one request: 32 hex characters. */
    fun nonce(): String = PlaneRoot.hex(crypto.random32().copyOf(16))

    /**
     * The chunk inside a sealed answer (`{sessionId, format, sealed}`), as the node read it for `range` (the
     * TranscriptRange the control plane sends for this request, nonce included). `to` is the `<name>@<node>` asked
     * for. Null when the answer came in the clear from a node that never sealed: the caller reads it as it is.
     */
    suspend fun page(to: String, range: JsonObject, answerJson: JsonElement): JsonObject? {
        val (asked, node) = split(to)
        // Anything but an object is an answer in the clear too: held to the same rule.
        val answer = answerJson as? JsonObject ?: JsonObject(emptyMap())
        val raw = answer["sealed"]?.takeIf { it !is JsonNull }
        if (raw == null) {
            if (seen.has(node)) throw SealedPageProblem("$node sealed its conversations before, and this came in the clear: not shown.")
            return null
        }
        val nonce = (range["nonce"] as? JsonPrimitive)?.content ?: throw SealedPageProblem("It was asked for without a nonce.")
        val body = openOne(node, PAGE, nonce, raw) ?: throw SealedPageProblem(sealedTo(node))
        val page = body as? JsonObject ?: throw SealedPageProblem(sealedTo(node))
        if (page["range"] != range) throw SealedPageProblem("$node's page answers another request.")
        val names = (page["names"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content }.orEmpty()
        if (asked !in names) throw SealedPageProblem("$node's page is another conversation's.")
        val chunk = page["chunk"] as? JsonObject ?: throw SealedPageProblem(sealedTo(node))
        if (chunk["sessionId"] != answer["sessionId"] || chunk["format"] != answer["format"] || chunk["sealed"].let { it != null && it !is JsonNull }) {
            throw SealedPageProblem("$node's page was relabelled on the way.")
        }
        seen.add(node)
        return chunk
    }

    /**
     * A search's hits (`[{node, sessionId, agentId?, offset, sealed?, …}]`) with the sealed ones opened in place: one
     * that doesn't open or was moved is left out, and a clear one from a node that sealed before too. The rank stays
     * the control plane's (it ordered by it); the tab is the node's own where it gave one.
     */
    suspend fun hits(text: String, nonce: String, hits: List<JsonObject>): List<JsonObject> {
        val shown = mutableSetOf<Triple<String, String?, String?>>()
        fun nodeOf(h: JsonObject) = (h["node"] as? JsonPrimitive)?.content
        // A node with any sealed hit in this answer seals: its clear ones are left out too, even on the first search.
        val sealing = hits.filter { h -> h["sealed"].let { it != null && it !is JsonNull } }.mapNotNull(::nodeOf).toSet()
        return hits.mapNotNull { h ->
            val node = nodeOf(h) ?: return@mapNotNull null
            val raw = h["sealed"]?.takeIf { it !is JsonNull }
            if (raw == null) return@mapNotNull h.takeUnless { node in sealing || seen.has(node) }
            val inner = runCatching { openOne(node, HIT, nonce, raw) as? JsonObject }.getOrNull() ?: return@mapNotNull null
            val hit = inner["hit"] as? JsonObject ?: return@mapNotNull null
            val same = (inner["text"] as? JsonPrimitive)?.content == text &&
                hit["sessionId"] == h["sessionId"] && same(hit["agentId"], h["agentId"]) && same(hit["offset"], h["offset"]) &&
                hit["sealed"].let { it == null || it is JsonNull }
            if (!same) return@mapNotNull null
            val key = Triple((hit["sessionId"] as? JsonPrimitive)?.content ?: "", hit["agentId"]?.let { (it as? JsonPrimitive)?.content }, hit["offset"]?.toString())
            if (!shown.add(key)) return@mapNotNull null
            seen.add(node)
            // The tab is only the node's own: none when it gave none.
            val tab = hit["tab"]?.takeIf { it !is JsonNull }
            JsonObject(hit + buildMap {
                put("node", JsonPrimitive(node))
                tab?.let { put("tab", it) }
                h["score"]?.let { put("score", it) }
            })
        }
    }

    private fun same(a: JsonElement?, b: JsonElement?): Boolean = (a ?: JsonNull) == (b ?: JsonNull)

    /** The body of an envelope `node` sealed to this device for this request, as JSON; null when it doesn't open. */
    private suspend fun openOne(node: String, kind: String, nonce: String, raw: JsonElement): JsonElement? = try {
        openChecked(node, kind, nonce, raw)
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        // Anyone can seal a file to this device: what's inside is the sender's to vouch for, never a crash.
        null
    }

    private suspend fun openChecked(node: String, kind: String, nonce: String, raw: JsonElement): JsonElement? {
        if (raw.toString().length > MAX_SEALED) return null
        val env = SealedEnvelope.fromJson(raw) ?: return null
        val me = recipient()?.let { PlaneRoot.kid(it.encodeToByteArray()) } ?: return null
        if (me !in env.to) return null
        val key = keys.of(node)?.takeIf { it.size == 32 } ?: return null
        val sender = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, key)
        if (env.from != sender.kid) return null
        val file = Envelopes.dearmor(env.sealed) ?: return null
        val inside = EnvelopeInside.fromJson(Json.parseToJsonElement(open(file)?.decodeToString() ?: return null)) ?: return null
        val body = runCatching {
            Envelopes.check(env, inside, me, { if (it == sender.kid) sender else null }, kind to "$node $nonce") { who, bytes, sig ->
                runCatching { who.verifies(crypto, bytes, sig) }.isSuccess
            }
        }.getOrNull() ?: return null
        return runCatching { Json.parseToJsonElement(body.decodeToString()) }.getOrNull()
    }

    companion object {
        const val PAGE = "transcript.page"
        const val HIT = "transcript.hit"

        /** The largest sealed answer opened, as the node holds it: a 1 MiB page in base64, inside JSON, inside an envelope. */
        const val MAX_SEALED = 8 shl 20

        /** What the screen says for a page this device can't open. */
        fun sealedTo(node: String): String = "Sealed to the devices of $node's owner."

        /** `<name>@<node>` as the control plane splits it: at the last `@`. */
        fun split(to: String): Pair<String, String> {
            val at = to.lastIndexOf('@')
            if (at <= 0 || at == to.length - 1) throw SealedPageProblem("$to isn't a session's address.")
            return to.substring(0, at) to to.substring(at + 1)
        }
    }
}
