package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** A secret put as the node reads it (`fleetlayer_protocol::secret_put`): the same rules, bytes and receipt. */
class SecretPutTests {
    @Test
    fun namesAndVariablesFollowTheNodesRules() {
        for (ok in listOf("github", "GITHUB_TOKEN", "a", "x.y-z_1", "9lives", "a".repeat(64))) assertTrue(SecretPuts.nameOk(ok), ok)
        for (bad in listOf("", "-x", ".x", "_x", "a/b", "a b", "ä", "a".repeat(65))) assertFalse(SecretPuts.nameOk(bad), bad)
        for (ok in listOf("GITHUB_TOKEN", "OPENAI_API_KEY", "DB_PASSWORD", "X_PAT", "GH_CREDENTIALS", "A1_SECRET")) assertTrue(SecretPuts.envOk(ok), ok)
        for (bad in listOf("_TOKEN", "TOKEN", "PATH", "github_token", "1_TOKEN", "LD_PRELOAD_KEY", "DYLD_X_TOKEN", "A-B_KEY", "")) {
            assertFalse(SecretPuts.envOk(bad), bad)
        }
    }

    @Test
    fun theReceiptAndFingerprintAreTheNodes() {
        // Worked out with Python's hashlib, as the node's `receipt` and `wl::fingerprint` make them.
        val nonce = SecretPuts.nonce(ByteArray(32) { it.toByte() })
        assertEquals("AAECAwQFBgcICQoLDA0ODxAR", nonce)
        assertEquals("84af1273d61bd75df398658bf19f59e5ab469c01e9d063728a4b76488cabee87", SecretPuts.receipt(nonce))
        assertEquals("SHA256:630d:cd29:66c4:3366:9112:5448:bbb2:5b4f", SecretPuts.fingerprint(ByteArray(32) { it.toByte() }))
    }

    @Test
    fun theBodyCarriesEverythingTheNodeChecks() {
        val body = SecretPuts.body("mac", "gh", "s3cret \"quoted\"", "p_1", "t_acme", 1_700_000_000_000, "n", env = "GH_TOKEN", session = "s1")
        val o = Json.parseToJsonElement(body).jsonObject
        assertEquals(
            mapOf(
                "kind" to "fleetlayer.dev/secret-put/1", "action" to "put", "target" to "mac", "name" to "gh",
                "signer" to "person:p_1", "value" to "s3cret \"quoted\"", "at" to "1700000000000", "nonce" to "n",
                "env" to "GH_TOKEN", "session" to "s1", "tenant" to "t_acme",
            ),
            o.mapValues { it.value.jsonPrimitive.content },
        )
        val bare = Json.parseToJsonElement(SecretPuts.body("mac", "gh", "v", "p_1", "t", 1, "n")).jsonObject
        assertFalse("env" in bare || "session" in bare || "file" in bare)
        val message = SecretPuts.deviceMessage(body)
        assertEquals("fleetlayer-secret-put/device/1\u0000$body", message.decodeToString())
    }

    @Test
    fun theSignInServicesAnswerAboutTheKeyMustBeAboutIt() {
        assertEquals(ApproverPin("t_acme", "p_1"), SecretPuts.approverPin("""{"key":"apk_1","tenant":"t_acme","person":"p_1","signKey":"x"}""", "apk_1"))
        assertFailsWith<SecretPutProblem> { SecretPuts.approverPin("""{"key":"apk_2","tenant":"t","person":"p_1"}""", "apk_1") }
        assertFailsWith<SecretPutProblem> { SecretPuts.approverPin("""{"key":"apk_1","tenant":"../x","person":"p_1"}""", "apk_1") }
        assertFailsWith<SecretPutProblem> { SecretPuts.approverPin("not json", "apk_1") }
    }

    @Test
    fun theNodesAnswerIsHeldToTheReceipt() {
        val nonce = "AAECAwQFBgcICQoLDA0ODxAR"
        val receipt = SecretPuts.receipt(nonce)
        assertEquals(SecretPutAnswer(told = true), SecretPuts.answer("""{"ok":true,"receipt":"$receipt","told":true}""", nonce))
        assertEquals(SecretPutAnswer(told = false), SecretPuts.answer("""{"ok":true,"receipt":"$receipt"}""", nonce))
        val wrong = assertFailsWith<SecretPutProblem> { SecretPuts.answer("""{"ok":true,"receipt":"00"}""", nonce) }
        assertTrue("receipt" in wrong.message!!)
        val refused = assertFailsWith<SecretPutProblem> { SecretPuts.answer("""{"ok":false,"error":"this node is p_2's\u0007"}""", nonce) }
        assertEquals("this node is p_2's", refused.message)
        assertFailsWith<SecretPutProblem> { SecretPuts.answer("<html>", nonce) }
    }
}
