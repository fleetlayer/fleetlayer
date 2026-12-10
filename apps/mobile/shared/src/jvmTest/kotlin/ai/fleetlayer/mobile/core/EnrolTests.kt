package ai.fleetlayer.mobile.core

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.put
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * sc-10755: typed-code enrolment, both roles, replaying fleetlayer-plane's enrol-vectors.json. Each script is a list of
 * steps (an input to one side, the output it must give), played exactly as enrol_tests.rs's player plays them: both
 * full transcripts, and every refusal (out-of-turn messages, mismatches, downgrades, bad links, the latch).
 */
class EnrolTests {
    private val crypto = BouncyCastlePlaneRootCrypto

    private val v: JsonObject = listOf(
        java.io.File("/plane-fixtures/enrol-vectors.json"),
        java.io.File("../../../crates/fleetlayer-plane/tests/fixtures/enrol-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private fun obj(k: String) = v.getValue(k).jsonObject
    private val person = v.getValue("person").jsonPrimitive.content
    private val now = v.getValue("now").jsonPrimitive.long
    private val txn = v.getValue("transactionId").jsonPrimitive.content
    private val roots = DeviceChain.rootStates(v.getValue("rootVersions").jsonArray.map { PlaneRootVersion.fromJson(it) }, null, now, crypto)
    private val chainBefore = v.getValue("chainBefore").jsonArray.map { ChainLink.fromJson(it) }

    private val newSeed = hex(obj("newDevice").getValue("seed").jsonPrimitive.content)
    private val newDevice = ChainDevice.fromJson(obj("newDevice").getValue("device"))
    private val target = obj("newDevice").getValue("target").jsonObject.let { t ->
        EnrolTarget(t.getValue("plane").jsonPrimitive.content, t.getValue("root").jsonPrimitive.content, t.getValue("person").jsonPrimitive.content)
    }
    private val existingSeed = hex(obj("existingDevice").getValue("seed").jsonPrimitive.content)
    private val existingKey = PlaneRootAdmin.fromJson(obj("existingDevice").getValue("key"))
    private fun sas(side: String) = Sas.fromSecret(hex(obj("sasSecrets").getValue(side).jsonPrimitive.content), crypto)

    // The phone (sc-11210): an ES256 key and a login key, signing as RFC 6979 does, as the Rust vectors' phone does.
    private val phone get() = obj("phone")
    private val phoneDevice get() = ChainDevice.fromJson(phone.getValue("device"))
    private fun phoneSeed(which: String) = hex(phone.getValue("keySeeds").jsonObject.getValue(which).jsonPrimitive.content)

    /** One side of a script, as enrol_tests.rs's `Player`; `isPhone` plays N as the phone. */
    private inner class Player(val side: String, val isPhone: Boolean = false) {
        var n: EnrolNew? = null
        var e: EnrolExisting? = null
        var signed: ChainLink? = null

        private fun nothingStarted(): Nothing = throw Enrol.unexpected("nothing started")

        suspend fun step(input: JsonObject): JsonElement = try {
            val (kind, arg) = input.entries.single()
            when (kind) {
                "begin" -> {
                    val (side, start) = EnrolNew.startWith(target, if (isPhone) phoneDevice else newDevice, sas("new"), txn, crypto)
                    n = side
                    sends(start)
                }
                "type" -> {
                    val c = (e ?: nothingStarted()).typed(arg.jsonArray.map { it.jsonPrimitive.int })
                    buildJsonObject { put("show", buildJsonObject { put("confirmation", c) }) }
                }
                "confirm" -> sends((n ?: nothingStarted()).confirmed(arg.jsonPrimitive.int))
                "build_link" -> sends((e ?: nothingStarted()).link(DeviceChain.replay(chainBefore, roots, null, now, crypto), now))
                "receive" -> receive(EnrolMessage.fromJson(arg))
                else -> error("no input $kind")
            }
        } catch (ended: EnrolEnded) {
            buildJsonObject { put("cancel", ended.cancel(txn).toJson()) }
        }

        private suspend fun receive(m: EnrolMessage): JsonElement {
            if (side == "existing") {
                val e = e
                if (e == null) {
                    if (m !is EnrolMessage.Start) nothingStarted()
                    val (started, accept) = EnrolExisting.startedWith(person, existingKey, m, sas("existing"), crypto)
                    this.e = started
                    return buildJsonObject {
                        put("send", accept.toJson())
                        put("asks", started.asks.toJson())
                    }
                }
                return when (m) {
                    is EnrolMessage.Key -> sends(e.theirKey(m))
                    is EnrolMessage.Mac -> sends(e.theirMacs(m))
                    is EnrolMessage.Proof -> {
                        val link = e.proved(m) { crypto.ed25519Sign(existingSeed, it) }
                        signed = link
                        buildJsonObject { put("link", link.toJson()) }
                    }
                    else -> throw e.wrongMessage()
                }
            }
            val n = n ?: nothingStarted()
            return when (m) {
                is EnrolMessage.Accept -> sends(n.accepted(m))
                is EnrolMessage.Key -> {
                    val numbers = n.theirKey(m)
                    buildJsonObject { put("show", buildJsonObject { put("numbers", JsonArray(numbers.map { JsonPrimitive(it) })) }) }
                }
                is EnrolMessage.Mac -> {
                    n.theirMacs(m)
                    buildJsonObject { put("ok", true) }
                }
                is EnrolMessage.Link -> sends(
                    if (isPhone) n.toProve(m, { rfc6979(phoneSeed("key"), it) }, { rfc6979(phoneSeed("login"), it) })
                    else n.toProve(m, { crypto.ed25519Sign(newSeed, it) }, null),
                )
                else -> throw n.wrongMessage()
            }
        }

        private fun sends(m: EnrolMessage): JsonElement {
            // Every message reads back as itself.
            assertEquals(m, EnrolMessage.fromJson(m.toJson()))
            return buildJsonObject { put("send", m.toJson()) }
        }
    }

    private suspend fun play(name: String, side: String, steps: List<JsonElement>, isPhone: Boolean = false): Player {
        val p = Player(side, isPhone)
        steps.forEachIndexed { i, s ->
            val step = s.jsonObject
            assertEquals(step.getValue("output"), p.step(step.getValue("input").jsonObject), "$name, step ${i + 1}")
        }
        return p
    }

    private val Player.ended: Boolean get() = n?.ended ?: e?.ended ?: true

    @Test
    fun bothRolesPlayTheirScriptsMessageForMessage() = runTest {
        val scripts = obj("scripts")
        val n = play("new", "new", scripts.getValue("new").jsonArray).n!!
        val e = play("existing", "existing", scripts.getValue("existing").jsonArray)
        val link = e.signed!!
        assertEquals(v.getValue("link"), link.toJson())
        assertEquals(v.getValue("linkHash").jsonPrimitive.content, link.hash)
        assertTrue(e.e!!.verified)

        val joined = n.joined(chainBefore + link, roots, now)
        assertEquals(link, joined.link)
        assertEquals("laptop", joined.addedBy)
        assertTrue(joined.state.device(newDevice.key.kid) != null)
    }

    @Test
    fun everyRefusalEndsItWithTheCancelTheVectorsSay() = runTest {
        val refusals = v.getValue("refusals").jsonArray
        assertEquals(28, refusals.size)
        for (r in refusals.map { it.jsonObject }) {
            val name = r.getValue("name").jsonPrimitive.content
            val p = play(name, r.getValue("side").jsonPrimitive.content, r.getValue("steps").jsonArray)
            assertTrue(p.ended, "$name: the side ended")
        }
    }

    @Test
    fun theNumbersAndConfirmationAreTheVectorsAndShowAsTyped() {
        assertEquals(195869, v.getValue("confirmation").jsonPrimitive.int)
        assertEquals("195 869", Enrol.showConfirmation(195869))
        assertEquals("007 042", Enrol.showConfirmation(7042))
        assertEquals(195869, Enrol.readConfirmation("195 869"))
        assertEquals(195869, Enrol.readConfirmation("195-869"))
        assertEquals(null, Enrol.readConfirmation("19586"))
        assertEquals(null, Enrol.readConfirmation("195 86a"))
        assertEquals(null, Enrol.readConfirmation("1958690"))
    }

    @Test
    fun aTargetOrPersonAChainCantNameIsRefusedBeforeAnythingIsSent() {
        for (bad in listOf(target.copy(plane = "fr_kxcqjhl3luc6xztrkjyuf2hvuh"), target.copy(root = "fp_x"), target.copy(person = "Lee"))) {
            val ended = assertFailsWith<EnrolEnded>(bad.toString()) { EnrolNew.startWith(bad, newDevice, sas("new"), txn, crypto) }
            assertEquals("fleetlayer.bad_link", ended.code)
        }
        // A plane set up from its owner's kit (fk_, every hosted one) is a plane a chain can name too (sc-12187).
        EnrolNew.startWith(target.copy(plane = "fk_" + target.plane.drop(3)), newDevice, sas("new"), txn, crypto)
        val start = EnrolNew.startWith(target, newDevice, sas("new"), txn, crypto).second as EnrolMessage.Start
        val ended = assertFailsWith<EnrolEnded> { EnrolExisting.startedWith("Lee", existingKey, start, sas("existing"), crypto) }
        assertEquals("that isn't a person a chain can name", ended.reason)
    }

    @Test
    fun aChainOnAnotherPlaneOrRootIsntJoined() = runTest {
        val n = play("new", "new", obj("scripts").getValue("new").jsonArray).n!!
        val e = play("existing", "existing", obj("scripts").getValue("existing").jsonArray)
        val links = chainBefore + e.signed!!
        // The same chain, checked against a root the new device didn't pin: refused, whatever the chain says.
        val ended = assertFailsWith<EnrolEnded> { n.joined(links, emptyList(), now) }
        assertEquals("fleetlayer.bad_link", ended.code)
    }

    @Test
    fun aMessageOfAnotherShapeIsRefused() {
        val start = v.getValue("messages").jsonArray[0].jsonObject
        assertFailsWith<EnrolEnded> { EnrolMessage.fromJson(JsonObject(start + ("extra" to JsonPrimitive(1)))) }
        assertFailsWith<EnrolEnded> { EnrolMessage.fromJson(JsonObject(start + ("type" to JsonPrimitive("verify")))) }
        assertFailsWith<EnrolEnded> { EnrolMessage.fromJson(JsonObject(start - "device")) }
    }

    @Test
    fun aPhoneEnrolsWithItsLoginKeyToo() = runTest {
        val scripts = phone.getValue("scripts").jsonObject
        val n = play("phone, new", "new", scripts.getValue("new").jsonArray, isPhone = true).n!!
        val e = play("phone, existing", "existing", scripts.getValue("existing").jsonArray, isPhone = true)
        val link = e.signed!!
        assertEquals(phone.getValue("link"), link.toJson())
        assertEquals(phone.getValue("linkHash").jsonPrimitive.content, link.hash)
        assertTrue(link.loginProof != null, "the phone proved with its login key too")
        val joined = n.joined(chainBefore + link, roots, now)
        assertTrue(joined.state.device(phoneDevice.key.kid) != null)
    }

    /** An Ed25519 key from `seed` repeated, as the Rust tests' `ed(seed)`: its seed and how a chain names it. */
    private fun ed(seed: Int): Pair<ByteArray, PlaneRootAdmin> {
        val secret = ByteArray(32) { seed.toByte() }
        return secret to PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(secret))
    }

    private class TowardsXavier(val n: EnrolNew, val x: EnrolExisting, val xSas: ByteArray, val nKey: String, val shown: List<Int>)

    /** N started towards Xavier's chain (as the plane named it), with the plane playing Xavier's device `ed(7)`. */
    private fun towardsXavier(): TowardsXavier {
        val xSecret = crypto.random32()
        val (n, start) = EnrolNew.start(target.copy(person = "p_xavier"), newDevice, crypto)
        val (x, accept) = EnrolExisting.startedWith("p_xavier", ed(7).second, start as EnrolMessage.Start, Sas.fromSecret(xSecret, crypto), crypto)
        val nk = n.accepted(accept as EnrolMessage.Accept) as EnrolMessage.Key
        val shown = n.theirKey(x.theirKey(nk) as EnrolMessage.Key)
        return TowardsXavier(n, x, xSecret, nk.key, shown)
    }

    /** enrol_tests.rs's a_plane_standing_in_for_e_gets_nothing_from_n (audit's attack, sc-11039). */
    @Test
    fun aPlaneStandingInForEGetsNothingFromN() {
        val t = towardsXavier()
        // The person types N's numbers on the real E, which the plane connected to a fake N.
        val (_, fakeStart) = EnrolNew.start(target, newDevice.copy(key = ed(8).second), crypto)
        val fs = fakeStart as EnrolMessage.Start
        val (e, _) = EnrolExisting.started(person, ed(1).second, fs, crypto)
        e.theirKey(EnrolMessage.Key(fs.transactionId, Sas.fresh(crypto).publicB64))
        assertEquals("m.mismatched_sas", assertFailsWith<EnrolEnded> { e.typed(t.shown) }.code, "E shows the mismatch, and no confirmation")
        assertTrue(e.ended)
        // The plane, as X, MACs X's key for N with the secret it shares with N: refused before a confirmation.
        t.x.typed(t.shown)
        val est = Sas.fromSecret(t.xSas, crypto).agree(t.nKey)
        val me = SasDevice("p_xavier", ed(7).second.kid)
        val them = SasDevice("p_xavier", t.x.start.fromDevice)
        val macs = Enrol.macs(est, listOf(ed(7).second), me, them, t.x.transactionId)
        assertEquals("m.unexpected_message", assertFailsWith<EnrolEnded> { t.n.theirMacs(macs) }.code)
        assertTrue(t.n.ended, "MACs out of turn end it")

        // A guess at the confirmation ends it too, with one try.
        val g = towardsXavier()
        val right = g.x.typed(g.shown)
        assertEquals("fleetlayer.mismatched_confirmation", assertFailsWith<EnrolEnded> { g.n.confirmed((right + 1) % 1_000_000) }.code)
        assertFailsWith<EnrolEnded>("one try") { g.n.confirmed(right) }
        assertTrue(g.n.ended)
    }

    /** enrol_tests.rs's joined_needs_the_very_link_n_proved. */
    @Test
    fun joinedNeedsTheVeryLinkNProved() = runTest {
        val n = play("new", "new", obj("scripts").getValue("new").jsonArray).n!!
        val e = play("existing", "existing", obj("scripts").getValue("existing").jsonArray)
        assertFailsWith<EnrolEnded> { n.joined(chainBefore, roots, now) }
        // The same draft signed by the root's admin rather than E's device: not the link N proved.
        val n2 = play("new", "new", obj("scripts").getValue("new").jsonArray).n!!
        val d = e.signed!!.link.copy(by = ChainBy.Admin(ed(1).second.kid, 1))
        val other = ChainLink(d, PlaneRoot.base64url(crypto.ed25519Sign(ed(1).first, d.bytes)), PlaneRoot.base64url(crypto.ed25519Sign(ed(2).first, d.bytes)))
        assertFailsWith<EnrolEnded> { n2.joined(chainBefore + other, roots, now) }
    }

    /** enrol_tests.rs's a_bad_device_or_target_isnt_offered. */
    @Test
    fun aBadDeviceOrTargetIsntOffered() {
        assertFailsWith<EnrolEnded> { EnrolNew.start(target, newDevice.copy(label = " padded"), crypto) }
        assertFailsWith<EnrolEnded> { EnrolNew.start(target, newDevice.copy(kind = DeviceKind.BROWSER), crypto) }
        assertFailsWith<EnrolEnded> { EnrolNew.start(target, newDevice.copy(label = "lone \uD800 surrogate"), crypto) }
        for (t in listOf(target.copy(person = "lee"), target.copy(plane = "fp_x"), target.copy(root = "not a root"))) {
            assertFailsWith<EnrolEnded>(t.toString()) { EnrolNew.start(t, newDevice, crypto) }
        }
        val (_, start) = EnrolNew.start(target, newDevice, crypto)
        assertFailsWith<EnrolEnded> { EnrolExisting.started("someone", ed(1).second, start as EnrolMessage.Start, crypto) }
        // A start whose label carries a lone surrogate is refused at E as a bad device, never a crash.
        val bad = (start as EnrolMessage.Start).copy(device = newDevice.copy(label = "lone \uD800"))
        assertFailsWith<EnrolEnded> { EnrolExisting.started(person, existingKey, bad, crypto) }
    }

    /** N up to the link E sends, as the vectors' script plays it. */
    private suspend fun readyToProve(): Pair<EnrolNew, EnrolMessage.Link> {
        val steps = obj("scripts").getValue("new").jsonArray
        val p = play("new", "new", steps.take(steps.size - 1))
        val link = EnrolMessage.fromJson(steps.last().jsonObject.getValue("input").jsonObject.getValue("receive")) as EnrolMessage.Link
        return p.n!! to link
    }

    @Test
    fun aSignerThatThrowsEndsIt() = runTest {
        val (n, link) = readyToProve()
        assertFailsWith<IllegalStateException> { n.toProve(link, { error("the Secure Enclave said no") }, null) }
        assertTrue(n.ended)
        assertFailsWith<EnrolEnded>("nothing proved") { n.joined(chainBefore, roots, now) }
    }

    @Test
    fun aSideThatEndedDuringFaceIdGivesNoProof() = runTest {
        val (n, link) = readyToProve()
        // The other side cancelled while the phone asked for Face ID: the signature comes back to a side that's over.
        val ended = assertFailsWith<EnrolEnded> { n.toProve(link, { bytes -> n.end(); crypto.ed25519Sign(newSeed, bytes) }, null) }
        assertEquals("m.unexpected_message", ended.code)
        assertFailsWith<EnrolEnded>("nothing proved") { n.joined(chainBefore, roots, now) }
    }

    @Test
    fun aMessageThatNamesAFieldTwiceIsRefused() {
        val start = v.getValue("messages").jsonArray[0].jsonObject.toString()
        assertEquals(EnrolMessage.fromJson(Json.parseToJsonElement(start)), EnrolMessage.parse(start))
        val twice = start.replaceFirst("{", "{\"transaction_id\":\"ffeeddccbbaa99887766554433221100\",")
        assertEquals("m.unexpected_message", assertFailsWith<EnrolEnded> { EnrolMessage.parse(twice) }.code)
        assertTrue(EnrolMessage.repeatsAKey("""{"a":{"b":1,"b":2}}"""))
        assertFalse(EnrolMessage.repeatsAKey("""{"a":{"b":1},"c":{"b":2},"s":"\"b\":"}"""))
    }

    /** ES256 as RFC 6979 makes it (deterministic), ASN.1 DER: what the Rust vectors' phone signs with. */
    private fun rfc6979(seed: ByteArray, message: ByteArray): ByteArray {
        val curve = org.bouncycastle.asn1.nist.NISTNamedCurves.getByName("P-256")
        val domain = org.bouncycastle.crypto.params.ECDomainParameters(curve.curve, curve.g, curve.n, curve.h)
        val signer = org.bouncycastle.crypto.signers.ECDSASigner(
            org.bouncycastle.crypto.signers.HMacDSAKCalculator(org.bouncycastle.crypto.digests.SHA256Digest()),
        )
        signer.init(true, org.bouncycastle.crypto.params.ECPrivateKeyParameters(java.math.BigInteger(1, seed), domain))
        val (r, s) = signer.generateSignature(java.security.MessageDigest.getInstance("SHA-256").digest(message))
        return org.bouncycastle.asn1.DERSequence(arrayOf(org.bouncycastle.asn1.ASN1Integer(r), org.bouncycastle.asn1.ASN1Integer(s))).encoded
    }
}
