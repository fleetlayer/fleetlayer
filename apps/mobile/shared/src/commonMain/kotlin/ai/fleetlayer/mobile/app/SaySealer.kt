package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.MessagesKeyAdds
import ai.fleetlayer.mobile.core.NodeSealer
import ai.fleetlayer.mobile.core.OutboxMessage

import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.SealedSays
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import kotlin.coroutines.cancellation.CancellationException
import kotlin.io.encoding.Base64
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonPrimitive

/** Posts JSON to the fleet's sign-in service: the status and the body. */
fun interface IssuerPosts {
    suspend fun postJson(url: String, body: String): Pair<Int, String>
}

/**
 * Who seals: this phone's approver key's ID and its fleet's sign-in service, from the approver key's enrolment, and how
 * that key vouches for the messages key. The share sheet has no [vouch] (sc-12541): it can't ask for Face ID, so it
 * seals only with a messages key the app has already set up, and never makes one.
 */
class SealingAs(val keyID: String, val issuer: String?, val vouch: (suspend (body: ByteArray, reason: String) -> ByteArray)? = null) {
    companion object {
        fun of(approver: Approver) = SealingAs(approver.keyID, approver.fleet?.issuer) { body, reason -> approver.signMessagesKey(body, reason) }
    }
}

/** Where a message goes, as the fleet lists it: its node, the session's ID, and whether the node takes sealed says. */
data class SealTarget(val node: String, val session: String, val takesSealed: Boolean)

/**
 * The machines this phone has sealed a message to at a fleet's address: once it has, it never sends one there in the
 * clear again, whatever the control plane says the machine offers now. Kept in the phone's preferences, not the fleet's
 * own store, so signing out of the fleet and back in doesn't reset it (sc-12424): the plane could otherwise get the
 * first message after a new sign-in in the clear by hiding the machine's keys. Keyed by the address, as [PlaneRoots]
 * keeps the plane an address showed first; a fleet moved to a new address starts again.
 */
class SealedNodes(private val preferences: Preferences, address: String) {
    private val key = "$KEY.${address.trimEnd('/')}"

    private var nodes: Set<String> = preferences.string(key)?.let { text ->
        runCatching { (Json.parseToJsonElement(text) as JsonArray).map { it.jsonPrimitive.content }.toSet() }.getOrNull()
    } ?: emptySet()

    fun has(node: String): Boolean = node in nodes

    fun add(node: String) {
        if (node in nodes) return
        nodes = nodes + node
        preferences.set(key, JsonArray(nodes.sorted().map(::JsonPrimitive)).toString())
    }

    private companion object {
        const val KEY = "sealedSays"
    }
}

/**
 * Seals what the person says for the session's node (sc-10486 stage 3, docs/envelopes.md "People's messages"), at each
 * try: signed with this phone's messages key (no prompt), sealed to the node's two keys from the fleet's sign-in service
 * (never the control plane's word), so the control plane carries it unread.
 *
 * The first time, the approver key vouches for the messages key at the sign-in service: one Face ID or fingerprint.
 * A node that doesn't take sealed messages yet gets them in the clear, as before; but once this phone has sealed to a
 * machine it refuses to send it anything in the clear again ([SealedNodes]), so a control plane that hides the machine's
 * capability or its keys can't make the phone fall back to words it could read.
 */
class SaySealer(
    private val reads: IssuerReads,
    private val posts: IssuerPosts,
    private val who: () -> SealingAs?,
    private val key: MessagesKey,
    private val sealer: NodeSealer?,
    private val crypto: PlaneRootCrypto,
    private val target: (String) -> SealTarget?,
    private val sealedTo: SealedNodes,
    /** Whether the fleet's list has come in: before it has, a session not found isn't gone, only not heard yet. */
    private val listed: () -> Boolean = { true },
    /** Unix milliseconds. */
    private val now: () -> Long,
) : SaySealing {
    /** The messages key is vouched for at the sign-in service (checked once a run). */
    private var vouched = false

    /** The person turned the one prompt down this run: not asked again until the app starts again. */
    private var declined = false

    override suspend fun seal(message: OutboxMessage, images: List<SayImage>, files: List<SayFile>): Sealing {
        val t = target(message.to)
        val node = t?.node ?: message.to.substringAfterLast('@')
        val sealedBefore = sealedTo.has(node)
        val notSealed = { why: String -> if (sealedBefore) Sealing.Refused(why) else Sealing.Clear }
        val who = who() ?: return notSealed(NO_APPROVER)
        val issuer = who.issuer?.trimEnd('/')?.takeIf { it.startsWith("https://") } ?: return notSealed(NO_SIGN_IN)
        val sealer = sealer ?: return notSealed(CANT_SEAL)
        // Sent as the app starts, before the fleet has answered (one the share sheet left): it waits for the list.
        if (t == null) return if (listed()) notSealed(NO_SESSION) else Sealing.TryLater(NOT_LISTED)
        if (!t.takesSealed) return notSealed(downgrade(node))
        return try {
            val pin = SecretPuts.approverPin(read(issuer, "workload/approver_keys/${who.keyID}") ?: return notSealed(NO_APPROVER), who.keyID)
            val keys = read(issuer, "workload/node_keys/${pin.tenant}/$node")?.let { SecretPuts.nodeKeys(it, pin.tenant, node, crypto) }
                ?: return notSealed(downgrade(node))
            if (!vouched(issuer, pin.tenant, pin.person, who, askAgain = sealedBefore)) return notSealed(NOT_SET_UP)
            val body = SealedSays.body(node, t.session, message.id, pin.person, now(), message.text, images, files)
            val sig = key.signSay(body)
            val sealed = sealer.nested(keys.x25519, keys.pq, SealedSays.signed(body, sig, pin.person, who.keyID))
                ?: return notSealed(CANT_SEAL)
            sealedTo.add(node)
            Sealing.Sealed(sealed)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Unreachable) {
            if (sealedBefore) Sealing.TryLater(UNREACHABLE) else Sealing.Clear
        } catch (e: SecretPutProblem) {
            notSealed(e.message ?: CANT_SEAL)
        } catch (_: SignerProblem) {
            notSealed(NOT_SET_UP)
        }
    }

    /**
     * Whether the sign-in service keeps this phone's messages key, vouched for by its approver key; if not, it's made
     * (when there's none) and vouched for now, behind the one prompt. False when the person turns that down. Once she
     * has, she isn't asked again this run, except for a machine sealed to before (`askAgain`), whose messages go nowhere
     * else.
     */
    private suspend fun vouched(issuer: String, tenant: String, person: String, who: SealingAs, askAgain: Boolean): Boolean {
        val have = key.publicKey()
        if (vouched && have != null) return true
        val kept = read(issuer, "workload/messages_keys/${who.keyID}")?.let { MessagesKeyAdds.kept(it, who.keyID) }
        if (have != null && kept == Base64.Default.encode(have)) return true.also { vouched = true }
        // Nothing here can vouch (the share sheet): only a key the app set up is used, and none is made.
        val vouch = who.vouch ?: return false
        if (declined && !askAgain) return false
        val public = have ?: key.make()
        val body = MessagesKeyAdds.body(issuer, tenant, person, who.keyID, public, now())
        val sig = try {
            vouch(body, PROMPT)
        } catch (e: SignerProblem) {
            if (e is SignerProblem.Cancelled) declined = true
            throw e
        }
        val (status, _) = try {
            posts.postJson("$issuer/workload/messages_keys", MessagesKeyAdds.request(body, sig))
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw Unreachable()
        }
        // A retry after a lost answer finds its own vouch kept already (409): kept is kept.
        val ok = status in 200..299 ||
            (status == 409 && read(issuer, "workload/messages_keys/${who.keyID}")?.let { MessagesKeyAdds.kept(it, who.keyID) } == Base64.Default.encode(public))
        if (!ok) throw SecretPutProblem("Not sent. Your fleet's sign-in service didn't save this phone's messages key ($status).")
        vouched = true
        return true
    }

    override fun mark(to: String): SealMark {
        val t = target(to)
        val node = t?.node ?: to.substringAfterLast('@')
        val phoneCan = who()?.issuer?.startsWith("https://") == true && sealer != null
        val takes = t?.takesSealed == true
        return when {
            sealedTo.has(node) -> if (phoneCan && takes) SealMark.Sealed else SealMark.Blocked(node)
            !phoneCan || declined -> SealMark.Clear(null)
            !takes -> SealMark.Clear(node)
            else -> SealMark.Sealed
        }
    }

    /** A sign-in service read: the body, null for 404. Throws [Unreachable] when it can't be asked. */
    private suspend fun read(issuer: String, path: String): String? {
        val (status, body) = try {
            reads.get("$issuer/$path")
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw Unreachable()
        }
        if (status == 404) return null
        if (status !in 200..299) throw Unreachable()
        return body
    }

    private class Unreachable : Exception()

    companion object {
        const val PROMPT = "Let this phone send sealed messages without asking each time"
        const val NO_APPROVER = "Not sent. This phone can't sign sealed messages any more. Set up approvals again in Settings."
        const val NO_SIGN_IN = "Not sent. Sealed messages need a sign-in service, and this fleet doesn't have one."
        const val CANT_SEAL = "Not sent. This phone couldn't seal the message."
        const val NO_SESSION = "Not sent. This session isn't in your fleet any more."
        const val NOT_SET_UP = "Not sent. This phone's key for sealed messages isn't set up yet. Write it again to set it up."

        /** Said after "Not delivered yet: " on a message that waits (`onItsWay`). */
        const val UNREACHABLE = "your fleet's sign-in service can't be reached. It will go once the service is back."

        /** Said after "Not delivered yet: " on a message tried before the fleet has answered. */
        const val NOT_LISTED = "waiting for your fleet"

        fun downgrade(node: String) = "Not sent. Your messages to $node are always sealed, and $node isn't offering its keys right now."
    }
}
