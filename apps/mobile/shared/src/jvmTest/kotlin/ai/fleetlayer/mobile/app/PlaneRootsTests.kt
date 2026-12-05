package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.BouncyCastlePlaneRootCrypto
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.PlaneRootState
import ai.fleetlayer.mobile.core.PlaneRootVersion
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.readJson
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.test.fail
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** The phone's side of a plane root (sc-9574) against a made-up control plane that keeps the server's rules. */
class PlaneRootsTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val now = 1_765_000_000L

    /** The plane's ID from fixed card keys: the same value `fleetlayer_plane`'s test pins. */
    private val plane = "fp_6xivncmyupqlp7upwdevwlwkg4"

    /** P-256 keys in memory, signing as the Secure Enclave does (ECDSA over SHA-256, DER), with presence every time. */
    private class SoftHardware : ApproverHardware {
        val keys = LinkedHashMap<String, KeyPair>()
        val prompts = mutableListOf<String?>()
        var answer: HardwareSigned? = null

        override fun unavailable(): String? = null

        override suspend fun make(name: String, presence: Boolean) {
            check(presence) { "an admin key asks for presence" }
            keys[name] = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        }

        override fun find(name: String): HeldKey? {
            val pair = keys[name] ?: return null
            val w = (pair.public as ECPublicKey).w
            fun fixed(b: java.math.BigInteger) = b.toByteArray().let { if (it.size > 32) it.copyOfRange(it.size - 32, it.size) else ByteArray(32 - it.size) + it }
            return HeldKey(name, byteArrayOf(4) + fixed(w.affineX) + fixed(w.affineY), inHardware = true, presenceEveryUse = true, handle = pair)
        }

        override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned {
            prompts += prompt
            answer?.let { return it }
            val s = Signature.getInstance("SHA256withECDSA").apply { initSign((key.handle as KeyPair).private); update(bytes) }
            return HardwareSigned.Signature(s.sign())
        }

        override fun delete(name: String) {
            keys.remove(name)
        }
    }

    /** A control plane: its card, the root's versions, and taking a version as `plane_root::accept` does. */
    private inner class FakePlane : Transport {
        val versions = mutableListOf<PlaneRootVersion>()
        var state: PlaneRootState? = null

        /** Takes the version but loses the answer. */
        var loseAnswer = false

        /** Answers no root at all, as if it lost or hid it. */
        var hideRoot = false

        override suspend fun send(request: APIRequest): TransportResponse = when (request.path) {
            ".well-known/fleetlayer-plane" -> ok(
                """{"card":{"payload":{"v":1,"id":"$plane","genesis":"${PlaneRoot.base64url(ByteArray(32) { 1 })}",""" +
                    """"recovery_hash":"${PlaneRoot.base64url(ByteArray(32) { 2 })}","history":[],"keys":[],"issued":0,"expires":0},"kid":"k","sig":"s"}}""",
            )
            ".well-known/fleetlayer-plane-root" ->
                if (versions.isEmpty() || hideRoot) TransportResponse(404, ByteArray(0))
                else ok(JsonObject(mapOf("versions" to JsonArray(versions.map { it.toJson() }))).toString())
            "v1/plane/root" -> take(request)
            else -> TransportResponse(404, ByteArray(0))
        }

        private fun take(request: APIRequest): TransportResponse {
            val v = readJson(request.body!!.decodeToString()) { PlaneRootVersion.fromJson(it) }
            if (v.draft.version == 1L && request.headers["Authorization"] != "Bearer frs_good") {
                return TransportResponse(403, """{"error":"that setup code is wrong, used or expired"}""".encodeToByteArray())
            }
            val next = try {
                PlaneRoot.check(state, v, now, crypto)
            } catch (e: PlaneRootProblem) {
                return TransportResponse(400, """{"error":"${e.message}"}""".encodeToByteArray())
            }
            versions += v
            state = next
            if (loseAnswer) throw Exception("the connection dropped")
            return ok("{}")
        }

        private fun ok(text: String) = TransportResponse(200, text.encodeToByteArray())
    }

    private fun roots(server: Transport, hardware: SoftHardware, preferences: Preferences = MemoryPreferences()) =
        PlaneRoots(Client(server), "https://fleet.example", crypto, hardware, preferences, { now }, { "2026-12-05" })

    private suspend fun problem(block: suspend () -> Unit): String {
        try {
            block()
        } catch (e: PlaneRootProblem) {
            return e.message ?: ""
        }
        fail("expected a PlaneRootProblem")
    }

    @Test
    fun aCardsIdMustComeFromItsKeys() {
        val card = { id: String ->
            readJson(
                """{"card":{"payload":{"v":1,"id":"$id","genesis":"${PlaneRoot.base64url(ByteArray(32) { 1 })}",""" +
                    """"recovery_hash":"${PlaneRoot.base64url(ByteArray(32) { 2 })}"}}}""",
            ) { it }
        }
        assertEquals(plane, PlaneRoot.planeIdFromCard(card(plane)))
        assertFailsWith<PlaneRootProblem> { PlaneRoot.planeIdFromCard(card("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb")) }
    }

    @Test
    fun theRootIsMadeWithThisPhonesKeyAndTheKitIsShownOnce() = runTest {
        val server = FakePlane()
        val hardware = SoftHardware()
        val prefs = MemoryPreferences()
        val roots = roots(server, hardware, prefs)
        assertEquals(RootStanding.None(plane), roots.standing())

        // A wrong code: refused, and the key made for it goes.
        assertTrue("setup code is wrong" in problem { roots.make(plane, "frs_bad") })
        assertTrue(hardware.keys.isEmpty())
        // Another plane's ID than the one the person checked: nothing is made.
        assertTrue("not fp_bbbb" in problem { roots.make("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb", "frs_good") })

        val kit = roots.make(plane, " frs_good ")
        assertFalse(kit.uncertain)
        assertEquals(listOf<String?>("Make your plane's root", "Make your plane's root"), hardware.prompts)
        assertTrue(kit.code in kit.text && "fleet.example" in kit.text)
        val seed = PlaneRoot.parseRecoveryCode(kit.code)
        assertEquals(server.state!!.recovery, PlaneRoot.recoveryHash(crypto.ed25519Public(seed)))
        // The app keeps the pin and its key's name, never the recovery key.
        assertTrue(prefs.string("planeRoot.$plane")!!.let { kit.code !in it && PlaneRoot.base64url(seed) !in it })

        val made = assertIs<RootStanding.Made>(roots.standing())
        assertTrue(made.admin)
        assertEquals(1, made.state.version)
        assertTrue("has a root already" in problem { roots.make(plane, "frs_good") })
    }

    @Test
    fun aLostAnswerIsSettledByWhatThePlaneServesNext() = runTest {
        // Taken: the phone is its admin.
        val taken = FakePlane().apply { loseAnswer = true }
        val hardware = SoftHardware()
        val prefs = MemoryPreferences()
        assertTrue(roots(taken, hardware, prefs).make(plane, "frs_good").uncertain)
        taken.loseAnswer = false
        assertTrue(assertIs<RootStanding.Made>(roots(taken, hardware, prefs).standing()).admin)
        assertEquals(1, hardware.keys.size)

        // Not taken (no root served): the key goes and the phone can make it again.
        val lost = object : Transport {
            val inner = FakePlane()
            override suspend fun send(request: APIRequest): TransportResponse =
                if (request.path == "v1/plane/root") throw Exception("no connection") else inner.send(request)
        }
        val hw2 = SoftHardware()
        val prefs2 = MemoryPreferences()
        assertTrue(roots(lost, hw2, prefs2).make(plane, "frs_good").uncertain)
        assertEquals(RootStanding.None(plane), roots(lost, hw2, prefs2).standing())
        assertTrue(hw2.keys.isEmpty())
        assertNull(prefs2.string("planeRoot.$plane"))
    }

    @Test
    fun theKitMakesAnotherPhoneTheOnlyAdminAndStopsWorking() = runTest {
        val server = FakePlane()
        val first = SoftHardware()
        val firstPrefs = MemoryPreferences()
        val kit = roots(server, first, firstPrefs).make(plane, "frs_good")

        val second = SoftHardware()
        val secondRoots = roots(server, second, MemoryPreferences())
        assertFalse(assertIs<RootStanding.Made>(secondRoots.standing()).admin)
        // Another plane's kit, or a mistyped one, is refused before anything is made.
        assertTrue("isn't this plane's current one" in problem { secondRoots.recover(PlaneRoot.recoveryCode(ByteArray(32) { 7 })) })
        assertTrue("doesn't check out" in problem { secondRoots.recover(kit.code.substring(0, 5) + (if (kit.code[5] == 'A') 'B' else 'A') + kit.code.substring(6)) })
        assertTrue(second.keys.isEmpty())
        val next = secondRoots.recover(kit.code.lowercase().replace("-", " "))
        assertFalse(next.uncertain)
        val made = assertIs<RootStanding.Made>(secondRoots.standing())
        assertTrue(made.admin && made.state.recovered && made.state.version == 2L && made.state.admins.size == 1)
        // The used kit no longer works.
        assertTrue("isn't this plane's current one" in problem { secondRoots.recover(kit.code) })

        // The first phone follows the chain on, is no longer an admin, and its key goes.
        assertFalse(assertIs<RootStanding.Made>(roots(server, first, firstPrefs).standing()).admin)
        assertTrue(first.keys.isEmpty())
    }

    @Test
    fun thePinCatchesASwappedOrVanishedRoot() = runTest {
        val server = FakePlane()
        val hardware = SoftHardware()
        val prefs = MemoryPreferences()
        roots(server, hardware, prefs).make(plane, "frs_good")

        // Someone else's version 1 in its place: another root.
        val other = FakePlane()
        roots(other, SoftHardware()).make(plane, "frs_good")
        server.versions.clear()
        server.versions += other.versions
        assertTrue("is pinned" in problem { roots(server, hardware, prefs).standing() })

        server.hideRoot = true
        assertTrue("no longer serves its root" in problem { roots(server, hardware, prefs).standing() })
    }
}
