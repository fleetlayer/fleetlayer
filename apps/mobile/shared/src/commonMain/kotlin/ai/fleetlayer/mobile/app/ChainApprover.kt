package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Approval
import ai.fleetlayer.mobile.core.ApprovalAnswer
import ai.fleetlayer.mobile.core.ChainDecision
import ai.fleetlayer.mobile.core.ChainSignature
import ai.fleetlayer.mobile.core.ChainSigner
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Decided
import ai.fleetlayer.mobile.core.ListedApproval
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.approval
import ai.fleetlayer.mobile.core.approvals
import ai.fleetlayer.mobile.core.decide

/**
 * The control plane as this phone's device on its person's chain (sc-11243): on a plane that takes decisions only from
 * chain devices (hosted planes), and on any plane with chains where this phone is on one. Reads go with the device
 * token; a decision is signed with the chain device key, behind Face ID or the fingerprint, over [ChainDecision.bytes].
 *
 * The rule it keeps, as [Approver] does: a decision is signed from an [ApprovalAnswer] this fetched, which is also what
 * the screen is drawn from. `signer` names this phone as its own records do (its pinned root, its chain record), never
 * as the plane says.
 */
class ChainApprover(
    private val client: Client<Transport>,
    private val keys: ChainKeys,
    val signer: ChainSigner,
) : Decider {
    /** The pending requests, newest first. */
    override suspend fun pending(): List<ListedApproval> = client.approvals(null)

    /** One request, as the control plane holds it now. */
    override suspend fun fetch(id: String): ApprovalAnswer {
        if (!Approval.isID(id)) throw APIError.NotFound
        return client.approval(id, null)
    }

    /** Approves or refuses the request as it was fetched, signed with the chain key after the person's face or finger. */
    override suspend fun decide(fetched: ApprovalAnswer, approve: Boolean, reason: String): Decided {
        // The tenant is the fleet the plane says the request is in: it's signed, so a decision for one tenant never
        // counts in another; plane, root, chain and key are this phone's own.
        val tenant = fetched.fleet?.id ?: throw NoFleet()
        val bytes = ChainDecision.bytes(signer, tenant, fetched.request, approve) ?: throw APIError.NotFound
        val signature = keys.signer(reason.ifEmpty { if (approve) "Approve" else "Refuse" })(bytes) ?: throw SignerProblem.Cancelled
        return client.decide(fetched.request.id, approve, ChainSignature(signer.kid, signature))
    }
}
