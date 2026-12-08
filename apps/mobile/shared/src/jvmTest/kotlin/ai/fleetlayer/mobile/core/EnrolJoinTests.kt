package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long

/**
 * sc-10755: N's whole run over the relay against a plane and an E played here (E is the vectors' existing device, the
 * plane relays and keeps the chain), as the command line's join would meet them.
 */
class EnrolJoinTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val v: JsonObject = listOf(
        java.io.File("/plane-fixtures/enrol-vectors.json"),
        java.io.File("../../../crates/fleetlayer-plane/tests/fixtures/enrol-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private fun obj(k: String) = v.getValue(k).jsonObject
    private val person = v.getValue("person").jsonPrimitive.content
    private val now = v.getValue("now").jsonPrimitive.long
    private val roots = DeviceChain.rootStates(v.getValue("rootVersions").jsonArray.map { PlaneRootVersion.fromJson(it) }, null, now, crypto)
    private val chainBefore = v.getValue("chainBefore").jsonArray.map { ChainLink.fromJson(it) }
    private val newSeed = hex(obj("newDevice").getValue("seed").jsonPrimitive.content)
    private val newDevice = ChainDevice.fromJson(obj("newDevice").getValue("device"))
    private val target = obj("newDevice").getValue("target").jsonObject
    private val plane = target.getValue("plane").jsonPrimitive.content
    private val root = target.getValue("root").jsonPrimitive.content
    private val existingSeed = hex(obj("existingDevice").getValue("seed").jsonPrimitive.content)
    private val existingKey = PlaneRootAdmin.fromJson(obj("existingDevice").getValue("key"))

    /** The plane and E: relays N's messages to E, answers E's at once, and keeps the chain E adds to. */
    private inner class Plane(val mismatch: Boolean = false, val eAdds: Boolean = true) : Transport {
        var e: EnrolExisting? = null
        val toN = mutableListOf<EnrolMessage>()
        var links = chainBefore
        var ended: String? = null
        var confirmation: Int? = null
        val calls = mutableListOf<String>()

        private fun ok(body: String) = TransportResponse(200, body.encodeToByteArray())

        override suspend fun send(request: APIRequest): TransportResponse {
            calls += "${request.method} ${request.path}"
            val body = request.body?.decodeToString()
            return when ("${request.method} ${request.path}") {
                "POST v1/chains/enrolments/join" -> ok("""{"id":"e1","token":"flen_t","person":"$person","handle":"lee","expires":${now / 1000 + 600}}""")
                "POST v1/chains/enrolments/e1/messages" -> {
                    assertEquals("Bearer flen_t", request.headers["Authorization"])
                    fromN(EnrolMessage.parse(body!!))
                    ok("""{"seq":1}""")
                }
                "GET v1/chains/enrolments/e1/messages" -> {
                    val after = request.query.single().value!!.toLong()
                    val out = toN.withIndex().filter { it.index + 1 > after }.map { (i, m) -> """{"seq":${i + 1},"message":${m.toJson()}}""" }
                    val end = ended?.let { """{"outcome":"$it","code":null,"reason":null}""" } ?: "null"
                    ok("""{"messages":[${out.joinToString(",")}],"ended":$end}""")
                }
                "DELETE v1/chains/enrolments/e1" -> TransportResponse(204, ByteArray(0))
                "POST v1/chains/challenge" -> ok("""{"challenge":"ch1","plane":"$plane","root":"$root","expiresAt":0}""")
                "POST v1/chains/verify" -> {
                    val o = Json.parseToJsonElement(body!!).jsonObject
                    val bytes = DeviceChain.loginBytes(plane, root, o.getValue("chain").jsonPrimitive.content, newDevice.key.kid, "ch1", newDevice.label)
                    val sig = crypto.ed25519Sign(newSeed, bytes)
                    assertEquals(PlaneRoot.base64url(sig), o.getValue("sig").jsonPrimitive.content, "signed in with the new key, over the device's own pins")
                    ok("""{"token":"fld_new","device":"d_new","person":"$person","handle":"lee"}""")
                }
                else -> if (request.path.startsWith("v1/chains/")) {
                    assertEquals("Bearer fld_new", request.headers["Authorization"])
                    ok(buildString {
                        append("""{"chain":"x","owner":"person:$person","links":[""")
                        append(links.joinToString(",") { it.toJson().toString() })
                        append("]}")
                    })
                } else error("unexpected ${request.method} ${request.path}")
            }
        }

        private suspend fun fromN(m: EnrolMessage) {
            when (m) {
                is EnrolMessage.Start -> {
                    val (side, accept) = EnrolExisting.started(person, existingKey, m, crypto)
                    e = side
                    toN += accept
                }
                is EnrolMessage.Key -> toN += e!!.theirKey(m)
                is EnrolMessage.Mac -> {
                    toN += e!!.theirMacs(m)
                    toN += e!!.link(DeviceChain.replay(links, roots, null, now, crypto), now)
                }
                is EnrolMessage.Proof -> {
                    val link = e!!.proved(m) { crypto.ed25519Sign(existingSeed, it) }
                    if (eAdds) links = links + link
                    ended = "joined"
                }
                is EnrolMessage.Cancel -> ended = "cancelled"
                else -> error("N doesn't send $m")
            }
        }

        /** The person typing N's numbers on E: E's confirmation, which they then type on N. */
        fun typeOnE(numbers: List<Int>): Int {
            val typed = if (mismatch) numbers.map { (it + 1) % 10_000 } else numbers
            return try {
                e!!.typed(typed).also { confirmation = it }
            } catch (ended: EnrolEnded) {
                toN += ended.cancel(e!!.transactionId)
                // The person has nothing to type: they stop.
                -1
            }
        }
    }

    private inner class Person(val plane: Plane, val says: Boolean = true) : JoinHost {
        var asked: Pair<String, String?>? = null
        override suspend fun join(person: String, handle: String?): Boolean {
            asked = person to handle
            return says
        }

        override suspend fun confirmation(numbers: List<Int>): Int? = plane.typeOnE(numbers).takeIf { it >= 0 }
    }

    private fun run(p: Plane) = EnrolJoinRun(
        p, plane, root, roots, newDevice, { crypto.ed25519Sign(newSeed, it) }, null, crypto, { now }, retryEvery = 1,
    )

    @Test
    fun aPhoneJoinsAndChecksTheChainItself() = runTest {
        val p = Plane()
        val person = Person(p)
        val out = run(p).run("abcde-fghij", person)
        val joined = assertIs<JoinOutcome.Joined>(out)
        assertEquals(this@EnrolJoinTests.person to "lee", person.asked)
        assertEquals("fld_new", joined.token)
        assertTrue(joined.joined.state.device(newDevice.key.kid) != null)
        assertTrue("fld_new" !in out.toString(), "the token isn't logged")
    }

    @Test
    fun noJoinSendsNothing() = runTest {
        val p = Plane()
        val out = run(p).run("abcde-fghij", Person(p, says = false))
        assertIs<JoinOutcome.NotJoined>(out)
        assertTrue(p.calls.none { it.endsWith("/messages") && it.startsWith("POST") })
        assertTrue("DELETE v1/chains/enrolments/e1" in p.calls)
    }

    @Test
    fun aMismatchOnEEndsItWithOurWords() = runTest {
        val p = Plane(mismatch = true)
        val out = assertIs<JoinOutcome.NotJoined>(run(p).run("abcde-fghij", Person(p)))
        assertTrue(out.words.startsWith("Stopped."), out.words)
        assertTrue("DELETE v1/chains/enrolments/e1" in p.calls)
    }

    @Test
    fun aRelayThatSaysJoinedDoesntDecideIt() = runTest {
        val p = Plane(eAdds = false)
        val out = assertIs<JoinOutcome.NotJoined>(run(p).run("abcde-fghij", Person(p)))
        assertEquals(false, out.keep, out.words)
    }

    @Test
    fun aCodeThatIsntOneSendsNothing() = runTest {
        val p = Plane()
        assertIs<JoinOutcome.NotJoined>(run(p).run("nope", Person(p)))
        assertTrue(p.calls.isEmpty())
    }

    @Test
    fun aRefusedJoinIsOurWords() = runTest {
        val refusing = object : Transport {
            override suspend fun send(request: APIRequest) = TransportResponse(409, "someone else used this code".encodeToByteArray())
        }
        val out = EnrolJoinRun(refusing, plane, root, roots, newDevice, { null }, null, crypto, { now }).run("abcde-fghij", Person(Plane()))
        assertTrue(assertIs<JoinOutcome.NotJoined>(out).words.startsWith("Someone else used this code"))
    }

    @Test
    fun knownEndingsAreOurOwnWords() {
        assertTrue(EnrolJoinRun.cancelWords("m.mismatched_sas", "anything").startsWith("The numbers didn't match"))
        assertEquals("Stopped: the person said no", EnrolJoinRun.cancelWords("x.custom", "the person said no"))
        assertEquals("Stopped. Nothing was added. Start again.", EnrolJoinRun.cancelWords("x.custom", "hidden​text"))
    }
}
