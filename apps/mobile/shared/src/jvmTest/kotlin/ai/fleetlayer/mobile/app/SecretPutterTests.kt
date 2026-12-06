package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.ApproverFleet
import ai.fleetlayer.mobile.core.BouncyCastlePlaneRootCrypto
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.SecretPutAnswer
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.platformNodeSealer
import ai.fleetlayer.mobile.push.AgePqIdentity
import ai.fleetlayer.mobile.push.Bech32
import ai.fleetlayer.mobile.push.chacha
import ai.fleetlayer.mobile.push.hkdf
import ai.fleetlayer.mobile.push.openAge
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.PublicKey
import java.security.SecureRandom
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.bouncycastle.math.ec.rfc7748.X25519

/**
 * The phone's put end to end with real keys (sc-10401): a node's binding at a sign-in service, the approver key's
 * signature, both layers of sealing, and a node that opens it, checks it as `device_check` does and answers.
 */
class SecretPutterTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val random = SecureRandom()

    // The node: its workload key (Ed25519) and its two sealing keys.
    private val workloadSeed = ByteArray(32).also(random::nextBytes)
    private val workloadPublic = crypto.ed25519Public(workloadSeed)
    private val pq = AgePqIdentity.generate()
    private val xSecret = ByteArray(32).also(random::nextBytes)
    private val xPublic = ByteArray(32).also { X25519.scalarMultBase(xSecret, 0, it, 0) }

    // The phone's approver key that signs (P-256).
    private val approverKeys = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()

    private fun binding(
        tenant: String = "t_acme",
        node: String = "mac",
        seed: ByteArray = workloadSeed,
        kid: String = SecretPuts.fingerprint(workloadPublic),
    ): String {
        val body = PlaneRoot.base64url(
            """{"tenant":"$tenant","node":"$node","kid":"$kid","x25519":"${Bech32.encode("age", xPublic)}","pq":"${pq.recipient}","at":1}""".encodeToByteArray(),
        )
        val sig = crypto.ed25519Sign(seed, "fleetlayer node sealing keys v1\n$body".encodeToByteArray())
        return """{"binding":{"tenant":"$tenant","node":"$node","kid":"$kid","publicKey":"${PlaneRoot.base64url(workloadPublic)}",""" +
            """"binding":"$body","signature":"${PlaneRoot.base64url(sig)}"}}"""
    }

    private class Issuer(var nodeKeys: String) : IssuerReads {
        val asked = mutableListOf<String>()
        override suspend fun get(url: String): Pair<Int, String> {
            asked += url
            return when (url) {
                "https://signin.example/workload/approver_keys/apk_1" -> 200 to """{"key":"apk_1","tenant":"t_acme","person":"p_1","signKey":"x"}"""
                "https://signin.example/workload/node_keys/t_acme/mac" -> 200 to nodeKeys
                else -> 404 to "{}"
            }
        }
    }

    /** The node, through the control plane: opens what it's sent and checks it. */
    private inner class Node(private val signKey: PublicKey, var lie: Boolean = false) : Transport {
        var plain: JsonObject? = null
        var request: JsonObject? = null

        override suspend fun send(request: APIRequest): TransportResponse {
            assertEquals("POST", request.method)
            assertEquals("v1/secrets/put", request.path)
            val r = Json.parseToJsonElement(request.body!!.decodeToString()).jsonObject
            this.request = r
            val file = dearmor(r["sealed"]!!.jsonPrimitive.content)
            assertNull(pq.open(file), "the post-quantum key alone opens nothing")
            val inner = openAge(file) { args, body -> unwrapX25519(args, body) }!!
            val signed = Json.parseToJsonElement(pq.open(inner)!!.decodeToString()).jsonObject
            val body = signed["body"]!!.jsonPrimitive.content
            val sig = Base64.getUrlDecoder().decode(signed["sig"]!!.jsonPrimitive.content)
            val ok = Signature.getInstance("SHA256withECDSA").run {
                initVerify(signKey)
                update(SecretPuts.deviceMessage(body))
                verify(sig)
            }
            assertTrue(ok, "the approver key's signature over the device domain and the body")
            assertEquals(
                mapOf("person" to "p_1", "approverKey" to "apk_1"),
                signed["device"]!!.jsonObject.mapValues { it.value.jsonPrimitive.content },
            )
            val p = Json.parseToJsonElement(body).jsonObject
            plain = p
            val nonce = p["nonce"]!!.jsonPrimitive.content
            val receipt = if (lie) "0".repeat(64) else SecretPuts.receipt(nonce)
            return TransportResponse(200, """{"ok":true,"receipt":"$receipt","told":true}""".encodeToByteArray())
        }
    }

    private fun unwrapX25519(args: List<String>, body: ByteArray): ByteArray? {
        if (args.size != 2 || args[0] != "X25519") return null
        val share = Base64.getDecoder().decode(args[1])
        val shared = ByteArray(32).also { X25519.scalarMult(xSecret, 0, share, 0, it, 0) }
        return chacha(hkdf(share + xPublic, shared, "age-encryption.org/v1/X25519".encodeToByteArray(), 32), ByteArray(12), body, decrypt = true)
    }

    private fun dearmor(s: String): ByteArray =
        Base64.getDecoder().decode(s.lines().filter { it.isNotEmpty() && !it.startsWith("-----") }.joinToString(""))

    private class P256Signer(private val key: PrivateKey) : ApprovalSigner {
        val reasons = mutableListOf<Pair<ApproverKeyKind, String>>()
        override suspend fun make(): PublicKeys = error("not here")
        override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray {
            reasons += with to reason
            return Signature.getInstance("SHA256withECDSA").run {
                initSign(key)
                update(bytes)
                sign()
            }
        }
        override fun remove() {}
    }

    private fun putter(issuer: Issuer, node: Node, signer: P256Signer = P256Signer(approverKeys.private)): SecretPutter {
        val client = Client<Transport>(node)
        val approver = Approver(client, signer, "apk_1", ApproverFleet("default", "Fleet", "https://signin.example/"))
        return SecretPutter(issuer, client, approver, "https://signin.example/", platformNodeSealer()!!, crypto) { 1_700_000_000_000 }
    }

    @Test
    fun aPutReachesTheNodeSignedAndSealed() = runTest {
        val node = Node(approverKeys.public)
        val signer = P256Signer(approverKeys.private)
        val answer = putter(Issuer(binding()), node, signer).put("mac", "github", "ghp_secret", "GITHUB_TOKEN", "s1")
        assertEquals(SecretPutAnswer(told = true), answer)
        assertEquals(listOf(ApproverKeyKind.SIGN to "Send github to mac"), signer.reasons)
        val p = node.plain!!
        assertEquals("ghp_secret", p["value"]!!.jsonPrimitive.content)
        assertEquals("person:p_1", p["signer"]!!.jsonPrimitive.content)
        assertEquals("t_acme", p["tenant"]!!.jsonPrimitive.content)
        assertEquals("mac", p["target"]!!.jsonPrimitive.content)
        assertEquals("GITHUB_TOKEN", p["env"]!!.jsonPrimitive.content)
        assertEquals("s1", p["session"]!!.jsonPrimitive.content)
        assertEquals("1700000000000", p["at"]!!.jsonPrimitive.content)
        // The control plane sees where it goes and under what name, never the value.
        val r = node.request!!
        assertEquals(setOf("target", "name", "action", "sealed"), r.keys)
        assertTrue("ghp_secret" !in r.toString())
    }

    @Test
    fun keysTheSignInServiceCantVouchForAreRefusedBeforeAnyPrompt() = runTest {
        val other = ByteArray(32).also(random::nextBytes)
        val cases = mapOf(
            "signed by another key" to binding(seed = other),
            "naming another key" to binding(kid = SecretPuts.fingerprint(ByteArray(32))),
            "another node's" to binding(node = "pi").replace("\"node\":\"pi\",\"kid\"", "\"node\":\"mac\",\"kid\""),
            "another tenant's" to binding(tenant = "t_other"),
            "not readable" to """{"binding":{"binding":"x"}}""",
        )
        for ((what, answer) in cases) {
            val signer = P256Signer(approverKeys.private)
            val node = Node(approverKeys.public)
            assertFailsWith<SecretPutProblem>(what) { putter(Issuer(answer), node, signer).put("mac", "github", "v", null, null) }
            assertTrue(signer.reasons.isEmpty(), "$what: no prompt")
            assertNull(node.plain, "$what: nothing sent")
        }
        val none = assertFailsWith<SecretPutProblem> { putter(Issuer("""{"binding":null}"""), Node(approverKeys.public)).put("mac", "github", "v", null, null) }
        assertTrue("sign-in service" in none.message!!)
    }

    @Test
    fun aReceiptThatDoesntMatchIsntSuccess() = runTest {
        val node = Node(approverKeys.public, lie = true)
        assertFailsWith<SecretPutProblem> { putter(Issuer(binding()), node).put("mac", "github", "v", null, null) }
    }

    @Test
    fun aBadNameOrVariableNeverPrompts() = runTest {
        val signer = P256Signer(approverKeys.private)
        val issuer = Issuer(binding())
        for ((name, env) in listOf("a/b" to null, "github" to "PATH", "github" to "LD_X_TOKEN")) {
            assertFailsWith<SecretPutProblem> { putter(issuer, Node(approverKeys.public), signer).put("mac", name, "v", env, null) }
        }
        assertFailsWith<SecretPutProblem> { putter(issuer, Node(approverKeys.public), signer).put("../x", "github", "v", null, null) }
        assertTrue(signer.reasons.isEmpty())
        assertTrue(issuer.asked.isEmpty())
    }

    @Test
    fun aCancelledPromptSendsNothing() = runTest {
        val node = Node(approverKeys.public)
        val cancelling = object : ApprovalSigner {
            override suspend fun make(): PublicKeys = error("not here")
            override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray = throw SignerProblem.Cancelled
            override fun remove() {}
        }
        val client = Client<Transport>(node)
        val approver = Approver(client, cancelling, "apk_1", null)
        val putter = SecretPutter(Issuer(binding()), client, approver, "https://signin.example", platformNodeSealer()!!, crypto) { 1 }
        assertFailsWith<SignerProblem.Cancelled> { putter.put("mac", "github", "v", null, null) }
        assertNull(node.plain)
    }

    @Test
    fun aNodesSigningKeyIsTheSignInServicesForThePinnedTenant() = runTest {
        // The fleet the control plane named ("default") isn't asked: the tenant is the one the service pins the key to.
        val approver = Approver(Client<Transport>(Node(approverKeys.public)), P256Signer(approverKeys.private), "apk_1", ApproverFleet("default", "Fleet", "https://signin.example/"))
        val issuer = Issuer(binding())
        val keys = IssuerSenderKeys(issuer, { approver }, crypto)
        kotlin.test.assertContentEquals(workloadPublic, keys.of("mac"))
        assertEquals(listOf("https://signin.example/workload/approver_keys/apk_1", "https://signin.example/workload/node_keys/t_acme/mac"), issuer.asked)
        assertNull(keys.of("pi"), "no binding there")
        assertNull(keys.of("../mac"), "not a node's name")
        assertNull(IssuerSenderKeys(Issuer(binding(seed = ByteArray(32).also(random::nextBytes))), { approver }, crypto).of("mac"), "signed by another key")
        assertNull(IssuerSenderKeys(issuer, { null }, crypto).of("mac"), "no approver key that counts")
    }
}
