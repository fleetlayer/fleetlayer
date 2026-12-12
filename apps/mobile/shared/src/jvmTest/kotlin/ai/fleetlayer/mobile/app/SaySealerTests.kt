package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.ApproverFleet
import ai.fleetlayer.mobile.core.BouncyCastlePlaneRootCrypto
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.MessagesKeyAdds
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.SealedSays
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.platformNodeSealer
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.PublicKey
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/**
 * Sealing what the person says (sc-10486 stage 3) with real keys: the messages key vouched for once by the approver key
 * at a stand-in sign-in service, each say signed with it under the say's domain and sealed to the node's two keys, and
 * the guard against falling back to the clear once a machine has had a sealed message.
 */
class SaySealerTests {
    private val node = SealedNode()
    private val approverKeys: KeyPair =
        KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
    private val hardware = SoftHardware(presenceOnly = false)

    /** The approver key: every signature is one prompt, recorded with its reason; `cancel` turns it down. */
    private inner class Signer(var cancel: Boolean = false) : ApprovalSigner {
        val prompts = mutableListOf<Pair<ApproverKeyKind, String>>()
        override suspend fun make(): PublicKeys = error("not here")
        override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray {
            prompts += with to reason
            if (cancel) throw SignerProblem.Cancelled
            return Signature.getInstance("SHA256withECDSA").run { initSign(approverKeys.private); update(bytes); sign() }
        }
        override fun remove() {}
    }

    /** The fleet's sign-in service: pins the approver key, serves the node's keys, keeps the messages key it's vouched. */
    private inner class SignIn : IssuerReads, IssuerPosts {
        var bindings = node.binding()
        var kept: String? = null
        var postStatus = 200
        var down = false
        val posted = mutableListOf<String>()

        override suspend fun get(url: String): Pair<Int, String> {
            if (down) throw IllegalStateException("down")
            return when (url) {
                "$ISSUER/workload/approver_keys/apk_1" -> 200 to """{"key":"apk_1","tenant":"t_acme","person":"p_1","signKey":"x"}"""
                "$ISSUER/workload/node_keys/t_acme/mac" -> 200 to bindings
                "$ISSUER/workload/messages_keys/apk_1" -> kept?.let { 200 to """{"key":"apk_1","messagesKey":"$it","body":"b","sig":"s"}""" } ?: (404 to "{}")
                else -> 404 to "{}"
            }
        }

        override suspend fun postJson(url: String, body: String): Pair<Int, String> {
            if (down) throw IllegalStateException("down")
            assertEquals("$ISSUER/workload/messages_keys", url)
            posted += body
            val o = Json.parseToJsonElement(body).jsonObject
            val vouch = Base64.getUrlDecoder().decode(o["body"]!!.jsonPrimitive.content)
            val sig = Base64.getUrlDecoder().decode(o["sig"]!!.jsonPrimitive.content)
            assertTrue(verifies(approverKeys.public, MessagesKeyAdds.message(vouch), sig), "signed by the approver key, under its own domain")
            val add = Json.parseToJsonElement(vouch.decodeToString()).jsonObject
            assertEquals(setOf("v", "issuer", "tenant", "person", "approverKey", "messagesKey", "at"), add.keys)
            assertEquals(listOf(ISSUER, "t_acme", "p_1", "apk_1"), listOf("issuer", "tenant", "person", "approverKey").map { add[it]!!.jsonPrimitive.content })
            if (postStatus in 200..299) kept = add["messagesKey"]!!.jsonPrimitive.content
            return postStatus to "{}"
        }
    }

    private object NoPlane : Transport {
        override suspend fun send(request: APIRequest): TransportResponse = error("the control plane isn't asked")
    }

    private var takesSealed = true

    private fun sealer(signIn: SignIn, signer: Signer, prefs: Preferences = MemoryPreferences(), address: String = PLANE): SaySealer {
        val approver = Approver(Client<Transport>(NoPlane), signer, "apk_1", ApproverFleet("default", "Fleet", "$ISSUER/"))
        val target = { to: String -> if (to == "ops@mac") SealTarget("mac", "sid-1", takesSealed) else null }
        return SaySealer(
            signIn, signIn, { SealingAs.of(approver) }, MessagesKey(hardware, "tag"), platformNodeSealer(), BouncyCastlePlaneRootCrypto, target,
            SealedNodes(prefs, address),
        ) { 1_700_000_000_000 }
    }

    private fun message(id: String, text: String = "hello", to: String = "ops@mac") =
        OutboxMessage(id = id, to = to, text = text, createdAt = Instant.fromEpochMilliseconds(0), ifStatusChangedAt = null)

    private fun verifies(key: PublicKey, bytes: ByteArray, sig: ByteArray): Boolean =
        Signature.getInstance("SHA256withECDSA").run { initVerify(key); update(bytes); verify(sig) }

    @Test
    fun theFirstMessageAsksOnceAndEverySayIsSignedWithTheMessagesKeyAndSealed() = runTest {
        val (signIn, signer) = SignIn() to Signer()
        val s = sealer(signIn, signer)
        val sealed = assertIs<Sealing.Sealed>(s.seal(message("m-1"), emptyList(), emptyList()))
        // One prompt, the approver key's, for the vouch: never for the say.
        assertEquals(listOf(ApproverKeyKind.SIGN to SaySealer.PROMPT), signer.prompts)
        assertEquals(1, signIn.posted.size)

        val signed = Json.parseToJsonElement(node.open(sealed.sealed).decodeToString()).jsonObject
        assertEquals("messages", signed["signedWith"]!!.jsonPrimitive.content)
        assertEquals(mapOf("person" to "p_1", "approverKey" to "apk_1"), signed["device"]!!.jsonObject.mapValues { it.value.jsonPrimitive.content })
        val body = signed["body"]!!.jsonPrimitive.content
        val p = Json.parseToJsonElement(body).jsonObject
        assertEquals(
            mapOf("kind" to SealedSays.KIND, "node" to "mac", "session" to "sid-1", "id" to "m-1", "person" to "p_1", "via" to SealedSays.VIA, "text" to "hello"),
            p.filterKeys { it != "at" }.mapValues { it.value.jsonPrimitive.content },
        )
        // Signed by the messages key the sign-in service keeps, under the say's domain only.
        val messagesKey = hardware.keys["tag.messages"]!!.public
        assertEquals(Base64.getEncoder().encodeToString(hardware.find("tag.messages")!!.publicKey), signIn.kept)
        val sig = Base64.getUrlDecoder().decode(signed["sig"]!!.jsonPrimitive.content)
        assertTrue(verifies(messagesKey, SealedSays.deviceMessage(body), sig))
        assertTrue(!verifies(messagesKey, body.encodeToByteArray(), sig), "never the body alone")
        assertTrue(!verifies(approverKeys.public, SealedSays.deviceMessage(body), sig), "never the approver key")

        // The next message: no prompt, no new vouch.
        assertIs<Sealing.Sealed>(s.seal(message("m-2"), emptyList(), emptyList()))
        assertEquals(1, signer.prompts.size)
        assertEquals(1, signIn.posted.size)
    }

    @Test
    fun aMachineThatHadASealedMessageNeverGetsOneInTheClear() = runTest {
        val (signIn, signer) = SignIn() to Signer()
        val prefs = MemoryPreferences()
        // Before any: a machine that doesn't take sealed messages gets them in the clear, as before.
        takesSealed = false
        assertEquals(Sealing.Clear, sealer(signIn, signer, prefs).seal(message("m-1"), emptyList(), emptyList()))
        takesSealed = true
        assertIs<Sealing.Sealed>(sealer(signIn, signer, prefs).seal(message("m-2"), emptyList(), emptyList()))
        // After one, remembered for the fleet's address: the capability hidden, the keys withheld, the session unlisted.
        takesSealed = false
        val hidden = assertIs<Sealing.Refused>(sealer(signIn, signer, prefs).seal(message("m-3"), emptyList(), emptyList()))
        assertTrue("mac" in hidden.why && "sealed" in hidden.why, hidden.why)
        takesSealed = true
        signIn.bindings = """{"binding":null}"""
        assertIs<Sealing.Refused>(sealer(signIn, signer, prefs).seal(message("m-4"), emptyList(), emptyList()))
        assertIs<Sealing.Refused>(sealer(signIn, signer, prefs).seal(message("m-5", to = "gone@mac"), emptyList(), emptyList()))
        // The sign-in service out of reach: tried again later, never in the clear.
        signIn.bindings = node.binding()
        signIn.down = true
        assertIs<Sealing.TryLater>(sealer(signIn, signer, prefs).seal(message("m-6"), emptyList(), emptyList()))
        // Another fleet's address hasn't sealed there: out of reach before any, it goes in the clear.
        assertEquals(Sealing.Clear, sealer(signIn, signer, prefs, "https://other.example").seal(message("m-7"), emptyList(), emptyList()))
    }

    @OptIn(ExperimentalUuidApi::class)
    @Test
    fun signingOutAndBackInKeepsTheMachinesSealedTo() = runTest {
        // As on Android: the first fleet's files and the phone's preferences share the app's folder.
        val root = Folder(temporaryPath() + "/fleetlayer-test-" + Uuid.random().toString())
        try {
            val (signIn, signer) = SignIn() to Signer()
            val fleet = FileStore(root, "")
            fleet.write("outbox", "[]")
            assertIs<Sealing.Sealed>(sealer(signIn, signer, FilePreferences(root)).seal(message("m-1"), emptyList(), emptyList()))
            // Signed out: the fleet's own files go (AppModel's forget), the machines sealed to stay.
            fleet.clear()
            assertEquals(null, FileStore(root, "").read("outbox"))
            // Back in, with a control plane that now hides the machine's keys: still refused, never in the clear.
            takesSealed = false
            val again = sealer(signIn, signer, FilePreferences(root))
            assertEquals(SealMark.Blocked("mac"), again.mark("ops@mac"))
            assertIs<Sealing.Refused>(again.seal(message("m-2"), emptyList(), emptyList()))
            // The address is the key, however it was written.
            assertIs<Sealing.Refused>(sealer(signIn, signer, FilePreferences(root), "$PLANE/").seal(message("m-3"), emptyList(), emptyList()))
        } finally {
            root.delete()
        }
    }

    @Test
    fun theComposerSaysWhenAMessageGoesClearOrWontGo() = runTest {
        val (signIn, signer) = SignIn() to Signer()
        val prefs = MemoryPreferences()
        val s = sealer(signIn, signer, prefs)
        assertEquals(SealMark.Sealed, s.mark("ops@mac"))
        takesSealed = false
        assertEquals(SealMark.Clear("mac"), s.mark("ops@mac"))
        assertEquals(SealMark.Clear("mac"), s.mark("gone@mac"))
        takesSealed = true
        assertIs<Sealing.Sealed>(s.seal(message("m-1"), emptyList(), emptyList()))
        takesSealed = false
        assertEquals(SealMark.Blocked("mac"), s.mark("ops@mac"), "sealed to before: it won't go")
        assertEquals(SealMark.Blocked("mac"), s.mark("gone@mac"))
        // No approver key that counts: before any seal, it goes clear, and says so.
        val none = SaySealer(
            signIn, signIn, { null }, MessagesKey(hardware, "tag"), platformNodeSealer(), BouncyCastlePlaneRootCrypto,
            { to -> if (to == "ops@pi") SealTarget("pi", "sid-2", true) else null }, SealedNodes(prefs, PLANE),
        ) { 1 }
        assertEquals(SealMark.Clear(null), none.mark("ops@pi"))
        assertEquals(SealMark.Blocked("mac"), none.mark("ops@mac"))
    }

    @Test
    fun aDeclinedPromptIsAskedAgainForAMachineSealedToBefore() = runTest {
        val signIn = SignIn()
        val prefs = MemoryPreferences()
        assertIs<Sealing.Sealed>(sealer(signIn, Signer(), prefs).seal(message("m-1"), emptyList(), emptyList()))
        // The phone reinstalled its key: a new vouch is needed, and she turns the prompt down.
        hardware.delete("tag.messages")
        val signer = Signer(cancel = true)
        val s = sealer(signIn, signer, prefs)
        assertEquals(SealMark.Sealed, s.mark("ops@mac"))
        assertEquals(Sealing.Refused(SaySealer.NOT_SET_UP), s.seal(message("m-2"), emptyList(), emptyList()))
        assertEquals(Sealing.Refused(SaySealer.NOT_SET_UP), s.seal(message("m-3"), emptyList(), emptyList()))
        assertEquals(2, signer.prompts.size, "asked again: there's no other way to reach that machine")
    }

    @Test
    fun turningThePromptDownSendsInTheClearAndIsntAskedAgainThisRun() = runTest {
        val (signIn, signer) = SignIn() to Signer(cancel = true)
        val s = sealer(signIn, signer)
        assertEquals(Sealing.Clear, s.seal(message("m-1"), emptyList(), emptyList()))
        assertEquals(Sealing.Clear, s.seal(message("m-2"), emptyList(), emptyList()))
        assertEquals(1, signer.prompts.size)
        assertTrue(signIn.posted.isEmpty())
    }

    @Test
    fun itsOwnVouchKeptAlreadyCountsAsKept() = runTest {
        val (signIn, signer) = SignIn() to Signer()
        // The answer to an earlier post was lost: the service has it, and answers this one 409.
        hardware.make("tag.messages", presence = false)
        signIn.kept = Base64.getEncoder().encodeToString(hardware.find("tag.messages")!!.publicKey)
        signIn.postStatus = 409
        // Kept already: no prompt at all.
        assertIs<Sealing.Sealed>(sealer(signIn, signer).seal(message("m-1"), emptyList(), emptyList()))
        assertTrue(signer.prompts.isEmpty())
        // Kept as another key (the phone reinstalled): vouched for again, and a 409 with its own key kept counts.
        hardware.make("tag.messages", presence = false)
        val fresh = SignIn().also { it.kept = "AAAA"; it.postStatus = 409 }
        val s = sealer(fresh, signer)
        assertIs<Sealing.Clear>(s.seal(message("m-2"), emptyList(), emptyList()), "409 with someone else's kept: not set up")
    }

    /** The share sheet's sealer (sc-12541): the same key and sign-in service, and nothing that can vouch. */
    private fun shareSheet(signIn: SignIn, prefs: Preferences = MemoryPreferences(), keys: ApproverHardware = hardware): SaySealer {
        val target = { to: String -> if (to == "ops@mac") SealTarget("mac", "sid-1", takesSealed) else null }
        return SaySealer(
            signIn, signIn, { SealingAs("apk_1", "$ISSUER/") }, MessagesKey(keys, "tag"), platformNodeSealer(), BouncyCastlePlaneRootCrypto, target,
            SealedNodes(prefs, PLANE),
        ) { 1_700_000_000_000 }
    }

    @Test
    fun theShareSheetSealsWithTheKeyTheAppVouchedForAndNeverMakesOne() = runTest {
        val signIn = SignIn()
        // Before the app has set the key up: nothing is made or vouched, and it isn't sealed.
        assertIs<Sealing.Clear>(shareSheet(signIn).seal(message("m-0"), emptyList(), emptyList()))
        assertTrue(hardware.keys.isEmpty(), "no key made")
        assertTrue(signIn.posted.isEmpty(), "nothing vouched")

        // The app sets it up (one prompt), then the share sheet seals with the same key, with no prompt of its own.
        val signer = Signer()
        assertIs<Sealing.Sealed>(sealer(signIn, signer).seal(message("m-1"), emptyList(), emptyList()))
        val sealed = assertIs<Sealing.Sealed>(shareSheet(signIn).seal(message("m-2"), emptyList(), emptyList()))
        assertEquals(1, signer.prompts.size)
        assertEquals(1, signIn.posted.size)
        val signed = Json.parseToJsonElement(node.open(sealed.sealed).decodeToString()).jsonObject
        val sig = Base64.getUrlDecoder().decode(signed["sig"]!!.jsonPrimitive.content)
        val messagesKey = hardware.keys["tag.messages"]!!.public
        assertTrue(verifies(messagesKey, SealedSays.deviceMessage(signed["body"]!!.jsonPrimitive.content), sig))
    }

    @Test
    fun theShareSheetWontSendInTheClearToAMachineItSealedToBefore() = runTest {
        val signIn = SignIn()
        val prefs = MemoryPreferences()
        assertIs<Sealing.Sealed>(sealer(signIn, Signer()).seal(message("m-1"), emptyList(), emptyList()))
        assertIs<Sealing.Sealed>(shareSheet(signIn, prefs).seal(message("m-2"), emptyList(), emptyList()))
        // The key went (a new phone, a reset): the share sheet can't set it up, and won't fall back to the clear.
        hardware.delete("tag.messages")
        assertEquals(Sealing.Refused(SaySealer.NOT_SET_UP), shareSheet(signIn, prefs).seal(message("m-3"), emptyList(), emptyList()))
    }

    @Test
    fun beforeTheFleetHasAnsweredAMessageWaitsForItsList() = runTest {
        val signIn = SignIn()
        val prefs = MemoryPreferences()
        assertIs<Sealing.Sealed>(sealer(signIn, Signer(), prefs).seal(message("m-1"), emptyList(), emptyList()))
        // The app starting, with a message the share sheet left: the fleet hasn't listed its sessions yet.
        var listed = false
        val starting = SaySealer(
            signIn, signIn, { SealingAs("apk_1", "$ISSUER/") }, MessagesKey(hardware, "tag"), platformNodeSealer(), BouncyCastlePlaneRootCrypto,
            { null }, SealedNodes(prefs, PLANE), { listed },
        ) { 1 }
        assertEquals(Sealing.TryLater(SaySealer.NOT_LISTED), starting.seal(message("m-2"), emptyList(), emptyList()))
        listed = true
        assertEquals(Sealing.Refused(SaySealer.NO_SESSION), starting.seal(message("m-2"), emptyList(), emptyList()), "listed, and not there: gone")
    }

    @Test
    fun makingTheKeyInItsNewPlaceRemovesTheOneInItsOldPlace() = runTest {
        val old = SoftHardware(presenceOnly = false)
        MessagesKey(old, "tag").make()
        assertTrue(old.keys.containsKey("tag.messages"))
        MessagesKey(hardware, "tag", previous = old).make()
        assertTrue(hardware.keys.containsKey("tag.messages"))
        assertTrue(!old.keys.containsKey("tag.messages"), "the old one goes")
    }

    @Test
    fun theApproverKeyVouchesUnderItsOwnDomainOnly() = runTest {
        val signer = Signer()
        val approver = Approver(Client<Transport>(NoPlane), signer, "apk_1", null)
        val body = """{"v":1}""".encodeToByteArray()
        val sig = approver.signMessagesKey(body, "why")
        assertTrue(verifies(approverKeys.public, MessagesKeyAdds.message(body), sig))
        assertTrue(!verifies(approverKeys.public, SealedSays.deviceMessage(body.decodeToString()), sig))
        assertEquals(listOf(ApproverKeyKind.SIGN to "why"), signer.prompts)
    }

    private companion object {
        const val ISSUER = "https://signin.example"
        const val PLANE = "https://fleet.example"
    }
}
