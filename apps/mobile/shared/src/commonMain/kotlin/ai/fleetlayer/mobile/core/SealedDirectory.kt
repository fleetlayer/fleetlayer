package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** The names a node sealed for one of its sessions: its tab, title and folder. */
data class SessionNames(val tab: String? = null, val title: String? = null, val cwd: String? = null)

/**
 * Session names a node sealed to its owner's devices (sc-10459, the app's part of sc-9581 step 2b; docs/envelopes.md
 * § Sealed session names), opened with the checks a node makes (`fleetlayer-node` sealed_directory.rs): the sender is
 * the node the session is on, by the key the sign-in service vouches for (never the key the control plane lists), and
 * the subject is that node and session. A session whose node seals names shows only the names that opened here, never
 * ones the control plane put in the clear beside it: none when its entry doesn't open (its name is then the start of
 * its ID).
 */
class SealedDirectory(
    /** This device's `age1pq1…` recipient, and opening an age file sealed to it. */
    private val recipient: () -> String?,
    private val open: (ByteArray) -> ByteArray?,
    /** Each node's signing key (raw Ed25519) as the sign-in service vouches for it, when it's known now. */
    private val keyOf: (String) -> ByteArray?,
    /** Null where this device can't check a signature: nothing opens then, and every name stays hidden. */
    private val crypto: PlaneRootCrypto?,
    /**
     * The newest entry opened for each node and session (its `seq` and names): an older one served again shows the
     * newer names instead, so the control plane can't roll a session's names back. Kept for the app's run.
     */
    private val newest: MutableMap<String, Opened> = mutableMapOf(),
    /** The nodes that sent a sealed entry this run: their sessions show no name in the clear from then on. */
    private val sealing: MutableSet<String> = mutableSetOf(),
) {
    /** The nodes whose entries couldn't be opened for want of their key: ask the sign-in service, then open again. */
    val keysWanted: Set<String> get() = wanted

    private val wanted = mutableSetOf<String>()

    /** `sessions` with each sealed entry opened in place, and no clear names for a node that seals them. */
    fun open(sessions: List<Session>): List<Session> {
        sealing += sessions.filter { it.sealedDirectory != null }.map { it.node }
        if (sealing.isEmpty()) return sessions
        return sessions.map { s ->
            if (s.node !in sealing) return@map s
            val names = s.sealedDirectory?.let { names(s.node, s.sessionId, it) }
            s.copy(tab = names?.tab?.takeUnless(::reservedTab), title = names?.title, cwd = names?.cwd, sealedDirectory = null)
        }
    }

    /** The names in a session's entry, or the newer ones already opened; null when it doesn't open here. */
    fun names(node: String, sessionId: String, raw: JsonElement): SessionNames? {
        val key = "$node $sessionId"
        val held = newest[key]
        // A node seals again only when the names change: the entry it sent last time isn't opened again.
        if (held != null && held.entry == raw) return held.names
        val (seq, names) = runCatching { body(node, sessionId, raw) }.getOrNull() ?: return null
        if (held != null && held.seq > seq) return held.names
        newest[key] = Opened(raw, seq, names)
        return names
    }

    /** The newest entry opened for a session, as it came. */
    class Opened(val entry: JsonElement, val seq: Long, val names: SessionNames)

    private fun body(node: String, sessionId: String, raw: JsonElement): Pair<Long, SessionNames>? {
        if (raw.toString().length > MAX_SEALED) return null
        val env = SealedEnvelope.fromJson(raw) ?: return null
        val me = recipient()?.let { PlaneRoot.kid(it.encodeToByteArray()) } ?: return null
        if (me !in env.to || env.kind != KIND) return null
        val crypto = crypto ?: return null
        val key = keyOf(node)?.takeIf { it.size == 32 }
        if (key == null) {
            wanted += node
            return null
        }
        val sender = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, key)
        if (env.from != sender.kid) return null
        val file = Envelopes.dearmor(env.sealed) ?: return null
        val inside = EnvelopeInside.fromJson(Json.parseToJsonElement(open(file)?.decodeToString() ?: return null)) ?: return null
        val body = Envelopes.check(env, inside, me, { if (it == sender.kid) sender else null }, KIND to "$node $sessionId") { who, bytes, sig ->
            runCatching { who.verifies(crypto, bytes, sig) }.isSuccess
        }
        val o = Json.parseToJsonElement(body.decodeToString()) as? JsonObject ?: return null
        fun text(k: String) = (o[k] as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotEmpty() }
        return inside.seq to SessionNames(tab = text("tab"), title = text("title"), cwd = text("cwd"))
    }

    companion object {
        const val KIND = "session.directory"

        /** The largest sealed entry opened: three short names sealed to every reader (the node's `MAX_SEALED`). */
        const val MAX_SEALED = 64 * 1024

        /**
         * A tab that would read as a person, a team, a role or a plugin (`person:…`) isn't shown as one, whoever sealed
         * it (`ext::reserved_tab`).
         */
        fun reservedTab(tab: String): Boolean {
            val t = tab.trim().lowercase()
            return listOf("person:", "team:", "role:", "group:", "service:", "owned-by:", "plugin:").any { t.startsWith(it) }
        }
    }
}
