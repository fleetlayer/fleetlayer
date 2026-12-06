package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.ApproverFleet
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.SealKeyAdds
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** Adding this phone as a reader at the sign-in service (sc-10382), with a real P-256 key as the approver key. */
class SummaryReadingTests {
    private val keys = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
    private val recipient = "age1pq1" + "q".repeat(60)

    private class Key(private val r: String?) : SealingKey {
        override fun recipient(): String? = r
        override fun open(file: ByteArray): ByteArray? = null
    }

    private inner class Signer(var cancel: Boolean = false) : ApprovalSigner {
        val reasons = mutableListOf<String>()
        override suspend fun make(): PublicKeys = error("not here")
        override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray {
            assertEquals(ApproverKeyKind.SIGN, with)
            reasons += reason
            if (cancel) throw SignerProblem.Cancelled
            return Signature.getInstance("SHA256withECDSA").run {
                initSign(keys.private)
                update(bytes)
                sign()
            }
        }
        override fun remove() {}
    }

    private class Sheet(var back: String?) : SignIn {
        val visited = mutableListOf<Pair<String, String>>()
        override suspend fun service(fleet: String): String? = null
        override suspend fun run(service: String): String? = null
        override suspend fun open(page: String, callbackScheme: String) {}
        override suspend fun passkeyAgain(fleet: String): PasskeyAgain = PasskeyAgain.Done
        override suspend fun visit(page: String, callbackScheme: String): String? {
            visited += page to callbackScheme
            return back
        }
    }

    private class Issuer(var discovered: String = "https://signin.example") : IssuerReads {
        override suspend fun get(url: String): Pair<Int, String> = when (url) {
            "https://signin.example/.well-known/openid-configuration" -> 200 to """{"issuer":"$discovered","authorization_endpoint":"x"}"""
            "https://signin.example/workload/approver_keys/apk_1" -> 200 to """{"key":"apk_1","tenant":"t_acme","person":"p_sam","signKey":"x"}"""
            else -> 404 to "{}"
        }
    }

    private object Nowhere : Transport {
        override suspend fun send(request: ai.fleetlayer.mobile.core.APIRequest): TransportResponse = error("the control plane isn't asked")
    }

    private fun approver(signer: Signer, issuer: String? = "https://signin.example/") =
        Approver(Client<Transport>(Nowhere), signer, "apk_1", ApproverFleet("t_acme", "Acme", issuer))

    private fun reading(sheet: Sheet, store: PhoneStore = MemoryStore(), issuer: Issuer = Issuer(), key: SealingKey = Key(recipient)) =
        SummaryReading(issuer, key, sheet, store, "Sam\u202e's iPhone", now = { 1_700_000_000_000 })

    private fun param(link: String, name: String): String =
        link.substringAfter("?").split("&").first { it.startsWith("$name=") }.substringAfter("=")

    @Test
    fun theAddIsSignedOverTheDomainAndTheBodyAndOpenedAtTheService() = runTest {
        val sheet = Sheet("ai.fleetlayer.mobile://seal-key?status=added")
        val signer = Signer()
        val store = MemoryStore()
        val reading = reading(sheet, store)
        assertFalse(reading.isAdded("apk_1"))
        reading.add(approver(signer))
        assertNull(reading.problem)
        val (link, scheme) = sheet.visited.single()
        assertEquals("ai.fleetlayer.mobile", scheme)
        assertTrue(link.startsWith("https://signin.example/account/devices/add?body="))
        assertEquals("ai.fleetlayer.mobile", param(link, "callback"))
        val body = Base64.getUrlDecoder().decode(param(link, "body"))
        val sig = Base64.getUrlDecoder().decode(param(link, "sig"))
        assertFalse(param(link, "body").endsWith("=") || param(link, "sig").endsWith("="), "no padding")
        val ok = Signature.getInstance("SHA256withECDSA").run {
            initVerify(keys.public)
            update("fleetlayer-seal-key/device/1\u0000".encodeToByteArray() + body)
            verify(sig)
        }
        assertTrue(ok, "ES256 over the domain and the exact body bytes")
        val o = Json.parseToJsonElement(body.decodeToString()).jsonObject.mapValues { it.value.jsonPrimitive.content }
        assertEquals(
            mapOf(
                "v" to "1", "issuer" to "https://signin.example", "tenant" to "t_acme", "person" to "p_sam", "approverKey" to "apk_1",
                "recipient" to recipient, "name" to "Sam's iPhone", "at" to "1700000000000",
            ),
            o,
        )
        assertTrue(reading.isAdded("apk_1"))
        assertFalse(reading.isAdded("apk_2"), "a new approver key adds again")
        // Kept: the next launch knows it.
        assertTrue(reading(Sheet(null), store).isAdded("apk_1"))
        assertEquals(listOf("Read your machines' summaries on this phone"), signer.reasons)
    }

    @Test
    fun aCancelledPageOrAClosedSheetAddsNothing() = runTest {
        for (back in listOf("ai.fleetlayer.mobile://seal-key?status=cancelled", null)) {
            val reading = reading(Sheet(back))
            reading.add(approver(Signer()))
            assertFalse(reading.isAdded("apk_1"), "$back")
            assertNull(reading.problem)
        }
        val sheet = Sheet("ai.fleetlayer.mobile://seal-key?status=added")
        val cancelled = reading(sheet)
        cancelled.add(approver(Signer(cancel = true)))
        assertTrue(sheet.visited.isEmpty(), "a cancelled prompt opens no page")
        assertNull(cancelled.problem)
    }

    @Test
    fun theIssuerIsAsDiscoveredAndNothingIsSignedWithoutOne() = runTest {
        val sheet = Sheet("ai.fleetlayer.mobile://seal-key?status=added")
        val signer = Signer()
        // Discovery naming another service: no prompt, no page.
        val other = reading(sheet, issuer = Issuer(discovered = "https://elsewhere.example"))
        other.add(approver(signer))
        assertNotNull(other.problem)
        // No https sign-in service, or no key the service takes.
        val none = reading(sheet)
        none.add(approver(signer, issuer = null))
        assertNotNull(none.problem)
        val noKey = reading(sheet, key = Key("age1qqqq"))
        noKey.add(approver(signer))
        assertNotNull(noKey.problem)
        assertTrue(signer.reasons.isEmpty())
        assertTrue(sheet.visited.isEmpty())
        // Discovery's spelling is what's signed, with its trailing slash.
        val slash = Sheet("ai.fleetlayer.mobile://seal-key?status=added")
        reading(slash, issuer = Issuer(discovered = "https://signin.example/")).add(approver(Signer()))
        val body = Base64.getUrlDecoder().decode(param(slash.visited.single().first, "body")).decodeToString()
        assertTrue("\"issuer\":\"https://signin.example/\"" in body, body)
        assertEquals(SealKeyAdds.fingerprint(recipient), reading(slash).fingerprint)
    }
}
