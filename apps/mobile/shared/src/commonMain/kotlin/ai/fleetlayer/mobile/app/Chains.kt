package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.JoinHost
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.Transport

/**
 * This phone's places on its person's chains: one for each fleet it joined with a code from a device that's already
 * theirs (sc-10755), and what it signs approval decisions with there (sc-11243). Each place is kept by the fleet's
 * account; the keys are in secure hardware, one pair per plane.
 */
class Chains(
    private val hardware: ApproverHardware,
    private val crypto: PlaneRootCrypto,
    private val preferences: Preferences,
    /** A fleet's plane root, by its address, with no token; null for an address with none (the made-up fleets). */
    private val roots: (address: String) -> JoinRoots?,
    /** A fleet's control plane, by its address, with no token. */
    private val transport: (address: String) -> Transport,
    /** Seconds since 1970. */
    private val now: () -> Long,
) {
    /** Why this phone can't join a chain (no secure hardware, no face or fingerprint set up); null when it can. */
    fun unavailable(): String? = hardware.unavailable()

    /** Joins at `address`; `accounts` are the fleets this phone keeps, whose chain keys a join must never replace. */
    suspend fun join(address: String, code: String, label: String, host: JoinHost, accounts: List<Account>): JoinResult {
        val roots = roots(address) ?: return JoinResult.NotJoined("That fleet has no chains to join.")
        return ChainJoin(transport(address), roots, hardware, crypto, now).run(code, label, host) { plane ->
            accounts.any { record(it)?.plane == plane } && ChainKeys(hardware, plane).device("") != null
        }
    }

    /** The place this phone keeps on the chain at that fleet, when it joined one there. */
    fun record(account: Account): ChainRecord? = preferences.string(key(account))?.let(ChainRecord::parse)

    fun keep(account: Account, record: ChainRecord) = preferences.set(key(account), record.toJson().toString())

    /**
     * Forgets the place kept for a fleet signed out of; its keys go too when no other fleet here is on that plane. The
     * device stays on the chain until a device that's still the person's removes it.
     */
    fun forget(account: Account, others: List<Account>) {
        val record = record(account) ?: return
        preferences.set(key(account), null)
        if (others.none { it != account && record(it)?.plane == record.plane }) ChainKeys(hardware, record.plane).remove()
    }

    /** Decisions signed with the chain key, for a fleet this phone is on a chain at and still holds the keys for. */
    fun approver(client: Client<Transport>, account: Account): ChainApprover? {
        val record = record(account) ?: return null
        val keys = ChainKeys(hardware, record.plane)
        return keys.device("")?.takeIf { it.key.kid == record.kid }?.let { ChainApprover(client, keys, record.signer) }
    }

    private fun key(account: Account) = "chainRecord.${account.tokenName}"
}
