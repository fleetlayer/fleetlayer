package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Opening a sealed summary on this device (sc-9683, docs/plugins/summaries.md). A node seals each summary to its
 * readers, the plane's admin devices among them on the admins' machines, and the fleet shows it with `sentence:
 * "Sealed"` and the envelope in `sealed`. This device opens it when it's one of the readers, the sender is the node the
 * session is on, signing with the key the fleet lists for that node and that this device pinned the first time it saw
 * it, and the envelope is for that node and session. Anything else stays "Sealed".
 */
class SealedSummaries(
    /** This device's sealing key: the recipient it's a reader as, and opening an age file. */
    private val recipient: () -> String?,
    private val open: (ByteArray) -> ByteArray?,
    /** Each node's signing key as the fleet lists it (`signKey`, base64url Ed25519), or null. */
    private val signKey: (String) -> String?,
    /** Whether `key` is the one pinned for `node`, pinning it when none is yet: a changed key isn't believed. */
    private val pinned: (node: String, key: String) -> Boolean,
    private val crypto: PlaneRootCrypto,
    /**
     * The newest summary opened for each node and session (its `seq` and sentence): an older one served again shows
     * the newer one instead, so a plane can't roll a session's summary back (docs/envelopes.md).
     */
    private val newest: MutableMap<String, Pair<Long, String>> = mutableMapOf(),
) {
    /** The summary's sentence, or null when it isn't sealed to this device or doesn't check out. */
    fun sentence(node: String, sessionId: String, sealed: JsonElement?): String? {
        val (seq, body) = runCatching { body(node, sessionId, sealed) }.getOrNull() ?: return null
        val line = (body["sentence"] as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotBlank() } ?: return null
        val key = "$node $sessionId"
        val held = newest[key]
        if (held != null && held.first > seq) return held.second
        newest[key] = seq to line
        return line
    }

    private fun body(node: String, sessionId: String, sealed: JsonElement?): Pair<Long, JsonObject>? {
        val env = SealedEnvelope.fromJson(sealed) ?: return null
        val me = recipient()?.let { PlaneRoot.kid(it.encodeToByteArray()) } ?: return null
        if (me !in env.to) return null
        val file = Envelopes.dearmor(env.sealed) ?: return null
        val inside = EnvelopeInside.fromJson(Json.parseToJsonElement(open(file)?.decodeToString() ?: return null)) ?: return null
        // Its subject: `<node> <session> <hour|day|week> <key>`, for this node and session.
        val parts = inside.subject.split(' ')
        if (parts.size != 4 || parts[0] != node || parts[1] != sessionId || parts[2] !in setOf("hour", "day", "week")) return null
        val key = signKey(node) ?: return null
        val raw = PlaneRoot.unbase64url(key)?.takeIf { it.size == 32 } ?: return null
        val sender = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, raw)
        if (!pinned(node, sender.key)) return null
        val body = Envelopes.check(env, inside, me, { if (it == sender.kid) sender else null }, KIND to inside.subject) { who, bytes, sig ->
            runCatching { who.verifies(crypto, bytes, sig) }.isSuccess
        }
        return (Json.parseToJsonElement(body.decodeToString()) as? JsonObject)?.let { inside.seq to it }
    }

    companion object {
        const val KIND = "summary"
    }
}

/** Pins kept in memory: each node's signing key, the first one seen. */
class MemorySenderPins {
    private val keys = mutableMapOf<String, String>()

    fun pinned(node: String, key: String): Boolean = keys.getOrPut(node) { key } == key
}
