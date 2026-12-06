package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.SealedSeen
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.SenderKeys
import kotlin.coroutines.cancellation.CancellationException

/**
 * Each node's signing key as the fleet's sign-in service vouches for it (sc-10392): its binding at
 * `workload/node_keys/<tenant>/<node>`, signed by the key it names, for the tenant the sign-in service pins this
 * phone's approver key to. Never the key the control plane lists. Kept for the app's run; a node the service vouches
 * for no key of is asked again next time.
 */
class IssuerSenderKeys(
    private val reads: IssuerReads,
    /** This phone's approver key, once it counts: its fleet's sign-in service and its pin there. */
    private val approver: () -> Approver?,
    private val crypto: PlaneRootCrypto,
) : SenderKeys {
    private val known = mutableMapOf<String, ByteArray>()
    private var tenant: Pair<String, String>? = null

    /** The key already had for `node`, without asking. */
    fun cached(node: String): ByteArray? = known[node]

    override suspend fun of(node: String): ByteArray? {
        known[node]?.let { return it }
        if (!SecretPuts.pathSafe(node)) return null
        val approver = approver() ?: return null
        val base = approver.fleet?.issuer?.trimEnd('/')?.takeIf { it.startsWith("https://") } ?: return null
        return try {
            val pinned = tenant?.takeIf { it.first == approver.keyID }?.second
                ?: SecretPuts.approverPin(read("$base/workload/approver_keys/${approver.keyID}") ?: return null, approver.keyID).tenant
                    .also { tenant = approver.keyID to it }
            val keys = SecretPuts.nodeKeys(read("$base/workload/node_keys/$pinned/$node") ?: return null, pinned, node, crypto) ?: return null
            PlaneRoot.unbase64url(keys.publicKey)?.takeIf { it.size == 32 }?.also { known[node] = it }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }

    private suspend fun read(url: String): String? {
        val (status, body) = reads.get(url)
        return body.takeIf { status in 200..299 }
    }
}

/** The nodes that sealed a page or hit that opened here, kept in the fleet's store (`sealed-transcripts-seen`). */
class StoreSealedSeen(private val store: PhoneStore) : SealedSeen {
    private val nodes: MutableSet<String> =
        store.read(FILE)?.split('\n')?.filter { it.isNotBlank() }?.toMutableSet() ?: mutableSetOf()

    override fun has(node: String): Boolean = node in nodes

    override fun add(node: String) {
        if (nodes.add(node)) store.write(FILE, nodes.sorted().joinToString("\n"))
    }

    private companion object {
        const val FILE = "sealed-transcripts-seen"
    }
}
