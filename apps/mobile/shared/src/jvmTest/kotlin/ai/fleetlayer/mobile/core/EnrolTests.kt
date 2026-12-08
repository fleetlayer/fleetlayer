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

    /** One side of a script, as enrol_tests.rs's `Player`. */
    private inner class Player(val side: String) {
        var n: EnrolNew? = null
        var e: EnrolExisting? = null
        var signed: ChainLink? = null

        private fun nothingStarted(): Nothing = throw Enrol.unexpected("nothing started")

        suspend fun step(input: JsonObject): JsonElement = try {
            val (kind, arg) = input.entries.single()
            when (kind) {
                "begin" -> {
                    val (side, start) = EnrolNew.startWith(target, newDevice, sas("new"), txn, crypto)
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
                is EnrolMessage.Link -> sends(n.toProve(m, { crypto.ed25519Sign(newSeed, it) }, null))
                else -> throw n.wrongMessage()
            }
        }

        private fun sends(m: EnrolMessage): JsonElement {
            // Every message reads back as itself.
            assertEquals(m, EnrolMessage.fromJson(m.toJson()))
            return buildJsonObject { put("send", m.toJson()) }
        }
    }

    private suspend fun play(name: String, side: String, steps: List<JsonElement>): Player {
        val p = Player(side)
        steps.forEachIndexed { i, s ->
            val step = s.jsonObject
            assertEquals(step.getValue("output"), p.step(step.getValue("input").jsonObject), "$name, step ${i + 1}")
        }
        return p
    }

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
            play(r.getValue("name").jsonPrimitive.content, r.getValue("side").jsonPrimitive.content, r.getValue("steps").jsonArray)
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
}
