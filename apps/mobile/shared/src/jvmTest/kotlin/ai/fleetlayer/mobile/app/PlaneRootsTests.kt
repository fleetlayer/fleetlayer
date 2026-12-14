package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.BouncyCastlePlaneRootCrypto
import ai.fleetlayer.mobile.core.BrowserKeys
import ai.fleetlayer.mobile.core.BrowserPerson
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootAlg
import ai.fleetlayer.mobile.core.PlaneRootAdmin
import ai.fleetlayer.mobile.core.PlaneRootPin
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.PlaneRootState
import ai.fleetlayer.mobile.core.PlaneRootVersion
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.sha256
import java.security.KeyPairGenerator
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import kotlin.test.Test
import kotlin.test.assertContains
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.test.fail
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** The phone's side of a plane root (sc-9574) against a made-up control plane that keeps the server's rules. */
class PlaneRootsTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val now = 1_765_000_000L

    /** The plane's ID from fixed card keys: the same value `fleetlayer_plane`'s test pins. */
    private val plane = "fp_6xivncmyupqlp7upwdevwlwkg4"

    private companion object {
        const val LOG_KEY = "fleetlayer-keys-v2/0123456789abcdef+1a2b3c4d+AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/AbCdEfG="
    }

    /** A control plane: its card, the root's versions, and taking a version as `plane_root::accept` does. */
    private inner class FakePlane : Transport {
        val versions = mutableListOf<PlaneRootVersion>()
        var state: PlaneRootState? = null

        /** Takes the version but loses the answer. */
        var loseAnswer = false

        /** Answers no root at all, as if it lost or hid it. */
        var hideRoot = false

        /** Serves only this many versions, holding the rest back. */
        var serve: Int? = null

        /** After taking a version, answers this status instead of 200 (a proxy's 503, a lying plane's 400). */
        var answerAfter: Int? = null

        /** Refuses with this status without taking it. */
        var refuse: Int? = null

        /** The card's keys (fixed bytes): another genesis is another plane's card. */
        var genesis: Byte = 1

        /** A hosted cell's plane, waiting for its owner: no card until `v1/plane/init` gives it its recovery key. */
        var waiting = false

        /** The recovery key the signer made the plane's keys around. */
        var initKey: ByteArray? = null

        /** Makes the keys but loses the init's answer. */
        var loseInit = false

        val recoveryHash: ByteArray get() = initKey?.let { sha256(it) } ?: ByteArray(32) { 2 }

        /** A plane set up from its owner's kit shows a kit card (`fk_`); a lying host can show an `fp_` one instead. */
        var kitCard: Boolean? = null
        val kit: Boolean get() = kitCard ?: (initKey != null)

        /** The kit proof version 1 came with, served beside the root; `proof` replaces it (null: none served). */
        var kitProof: JsonElement? = null
        var proof: (JsonElement?) -> JsonElement? = { it }

        val id: String get() = PlaneRoot.planeId(ByteArray(32) { genesis }, recoveryHash, kit)

        override suspend fun send(request: APIRequest): TransportResponse = when (request.path) {
            ".well-known/fleetlayer-plane" -> if (waiting && initKey == null) {
                TransportResponse(503, """{"state":"waiting"}""".encodeToByteArray())
            } else {
                ok(
                    """{"card":{"payload":{"v":1,"id":"$id",""" +
                        """"genesis":"${PlaneRoot.base64url(ByteArray(32) { genesis })}",""" +
                        """"recovery_hash":"${PlaneRoot.base64url(recoveryHash)}",""" + (if (kit) """"recovery":"kit",""" else "") +
                        """"history":[],"keys":[],"issued":0,"expires":0},"kid":"k","sig":"s"}}""",
                )
            }
            "v1/plane/init" -> init(request)
            ".well-known/fleetlayer-plane-root" ->
                if (versions.isEmpty() || hideRoot) TransportResponse(404, ByteArray(0))
                else ok(
                    JsonObject(
                        listOfNotNull(
                            "versions" to JsonArray(versions.take(serve ?: versions.size).map { it.toJson() }),
                            proof(kitProof)?.let { "kit_proof" to it },
                        ).toMap(),
                    ).toString(),
                )
            "v1/plane/root" -> take(request)
            else -> TransportResponse(404, ByteArray(0))
        }

        /** As `plane::init` does: the code checked and not used up, the same key answers the same plane, another gets 409. */
        private fun init(request: APIRequest): TransportResponse {
            val ask = readJson(request.body!!.decodeToString()) { it as JsonObject }
            if ((ask["setup_code"] as JsonPrimitive).content != "frs_good") {
                return TransportResponse(401, """{"error":"that setup code is wrong, used or expired"}""".encodeToByteArray())
            }
            val key = PlaneRoot.unbase64url((ask["recovery_public"] as JsonPrimitive).content)!!
            initKey?.let { if (!it.contentEquals(key)) return TransportResponse(409, """{"error":"the plane signer: this plane's keys were made already, around another recovery key"}""".encodeToByteArray()) }
            initKey = key
            if (loseInit) {
                loseInit = false
                throw Exception("the connection dropped")
            }
            return ok("""{"plane_id":"$id"}""")
        }

        private fun take(request: APIRequest): TransportResponse {
            val v = readJson(request.body!!.decodeToString()) { PlaneRootVersion.fromJson(it) }
            refuse?.let { return TransportResponse(it, """{"error":"not today"}""".encodeToByteArray()) }
            if (v.draft.version == 1L && request.headers["Authorization"] != "Bearer frs_good") {
                return TransportResponse(403, """{"error":"that setup code is wrong, used or expired"}""".encodeToByteArray())
            }
            if (v.draft.version == 1L && initKey != null && !kitProven(v, request.headers[PlaneRoot.KIT_PROOF_HEADER])) {
                return TransportResponse(403, """{"error":"version 1 of a plane set up by its owner needs its kit's proof"}""".encodeToByteArray())
            }
            val next = try {
                PlaneRoot.check(state, v, now, crypto)
            } catch (e: PlaneRootProblem) {
                return TransportResponse(400, """{"error":"${e.message}"}""".encodeToByteArray())
            }
            if (v.draft.version == 1L) {
                kitProof = request.headers[PlaneRoot.KIT_PROOF_HEADER]?.let { readJson(PlaneRoot.unbase64url(it)!!.decodeToString()) { j -> j } }
            }
            versions += v
            state = next
            if (loseAnswer) throw Exception("the connection dropped")
            answerAfter?.let { return TransportResponse(it, """{"error":"upstream reset"}""".encodeToByteArray()) }
            return ok("{}")
        }

        /** As `fleetlayer_plane::kit` checks it: both recovery keys the plane knows, each signing the plane and version 1. */
        private fun kitProven(v: PlaneRootVersion, header: String?): Boolean {
            val proof = header?.let { PlaneRoot.unbase64url(it) }?.let { readJson(it.decodeToString()) { j -> j as JsonObject } } ?: return false
            fun bytes(name: String) = PlaneRoot.unbase64url((proof[name] as JsonPrimitive).content)!!
            val root = bytes("root_recovery")
            val plane = bytes("plane_recovery")
            if (!plane.contentEquals(initKey) || PlaneRoot.recoveryHash(root) != v.draft.recovery) return false
            val lines = listOf(
                "plane" to v.draft.plane, "version" to PlaneRoot.hash(v.draft.bytes),
                "root_recovery" to PlaneRoot.base64url(root), "plane_recovery" to PlaneRoot.base64url(plane),
            )
            val signed = ("fleetlayer plane root kit v1\n" + lines.joinToString("") { (n, x) -> "$n ${x.encodeToByteArray().size}:$x\n" }).encodeToByteArray()
            return crypto.ed25519Verify(root, signed, bytes("root_sig")) && crypto.ed25519Verify(plane, signed, bytes("plane_sig"))
        }

        private fun ok(text: String) = TransportResponse(200, text.encodeToByteArray())
    }

    private fun roots(server: Transport, hardware: SoftHardware, preferences: Preferences = MemoryPreferences(), secrets: TokenStore = MemoryTokens()) =
        PlaneRoots(Client(server), "https://fleet.example", crypto, hardware, preferences, { now }, { "2026-12-05" }, secrets)

    private suspend fun problem(block: suspend () -> Unit): String {
        try {
            block()
        } catch (e: PlaneRootProblem) {
            return e.message ?: ""
        }
        fail("expected a PlaneRootProblem")
    }

    /** A plane with a dashboard that pairs browsers as docs/browser-keys.md says: the statement signed by a current admin. */
    private inner class BrowserPlane(val inner: FakePlane, var dashboard: String? = "https://dash.example.com") : Transport {
        val paired = mutableListOf<Map<String, String>>()
        val revoked = mutableListOf<String>()

        override suspend fun send(request: APIRequest): TransportResponse = when {
            request.path == ".well-known/fleetlayer" ->
                TransportResponse(200, (if (dashboard == null) "{}" else """{"dashboard":"$dashboard"}""").encodeToByteArray())
            request.path.startsWith("v1/browser_keys") -> statement(request)
            else -> inner.send(request)
        }

        private fun statement(request: APIRequest): TransportResponse {
            val body = readJson(request.body!!.decodeToString()) { it.asObject() }
            val st = body["statement"]!!.asObject()
            val fields = st.keys.associateWith { k -> st[k]!!.toString().trim('"') }
            val (header, order) = when {
                request.method == "DELETE" -> BrowserKeys.REVOKE to listOf("plane", "root", "kid", "at", "by")
                request.path.endsWith("/list") -> BrowserKeys.LIST to listOf("plane", "root", "at", "by")
                else -> BrowserKeys.ENROL to listOf("plane", "root", "key", "origin", "label", "handle", "person", "name", "scope", "at", "by")
            }
            val bytes = BrowserKeys.statement(header, order.map { it to fields.getValue(it) })
            val state = inner.state!!
            val admin = state.admins.firstOrNull { it.kid == fields["by"] } ?: return TransportResponse(403, "not an admin".encodeToByteArray())
            if (!crypto.p256Verify(PlaneRoot.unbase64url(admin.key)!!, bytes, PlaneRoot.unbase64url(body["sig"]!!.asString())!!)) {
                return TransportResponse(403, "bad signature".encodeToByteArray())
            }
            if (fields["root"] != state.root || fields["plane"] != state.plane) return TransportResponse(403, "wrong root".encodeToByteArray())
            return when {
                request.method == "DELETE" -> { revoked += fields.getValue("kid"); TransportResponse(200, """{"revoked":true}""".encodeToByteArray()) }
                request.path.endsWith("/list") -> TransportResponse(
                    200,
                    ("""{"keys":[""" + paired.joinToString(",") {
                        """{"kid":"k1","handle":"${it["handle"]}","label":"${it["label"]}","origin":"${it["origin"]}","status":"active",""" +
                            """"createdAt":1765000000000,"lastUsedAt":null,"fingerprint":"ae24"}"""
                    } + "]}").encodeToByteArray(),
                )
                fields["origin"] != dashboard -> TransportResponse(403, "origin isn't this plane's dashboard".encodeToByteArray())
                else -> {
                    paired += fields
                    TransportResponse(200, """{"kid":"k1","person":"p1","handle":"${fields["handle"]}","label":"${fields["label"]}","fingerprint":"ae24"}""".encodeToByteArray())
                }
            }
        }
    }

    private fun browserCode(planeId: String, origin: String = "https%3A%2F%2Fdash.example.com"): String {
        val w = (KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair().public as ECPublicKey).w
        fun fixed(b: java.math.BigInteger) = b.toByteArray().let { if (it.size > 32) it.copyOfRange(it.size - 32, it.size) else ByteArray(32 - it.size) + it }
        val key = PlaneRoot.base64url(byteArrayOf(4) + fixed(w.affineX) + fixed(w.affineY))
        return "fleetlayer-browser:1?plane=$planeId&key=$key&origin=$origin&label=Chrome+on+Mac"
    }

    @Test
    fun aJoiningPhoneHoldsTheServedRootUnconfirmedUntilTheJoinPinsIt() = runTest {
        val server = FakePlane()
        roots(server, SoftHardware()).make(plane, "frs_good")
        val prefs = MemoryPreferences()
        val joining = roots(server, SoftHardware(), prefs)
        val served = joining.served()
        assertEquals(plane, served.plane)
        assertEquals(server.state!!.root, served.state.root)
        assertNull(prefs.string("planeRoot.fleet.https://fleet.example"), "the address isn't tied to the plane yet")
        assertNull(prefs.string(PlaneRoots.prefKey(plane)), "nothing is pinned yet")
        joining.pinJoined(served)
        assertEquals(plane, prefs.string("planeRoot.fleet.https://fleet.example"))
        val made = assertIs<RootStanding.Made>(joining.standing())
        assertFalse(made.admin)
    }

    @Test
    fun aJoiningPhoneTakesAKitPlanesRootOnlyWithItsKitProof() = runTest {
        val server = FakePlane().apply { waiting = true }
        val owner = roots(server, SoftHardware())
        val set = assertIs<RootStanding.None>(owner.setUp("frs_good"))
        owner.make(set.plane, "frs_good")
        val prefs = MemoryPreferences()
        val joining = roots(server, SoftHardware(), prefs)
        assertEquals(set.plane, joining.served().plane)
        // A host that drops the proof could have swapped in a root of its own: the join stops before any key is made.
        server.proof = { null }
        assertContains(problem { joining.served() }, "serves no kit proof")
        assertNull(prefs.string("planeRoot.fleet.https://fleet.example"), "nothing is remembered from a refused root")
    }

    @Test
    fun aServedRootIsCheckedAgainstWhatThisPhoneSawBefore() = runTest {
        val server = FakePlane()
        roots(server, SoftHardware()).make(plane, "frs_good")
        val prefs = MemoryPreferences()
        prefs.set("planeRoot.fleet.https://fleet.example", "fp_bbbbbbbbbbbbbbbbbbbbbbbbbb")
        assertContains(problem { roots(server, SoftHardware(), prefs).served() }, "may have been taken over")
        val other = MemoryPreferences()
        other.set(PlaneRoots.prefKey(plane), KeptRoot(PlaneRootPin("fr_bbbbbbbbbbbbbbbbbbbbbbbbbb", 1, "x"), null).toJson().toString())
        problem { roots(server, SoftHardware(), other).served() }
        assertContains(problem { roots(FakePlane(), SoftHardware()).served() }, "no recovery kit yet")
    }

    @Test
    fun aForgedRootIsRefusedBeforeAJoiningPhoneMakesAnyKey() = runTest {
        val server = FakePlane()
        roots(server, SoftHardware()).make(plane, "frs_good")
        // Version 1 changed after it was signed: its root's ID no longer comes from what was signed.
        server.versions[0] = server.versions[0].let { it.copy(draft = it.draft.copy(at = it.draft.at + 1)) }
        val prefs = MemoryPreferences()
        val hardware = SoftHardware(presenceOnly = false)
        val joining = roots(server, hardware, prefs)
        problem { joining.served() }
        val host = object : ai.fleetlayer.mobile.core.JoinHost {
            override suspend fun join(person: String, handle: String?): Boolean = fail("nothing is asked")

            override suspend fun confirmation(numbers: List<Int>): Int? = fail("nothing is asked")
        }
        val out = ChainJoin(server, joining, hardware, crypto, { now }).run("ABCDE-FGHIJ", "phone", host)
        assertIs<JoinResult.NotJoined>(out)
        assertEquals(emptySet(), hardware.keys.keys, "no key was made")
        assertNull(prefs.string(PlaneRoots.prefKey(plane)))
        assertNull(prefs.string("planeRoot.fleet.https://fleet.example"))
    }

    @Test
    fun aBrowserIsPairedForThePlanesOwnDashboardWithTheRootsAdminKey() = runTest {
        val server = BrowserPlane(FakePlane())
        val hardware = SoftHardware()
        val roots = roots(server, hardware)
        roots.make(plane, "frs_good")
        val pairing = BrowserPairing(Client(server), roots, crypto) { now }
        val code = pairing.check(browserCode(plane))
        assertEquals("Chrome on Mac", code.label)
        val key = pairing.pair(code, BrowserPerson.New("lee", "Lee Park"))
        assertEquals("lee", key.handle)
        assertEquals("new", server.paired.single()["person"])
        assertEquals("Pair Chrome on Mac with your fleet", hardware.prompts.last())
        assertEquals(listOf("lee"), pairing.list().map { it.handle })
        pairing.unpair("k1")
        assertEquals(listOf("k1"), server.revoked)
    }

    /** A control plane's key log (sc-12411): its key, and the bindings sent to it, served as they came. */
    private inner class KeyLogPlane(val inner: FakePlane, var key: String = LOG_KEY) : Transport {
        val bindings = mutableListOf<String>()

        override suspend fun send(request: APIRequest): TransportResponse = when (request.path) {
            ".well-known/fleetlayer-key-log" ->
                TransportResponse(200, """{"key":"$key","bindings":[${bindings.joinToString(",")}]}""".encodeToByteArray())
            "v1/key-log/bindings" -> {
                bindings += request.body!!.decodeToString()
                TransportResponse(200, """{"ok":true}""".encodeToByteArray())
            }
            else -> inner.send(request)
        }
    }

    @Test
    fun theAdminPhoneVouchesForTheKeyLogsKeyAndSeesWhenItChanges() = runTest {
        val server = KeyLogPlane(FakePlane())
        val hardware = SoftHardware()
        val roots = roots(server, hardware)
        roots.make(plane, "frs_good")
        val state = (roots.standing() as RootStanding.Made).state
        val keyLog = roots.keyLog()
        assertEquals(KeyLogStanding.NotVouched(LOG_KEY, previous = null), keyLog.standing(state))

        // The first time, as after making the kit, it vouches by itself, naming the key in the prompt
        assertTrue(keyLog.vouchFirstTime(state))
        assertEquals("Vouch for key log key 1a2b3c4d", hardware.prompts.last())
        val sent = readJson(server.bindings.single()) { it.asObject() }
        assertEquals(state.root, sent["root"]!!.asString())
        assertEquals(state.admins.single().toJson(), sent["signer"])
        assertEquals(KeyLogStanding.Vouched(LOG_KEY), keyLog.standing(state))
        assertFalse(keyLog.vouchFirstTime(state))

        // The control plane's key log key changes: shown with the one before, and never vouched for by itself (after a
        // Recover, say), only by the person asking for that key
        val changed = LOG_KEY.replace("1a2b3c4d", "4d3c2b1a")
        server.key = changed
        assertEquals(KeyLogStanding.NotVouched(changed, previous = LOG_KEY), keyLog.standing(state))
        val prompts = hardware.prompts.size
        assertFalse(keyLog.vouchFirstTime(state))
        assertEquals(prompts, hardware.prompts.size)
        assertEquals(1, server.bindings.size)
        // Nor for a key other than the one the person was shown
        assertContains(problem { keyLog.vouch(LOG_KEY) }, "changed while you looked")
        keyLog.vouch(changed)
        assertEquals("Vouch for key log key 4d3c2b1a", hardware.prompts.last())
        assertEquals(KeyLogStanding.Vouched(changed), keyLog.standing(state))

        // A binding with its signature swapped for another's doesn't count, and neither does the unkeyed key
        server.bindings.forEachIndexed { i, b ->
            server.bindings[i] = b.replace(Regex("\"sig\":\"[^\"]+\""), "\"sig\":\"${PlaneRoot.base64url(ByteArray(70))}\"")
        }
        assertIs<KeyLogStanding.NotVouched>(keyLog.standing(state))
        server.key = ai.fleetlayer.mobile.core.KeyLog.UNKEYED_KEY
        assertIs<KeyLogStanding.NoKey>(keyLog.standing(state))
        assertContains(problem { keyLog.vouch(server.key) }, "key_log_key_file")
        assertEquals(2, server.bindings.size)
    }

    @Test
    fun aPhoneThatRecoversDoesntVouchForAKeyLogKeyThatChanged() = runTest {
        val server = KeyLogPlane(FakePlane())
        val firstRoots = roots(server, SoftHardware())
        val kit = firstRoots.make(plane, "frs_good")
        assertTrue(firstRoots.keyLog().vouchFirstTime((firstRoots.standing() as RootStanding.Made).state))
        server.key = LOG_KEY.replace("1a2b3c4d", "4d3c2b1a")
        // Another phone recovers with the kit: it's the only admin now, the old binding no longer counts, and the key
        // changed since it was made, so nothing is signed by itself
        val other = SoftHardware()
        val roots = roots(server, other, MemoryPreferences())
        roots.recover(kit.code)
        val state = (roots.standing() as RootStanding.Made).state
        assertFalse(roots.keyLog().vouchFirstTime(state))
        assertTrue(other.prompts.none { it?.startsWith("Vouch") == true })
        assertEquals(1, server.bindings.size)
        assertEquals(KeyLogStanding.NotVouched(server.key, previous = LOG_KEY), roots.keyLog().standing(state))
    }

    /**
     * The phone remembers the key log key it vouched for (sc-12423): a plane that changes its key and stops serving the
     * old bindings still shows the change, and nothing is signed by itself, after the app starts again too. A key it saw
     * an admin vouch for counts the same.
     */
    @Test
    fun aPlaneThatDropsItsBindingsCantHideAChangedKeyLogKey() = runTest {
        val server = KeyLogPlane(FakePlane())
        val hardware = SoftHardware()
        val preferences = MemoryPreferences()
        val roots = roots(server, hardware, preferences)
        roots.make(plane, "frs_good")
        val state = (roots.standing() as RootStanding.Made).state
        assertTrue(roots.keyLog().vouchFirstTime(state))
        val changed = LOG_KEY.replace("1a2b3c4d", "4d3c2b1a")
        server.key = changed
        server.bindings.clear()
        val prompts = hardware.prompts.size
        for (phone in listOf(roots, roots(server, hardware, preferences))) {
            assertEquals(KeyLogStanding.NotVouched(changed, previous = LOG_KEY), phone.keyLog().standing(state))
            assertFalse(phone.keyLog().vouchFirstTime(state))
        }
        assertEquals(prompts, hardware.prompts.size)
        assertTrue(server.bindings.isEmpty())
        // Nor a made-up binding naming the new key: what the phone kept comes first
        server.bindings += """{"root":"${state.root}","key":"$changed","at":${now + 60}}"""
        assertEquals(KeyLogStanding.NotVouched(changed, previous = LOG_KEY), roots.keyLog().standing(state))
        assertFalse(roots.keyLog().vouchFirstTime(state))
        server.bindings.clear()

        // The person vouches for the new key: it's the one kept now, and the plane serving the old one back is a change
        roots.keyLog().vouch(changed)
        server.bindings.clear()
        server.key = LOG_KEY
        assertEquals(KeyLogStanding.NotVouched(LOG_KEY, previous = changed), roots.keyLog().standing(state))
        // Its own key again with the binding gone: nothing changed, so it vouches for it again by itself
        server.key = changed
        assertEquals(KeyLogStanding.NotVouched(changed, previous = null), roots.keyLog().standing(state))
    }

    @Test
    fun aCodeForAnotherPlaneOrAnotherAddressIsRefusedBeforeAnythingIsSigned() = runTest {
        val server = BrowserPlane(FakePlane())
        val hardware = SoftHardware()
        val roots = roots(server, hardware)
        roots.make(plane, "frs_good")
        val signed = hardware.prompts.size
        val pairing = BrowserPairing(Client(server), roots, crypto) { now }
        assertContains(problem { pairing.check(browserCode(plane, "https%3A%2F%2Fdash.example.com.evil.test")) }, "isn't your fleet's dashboard")
        assertContains(problem { pairing.check(browserCode("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb")) }, "not this one")
        server.dashboard = null
        assertContains(problem { pairing.check(browserCode(plane)) }, "no dashboard address")
        assertEquals(signed, hardware.prompts.size)
    }

    @Test
    fun aCancelledFaceCheckKeepsThePlanesAdminKey() = runTest {
        val server = BrowserPlane(FakePlane())
        val hardware = SoftHardware()
        val roots = roots(server, hardware)
        roots.make(plane, "frs_good")
        val pairing = BrowserPairing(Client(server), roots, crypto) { now }
        val code = pairing.check(browserCode(plane))
        hardware.answer = HardwareSigned.Cancelled
        assertContains(problem { pairing.pair(code, BrowserPerson.New("lee", "Lee Park")) }, "Cancelled")
        hardware.answer = null
        assertTrue((roots.standing() as RootStanding.Made).admin, "the admin key is still there")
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

    /**
     * sc-10929: a card's kit mode is bound into its ID (`fk_`, another hash domain), so a card can't drop or add
     * `"recovery": "kit"` and keep its ID. Checked against the vectors fleetlayer-plane's lib.rs checks too.
     */
    @Test
    fun aKitCardsModeIsBoundIntoItsId() {
        val vectors = listOf(
            java.io.File("/plane-fixtures/plane-id-vectors.json"),
            java.io.File("../../../crates/fleetlayer-plane/tests/fixtures/plane-id-vectors.json"),
        ).first { it.isFile }.readText().let { text -> readJson(text) { it } }.asObject()
        val cases = (vectors["cases"] as kotlinx.serialization.json.JsonArray).map { it.asObject() }
        assertTrue(cases.any { it["kit"].toString() == "true" } && cases.any { it["kit"].toString() == "false" })
        val card = { id: String, genesis: String, hash: String, recovery: String? ->
            val r = if (recovery == null) "" else ",\"recovery\":\"$recovery\""
            readJson("{\"card\":{\"payload\":{\"v\":1,\"id\":\"$id\",\"genesis\":\"$genesis\",\"recovery_hash\":\"$hash\"$r}}}") { it }
        }
        for (c in cases) {
            val (id, genesis, hash) = listOf("id", "genesis", "recovery_hash").map { c.getValue(it).asString() }
            val kit = c["kit"].toString() == "true"
            assertEquals(id, PlaneRoot.planeId(PlaneRoot.unbase64url(genesis)!!, PlaneRoot.unbase64url(hash)!!, kit))
            assertTrue(PlaneRoot.isPlaneId(id))
            val read = PlaneRoot.cardOf(card(id, genesis, hash, if (kit) "kit" else null))
            assertEquals(id, read.id)
            assertEquals(kit, read.kit)
            // The mode flipped: the ID no longer comes from the card's keys.
            assertFailsWith<PlaneRootProblem> { PlaneRoot.cardOf(card(id, genesis, hash, if (kit) null else "kit")) }
        }
        val kitCase = cases.first { it["kit"].toString() == "true" }
        val (id, genesis, hash) = listOf("id", "genesis", "recovery_hash").map { kitCase.getValue(it).asString() }
        val other = assertFailsWith<PlaneRootProblem> { PlaneRoot.cardOf(card(id, genesis, hash, "other")) }
        assertContains(other.message ?: "", "update the app")
    }

    @Test
    fun theRootIsMadeWithThisPhonesKeyAndTheKitIsShownOnce() = runTest {
        val server = FakePlane()
        val hardware = SoftHardware()
        val prefs = MemoryPreferences()
        val roots = roots(server, hardware, prefs)
        assertEquals(RootStanding.None(plane), roots.standing())

        // A wrong code: refused. The kit still shows, marked uncertain with the plane's reason (a plane can refuse
        // and keep it), and nothing is served, so the page still offers to make one.
        val refused = roots.make(plane, "frs_bad")
        assertTrue(refused.uncertain && refused.why!!.contains("setup code is wrong"))
        assertEquals(RootStanding.None(plane), roots.standing())
        // Another plane's ID than the one the person checked: nothing is made.
        assertTrue("not fp_bbbb" in problem { roots.make("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb", "frs_good") })

        val kit = roots.make(plane, " frs_good ")
        assertFalse(kit.uncertain)
        assertEquals(listOf<String?>("Make your fleet's recovery kit", "Make your fleet's recovery kit"), hardware.prompts)
        assertTrue(kit.code in kit.text && "fleet.example" in kit.text)
        val seed = PlaneRoot.parseRecoveryCode(kit.code)
        assertEquals(server.state!!.recovery, PlaneRoot.recoveryHash(crypto.ed25519Public(seed)))
        // The app keeps the pin and its key's name, never the recovery key.
        assertTrue(prefs.string("planeRoot.$plane")!!.let { kit.code !in it && PlaneRoot.base64url(seed) !in it })

        val made = assertIs<RootStanding.Made>(roots.standing())
        assertTrue(made.admin)
        assertEquals(1, made.state.version)
        assertTrue("has a recovery kit already" in problem { roots.make(plane, "frs_good") })
    }

    @Test
    fun aPlaneWaitingForItsOwnerIsSetUpAroundTheKitsRecoveryKey() = runTest {
        val server = FakePlane().apply { waiting = true }
        val hardware = SoftHardware()
        val secrets = MemoryTokens()
        val roots = roots(server, hardware, secrets = secrets)
        assertEquals(RootStanding.Waiting, roots.standing())

        assertTrue("wrong, used or expired" in problem { roots.setUp("frs_bad") })
        assertEquals(RootStanding.Waiting, roots.standing())

        // The answer is lost after the signer made the keys: asking again sends the same key and gets the same plane.
        server.loseInit = true
        assertTrue("Asking again is safe" in problem { roots.setUp("frs_good") })
        val set = assertIs<RootStanding.None>(roots.setUp(" frs_good "))
        assertEquals(server.id, set.plane)
        assertEquals(set, roots.standing())

        // A wrong code for the root: refused, and the next try uses the same kit, whose key the plane was made around.
        val refused = roots.make(set.plane, "frs_bad")
        assertTrue(refused.uncertain)
        val kit = roots.make(set.plane, "frs_good")
        assertFalse(kit.uncertain)
        assertEquals(refused.code, kit.code)
        val seed = PlaneRoot.parseRecoveryCode(kit.code)
        assertEquals(server.state!!.recovery, PlaneRoot.recoveryHash(crypto.ed25519Public(seed)))
        assertTrue(server.initKey!!.contentEquals(crypto.ed25519Public(PlaneRoot.signerRecoverySeed(seed))))

        // The root is there: the kit's seed isn't kept any more.
        assertTrue(assertIs<RootStanding.Made>(roots.standing()).admin)
        assertNull(secrets.token("planeSetup.https://fleet.example"))
    }

    @Test
    fun aPlaneSomeoneElseSetUpIsRefused() = runTest {
        val server = FakePlane().apply { waiting = true; initKey = ByteArray(32) { 9 } }
        val roots = roots(server, SoftHardware())
        assertTrue("someone else may have set it up first" in problem { roots.setUp("frs_good") })

        // A plane that answers with keys made around another key than the one sent: not this phone's.
        val lying = object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse =
                if (request.path == "v1/plane/init") TransportResponse(200, """{"plane_id":"${server.id}"}""".encodeToByteArray()) else server.send(request)
        }
        assertTrue("someone else set it up first" in problem { roots(lying, SoftHardware()).setUp("frs_good") })
    }

    @Test
    fun aHostThatSetsUpAnOrdinaryPlaneAroundTheKitsKeyIsRefused() = runTest {
        // sc-10930: an fp_ card around the owner's own recovery hash would let every other device skip the kit proof.
        val server = FakePlane().apply { waiting = true; kitCard = false }
        val prefs = MemoryPreferences()
        val roots = roots(server, SoftHardware(), prefs)
        assertTrue("didn't set itself up from your recovery kit" in problem { roots.setUp("frs_good") })
        // Not remembered as the address's plane, and every later look still refuses it while the kit's seed is kept.
        assertNull(prefs.string("planeRoot.fleet.https://fleet.example"))
        assertTrue("didn't set itself up from your recovery kit" in problem { roots.standing() })
        // And a kit seed kept from that setup doesn't go on to make a root there.
        assertTrue("didn't set itself up from your recovery kit" in problem { roots.make(server.id, "frs_good") })
        assertNull(server.state)
        // A root the host makes there itself (around a recovery key of its own) isn't pinned either, and the seed stays.
        val hostKey = ByteArray(32) { 4 }
        val draft = PlaneRoot.first(server.id, PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(hostKey)), crypto.ed25519Public(ByteArray(32) { 6 }), now)
        val v = draft.signed(crypto.ed25519Sign(hostKey, draft.bytes))
        server.versions += v
        server.state = PlaneRoot.check(null, v, now, crypto)
        assertTrue("didn't set itself up from your recovery kit" in problem { roots.standing() })
        assertNull(prefs.string("planeRoot.${server.id}"))
        assertNull(prefs.string("planeRoot.fleet.https://fleet.example"))
    }

    @Test
    fun aKitPlanesRootCountsOnlyWithItsKitProof() = runTest {
        val server = FakePlane().apply { waiting = true }
        val roots = roots(server, SoftHardware())
        val set = assertIs<RootStanding.None>(roots.setUp("frs_good"))
        assertTrue(set.plane.startsWith("fk_"))
        roots.make(set.plane, "frs_good")
        assertNotNull(server.kitProof)
        assertTrue(assertIs<RootStanding.Made>(roots.standing()).admin)

        // A host that stops serving the proof, or serves another, could have swapped in a root of its own.
        server.proof = { null }
        assertTrue("serves no kit proof" in problem { roots.standing() })
        val good = server.kitProof as JsonObject
        for (field in listOf("root_sig", "plane_sig")) {
            server.proof = { JsonObject(good + (field to JsonPrimitive(PlaneRoot.base64url(ByteArray(64) { 7 })))) }
            assertTrue("doesn't verify" in problem { roots.standing() }, field)
        }
        server.proof = { JsonObject(good + ("plane_recovery" to JsonPrimitive(PlaneRoot.base64url(crypto.ed25519Public(ByteArray(32) { 5 }))))) }
        assertTrue("isn't the one it was set up with" in problem { roots.standing() })
        server.proof = { JsonObject(good + ("root_recovery" to JsonPrimitive(PlaneRoot.base64url(crypto.ed25519Public(ByteArray(32) { 5 }))))) }
        assertTrue("isn't the one its first version names" in problem { roots.standing() })
        server.proof = { it }
        assertTrue(assertIs<RootStanding.Made>(roots.standing()).admin)
    }

    @Test
    fun aPhoneWithAnotherSetupsKitMakesNoRoot() = runTest {
        // Someone else set the plane up first: this phone's setup was refused, and the kit it made for it is still kept.
        val server = FakePlane().apply { waiting = true; initKey = ByteArray(32) { 9 } }
        val hardware = SoftHardware()
        val roots = roots(server, hardware)
        assertTrue("someone else may have set it up first" in problem { roots.setUp("frs_good") })
        // A root with a fresh kit would be refused by the plane: nothing is made, no key, no prompt.
        assertTrue("doesn't hold the kit" in problem { roots.make(server.id, "frs_good") })
        assertNull(server.state)
        assertTrue(hardware.keys.isEmpty(), "no admin key was made")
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
        // Not served (yet): the key stays, since a plane can hold a version back and publish it later.
        assertEquals(RootStanding.None(plane), roots(lost, hw2, prefs2).standing())
        assertEquals(1, hw2.keys.size)
        // Trying again replaces it.
        assertFalse(roots(lost.inner, hw2, prefs2).make(plane, "frs_good").uncertain)
        assertTrue(assertIs<RootStanding.Made>(roots(lost.inner, hw2, prefs2).standing()).admin)
        assertEquals(1, hw2.keys.size)

        // A proxy's 503 after the plane stored it: uncertain, and settled as taken.
        val reset = FakePlane().apply { answerAfter = 503 }
        val hw3 = SoftHardware()
        val prefs3 = MemoryPreferences()
        assertTrue(roots(reset, hw3, prefs3).make(plane, "frs_good").uncertain)
        assertTrue(assertIs<RootStanding.Made>(roots(reset, hw3, prefs3).standing()).admin)
    }

    @Test
    fun aRecoveryThePlaneRefusesButKeepsIsStillThisPhones() = runTest {
        val server = FakePlane()
        val kit = roots(server, SoftHardware()).make(plane, "frs_good")
        val phone = SoftHardware()
        val prefs = MemoryPreferences()
        // It stores the recovery, answers 400 and holds it back: the new key and the new kit must survive.
        server.answerAfter = 400
        server.serve = 1
        val next = roots(server, phone, prefs).recover(kit.code)
        assertTrue(next.uncertain && next.why == "upstream reset")
        assertFalse(assertIs<RootStanding.Made>(roots(server, phone, prefs).standing()).admin)
        assertEquals(1, phone.keys.size)
        // Published later: adopted.
        server.serve = null
        val made = assertIs<RootStanding.Made>(roots(server, phone, prefs).standing())
        assertTrue(made.admin && made.state.version == 2L)
        assertEquals(PlaneRoot.recoveryHash(crypto.ed25519Public(PlaneRoot.parseRecoveryCode(next.code))), made.state.recovery)

        // Refused and not kept: once another version holds its number, the key made for it goes.
        val other = FakePlane()
        val first = roots(other, SoftHardware()).make(plane, "frs_good")
        val hw = SoftHardware()
        val p2 = MemoryPreferences()
        other.refuse = 400
        assertTrue(roots(other, hw, p2).recover(first.code).uncertain)
        other.refuse = null
        roots(other, SoftHardware()).recover(first.code)
        assertFalse(assertIs<RootStanding.Made>(roots(other, hw, p2).standing()).admin)
        assertTrue(hw.keys.isEmpty())
    }

    @Test
    fun aPhoneRestoredWithoutItsKeyIsNoAdmin() = runTest {
        val server = FakePlane()
        val prefs = MemoryPreferences()
        roots(server, SoftHardware(), prefs).make(plane, "frs_good")
        // The settings come back from a backup on a new phone; the key, made for this device only, doesn't.
        val made = assertIs<RootStanding.Made>(roots(server, SoftHardware(), prefs).standing())
        assertFalse(made.admin)
        assertTrue(made.keyGone)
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
        assertTrue("isn't your fleet's current one" in problem { secondRoots.recover(PlaneRoot.recoveryCode(ByteArray(32) { 7 })) })
        assertTrue("doesn't check out" in problem { secondRoots.recover(kit.code.substring(0, 5) + (if (kit.code[5] == 'A') 'B' else 'A') + kit.code.substring(6)) })
        assertTrue(second.keys.isEmpty())
        val next = secondRoots.recover(kit.code.lowercase().replace("-", " "))
        assertFalse(next.uncertain)
        val made = assertIs<RootStanding.Made>(secondRoots.standing())
        assertTrue(made.admin && made.state.recovered && made.state.version == 2L && made.state.admins.size == 1)
        // The used kit no longer works.
        assertTrue("isn't your fleet's current one" in problem { secondRoots.recover(kit.code) })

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
        assertTrue("no longer serves your fleet's keys" in problem { roots(server, hardware, prefs).standing() })

        // A card for another plane at this fleet's address: refused, whether or not it serves a root.
        val swapped = FakePlane()
        val prefs2 = MemoryPreferences()
        roots(swapped, SoftHardware(), prefs2).make(plane, "frs_good")
        swapped.genesis = 5
        swapped.versions.clear()
        assertTrue("may have been taken over" in problem { roots(swapped, SoftHardware(), prefs2).standing() })
    }
}
