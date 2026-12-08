package ai.fleetlayer.mobile.core

import java.io.File
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long

/**
 * sc-11243: a decision signed with this device's chain key builds the very bytes fleetlayer-plane's `approval::bytes`
 * does, replaying its approval-vectors.json (approve, refuse, no detail, and the vectors' Ed25519 signature).
 */
class ChainDecisionTests {
    private val crypto = BouncyCastlePlaneRootCrypto

    // Mounted at /plane-fixtures in the build container (scripts/on-dev, mobile.yml); the checkout's own copy otherwise.
    private val v: JsonObject = listOf(
        File("/plane-fixtures/approval-vectors.json"),
        File("../../../crates/fleetlayer-plane/tests/fixtures/approval-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private val d = v.getValue("decision").jsonObject
    private fun s(k: String) = d.getValue(k).jsonPrimitive.content
    private val kid = v.getValue("kid").jsonPrimitive.content
    private val signer = ChainSigner(s("plane"), s("root"), s("chain"), kid)
    private val request = Approval(
        id = s("id"), from = s("from"), verb = s("verb"), to = s("to"), detail = s("detail"),
        holdMs = d.getValue("holdMs").jsonPrimitive.long, createdAt = d.getValue("createdAt").jsonPrimitive.long, status = "pending",
    )

    private fun bytes(r: Approval = request, approve: Boolean = true, signer: ChainSigner = this.signer, tenant: String = s("tenant")) =
        ChainDecision.bytes(signer, tenant, r, approve)?.decodeToString()

    @Test
    fun theBytesAreTheVectors() {
        assertEquals(v.getValue("bytes").jsonPrimitive.content, bytes())
        assertEquals(v.getValue("refuseBytes").jsonPrimitive.content, bytes(approve = false))
        assertEquals(v.getValue("noDetailBytes").jsonPrimitive.content, bytes(request.copy(detail = null)))
    }

    @Test
    fun theVectorsSignatureIsOverThoseBytes() {
        val seed = ByteArray(32) { v.getValue("seed").jsonPrimitive.int.toByte() }
        assertEquals(kid, PlaneRoot.kid(crypto.ed25519Public(seed)))
        val signed = crypto.ed25519Sign(seed, ChainDecision.bytes(signer, s("tenant"), request, true)!!)
        assertEquals(v.getValue("signature").jsonPrimitive.content, PlaneRoot.base64url(signed))
    }

    @Test
    fun nothingIsSignedWithAnEmptyFieldOrALineBreak() {
        assertNull(bytes(tenant = ""))
        assertNull(bytes(signer = signer.copy(chain = "")))
        assertNull(bytes(request.copy(from = "")))
        assertNull(bytes(request.copy(to = "window:support\nverb 8:activate")))
        assertNull(bytes(request.copy(verb = "activate\r")))
        // The detail is hashed, so a line break in it is fine.
        assertNotNull(bytes(request.copy(detail = "two\nlines")))
    }

    @Test
    fun lengthsCountUtf8Bytes() {
        val b = bytes(request.copy(from = "lée@laptop"))!!
        assertTrue("from 11:lée@laptop\n" in b, b)
    }

    @Test
    fun theDecisionCarriesTheChainHeadersAndNoHold() {
        val sig = ByteArray(70) { 1 }
        val req = assertNotNull(APIRequest.decide("ap_1", true, ChainSignature(kid, sig)))
        assertEquals("POST", req.method)
        assertEquals("v1/approvals/ap_1", req.path)
        assertEquals(mapOf("fleetlayer-chain-key" to kid, "fleetlayer-chain-signature" to PlaneRoot.base64url(sig)), req.headers)
        assertNull(APIRequest.decide("ap_1", true, ChainSignature(kid, ByteArray(73))), "longer than ES256 DER")
        assertNull(APIRequest.decide("ap_1", true, ChainSignature(kid, ByteArray(0))))
        assertNull(APIRequest.decide("not an id\n", true, ChainSignature(kid, sig)))
    }

    @Test
    fun theFetchedAnswerSaysWhetherThePlaneTakesOnlyChainDecisions() {
        fun answer(fleet: String) = ApprovalAnswer.fromJson(
            Json.parseToJsonElement(
                """{"request":{"id":"ap_1","from":"a@b","verb":"v","to":"t","detail":null,"holdMs":0,"createdAt":1,"status":"pending"},"line":"l"$fleet}""",
            ),
        )
        assertTrue(answer(""","fleet":{"id":"default","name":"Lee","issuer":null,"chainApprovals":true}""").chainApprovals)
        assertEquals(false, answer(""","fleet":{"id":"default","name":"Lee","issuer":null}""").chainApprovals)
        assertEquals(false, answer("").chainApprovals)
    }

    @Test
    fun aSignatureByTheChainKeyIsKeptAsGiven() {
        val sig = byteArrayOf(1, 2, 3)
        assertContentEquals(sig, ChainSignature(kid, sig).signature)
        assertEquals(ChainSignature(kid, sig), ChainSignature(kid, byteArrayOf(1, 2, 3)))
    }
}
