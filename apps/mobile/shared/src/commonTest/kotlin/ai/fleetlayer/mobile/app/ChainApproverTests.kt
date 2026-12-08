package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Approval
import ai.fleetlayer.mobile.core.ApprovalAnswer
import ai.fleetlayer.mobile.core.ApproverFleet
import ai.fleetlayer.mobile.core.ChainDecision
import ai.fleetlayer.mobile.core.ChainSigner
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Decided
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.sha256
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlinx.coroutines.test.runTest

/** sc-11243: decisions signed with the chain key, over the bytes fleetlayer-plane checks. */
class ChainApproverTests {
    private val hardware = FakeHardware()
    // Signatures the size of an ES256 one (the fake's own are longer than any).
    private val sized = object : ApproverHardware by hardware {
        override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned =
            when (val s = hardware.sign(key, bytes, prompt)) {
                is HardwareSigned.Signature -> HardwareSigned.Signature(sha256(s.bytes))
                else -> s
            }
    }
    private val keys = ChainKeys(sized, "fp_abcdefghijklmnopqrstuvwxyz")
    private val signer = ChainSigner("fp_abcdefghijklmnopqrstuvwxyz", "fr_abcdefghijklmnopqrstuvwxyz", "fc_lee", "72asyextvngonlc5")
    private val request = Approval("ap_1", "deploy@laptop", "activate", "window:support", "Open a support window", 7_200_000, 1_765_000_000_000, "pending")
    private val sent = mutableListOf<APIRequest>()
    private val client = Client<Transport>(
        object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse {
                sent += request
                return TransportResponse(200, "{}".encodeToByteArray())
            }
        },
    )
    private val approver = ChainApprover(client, keys, signer)

    private fun fetched(fleet: ApproverFleet? = ApproverFleet("default", "Lee", null)) = ApprovalAnswer(request, "line", fleet = fleet, chainApprovals = true)

    @Test
    fun anApprovalIsSignedWithTheChainKeyBehindFaceId() = runTest {
        keys.make("Lee’s iPhone")
        assertEquals(Decided.DONE, approver.decide(fetched(), approve = true, reason = "deploy@laptop wants: a support window"))
        val bytes = ChainDecision.bytes(signer, "default", request, true)!!
        val r = sent.single()
        assertEquals("POST", r.method)
        assertEquals("v1/approvals/ap_1", r.path)
        assertEquals("""{"approve":true}""", r.body!!.decodeToString())
        assertEquals("72asyextvngonlc5", r.headers["fleetlayer-chain-key"])
        assertEquals(PlaneRoot.base64url(sha256("ai.fleetlayer.chain.fp_abcdefghijklmnopqrstuvwxyz.key:".encodeToByteArray() + bytes)), r.headers["fleetlayer-chain-signature"])
        assertEquals(listOf<Pair<String, String?>>("ai.fleetlayer.chain.fp_abcdefghijklmnopqrstuvwxyz.key" to "deploy@laptop wants: a support window"), hardware.signed)
        assertNull(r.headers["Fleetlayer-Approver-Key"], "no approver key on a chain decision")
    }

    @Test
    fun aRefusalSignsTheRefuseBytes() = runTest {
        keys.make("phone")
        approver.decide(fetched(), approve = false, reason = "")
        assertEquals("""{"approve":false}""", sent.single().body!!.decodeToString())
        assertEquals("Refuse", hardware.signed.single().second)
    }

    @Test
    fun nothingIsSentWithoutTheFleetOrAFace() = runTest {
        keys.make("phone")
        assertFailsWith<NoFleet> { approver.decide(fetched(fleet = null), approve = true, reason = "x") }
        hardware.prompt = HardwareSigned.Cancelled
        assertFailsWith<SignerProblem.Cancelled> { approver.decide(fetched(), approve = true, reason = "x") }
        assertEquals(emptyList<APIRequest>(), sent)
    }

    @Test
    fun readsGoWithTheDeviceTokenAlone() = runTest {
        runCatching { approver.fetch("ap_1") }
        assertEquals(emptyMap<String, String>(), sent.single().headers)
    }

    @Test
    fun approvalsOnAChainListAndAnswerWithTheChainKey() = runTest {
        val approvals = Approvals(
            backgroundScope, client, DemoSigner(), MemoryStore(), "https://fleet.example.com", "lee", DemoSignIn(), "phone",
            chain = approver,
        )
        assertEquals(approver, approvals.decider)
        assertNull(approvals.approver, "no approver key is needed")
        runCatching { approvals.refresh() }
        assertEquals("v1/approvals", sent.first().path)
        assertEquals(emptyMap<String, String>(), sent.first().headers)
    }
}
