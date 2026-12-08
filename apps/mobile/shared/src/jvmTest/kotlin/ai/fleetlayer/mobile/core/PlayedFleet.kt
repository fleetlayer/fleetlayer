package ai.fleetlayer.mobile.core

import kotlin.test.assertEquals
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long

/** fleetlayer-plane's enrolment vectors: the plane, its root, the person's chain and the device already on it (E). */
internal class EnrolVectors {
    val crypto = BouncyCastlePlaneRootCrypto
    private val v: JsonObject = listOf(
        java.io.File("/plane-fixtures/enrol-vectors.json"),
        java.io.File("../../../crates/fleetlayer-plane/tests/fixtures/enrol-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private fun obj(k: String) = v.getValue(k).jsonObject
    val person = v.getValue("person").jsonPrimitive.content
    val now = v.getValue("now").jsonPrimitive.long
    val rootVersions = v.getValue("rootVersions").jsonArray.map { PlaneRootVersion.fromJson(it) }
    val roots = DeviceChain.rootStates(rootVersions, null, now, crypto)
    val chainBefore = v.getValue("chainBefore").jsonArray.map { ChainLink.fromJson(it) }
    val newSeed = hex(obj("newDevice").getValue("seed").jsonPrimitive.content)
    val newDevice = ChainDevice.fromJson(obj("newDevice").getValue("device"))
    private val target = obj("newDevice").getValue("target").jsonObject
    val plane = target.getValue("plane").jsonPrimitive.content
    val root = target.getValue("root").jsonPrimitive.content
    val existingSeed = hex(obj("existingDevice").getValue("seed").jsonPrimitive.content)
    val existingKey = PlaneRootAdmin.fromJson(obj("existingDevice").getValue("key"))
}

/**
 * The plane and E, played: relays N's messages to E, answers E's at once, and keeps the chain E adds to. `signedIn`
 * checks the body of N's sign-in (`POST v1/chains/verify`).
 */
internal class PlayedFleet(
    private val v: EnrolVectors,
    private val mismatch: Boolean = false,
    private val eAdds: Boolean = true,
    private val signedIn: (JsonObject) -> Unit = {},
) : Transport {
    var e: EnrolExisting? = null
    val toN = mutableListOf<EnrolMessage>()
    var links = v.chainBefore
    var ended: String? = null
    val calls = mutableListOf<String>()

    private fun ok(body: String) = TransportResponse(200, body.encodeToByteArray())

    override suspend fun send(request: APIRequest): TransportResponse {
        calls += "${request.method} ${request.path}"
        val body = request.body?.decodeToString()
        return when ("${request.method} ${request.path}") {
            "POST v1/chains/enrolments/join" -> ok("""{"id":"e1","token":"flen_t","person":"${v.person}","handle":"lee","expires":${v.now + 600}}""")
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
            "POST v1/chains/challenge" -> ok("""{"challenge":"ch1","plane":"${v.plane}","root":"${v.root}","expiresAt":0}""")
            "POST v1/chains/verify" -> {
                signedIn(Json.parseToJsonElement(body!!).jsonObject)
                ok("""{"token":"fld_new","device":"d_new","person":"${v.person}","handle":"lee"}""")
            }
            else -> if (request.path.startsWith("v1/chains/")) {
                assertEquals("Bearer fld_new", request.headers["Authorization"])
                ok(buildString {
                    append("""{"chain":"x","owner":"person:${v.person}","links":[""")
                    append(links.joinToString(",") { it.toJson().toString() })
                    append("]}")
                })
            } else {
                TransportResponse(404, ByteArray(0))
            }
        }
    }

    private suspend fun fromN(m: EnrolMessage) {
        when (m) {
            is EnrolMessage.Start -> {
                val (side, accept) = EnrolExisting.started(v.person, v.existingKey, m, v.crypto)
                e = side
                toN += accept
            }
            is EnrolMessage.Key -> toN += e!!.theirKey(m)
            is EnrolMessage.Mac -> {
                toN += e!!.theirMacs(m)
                toN += e!!.link(DeviceChain.replay(links, v.roots, null, v.now, v.crypto), v.now)
            }
            is EnrolMessage.Proof -> {
                val link = e!!.proved(m) { v.crypto.ed25519Sign(v.existingSeed, it) }
                if (eAdds) links = links + link
                ended = "joined"
            }
            is EnrolMessage.Cancel -> ended = "cancelled"
            else -> error("N doesn't send $m")
        }
    }

    /** The person typing N's numbers on E: E's confirmation, which they then type on N; -1 when E stopped. */
    fun typeOnE(numbers: List<Int>): Int {
        val typed = if (mismatch) numbers.map { (it + 1) % 10_000 } else numbers
        return try {
            e!!.typed(typed)
        } catch (ended: EnrolEnded) {
            toN += ended.cancel(e!!.transactionId)
            -1
        }
    }
}

/** The person: says whether to join (after `asking`), and types the numbers across. */
internal class PlayedPerson(
    private val fleet: PlayedFleet,
    private val says: Boolean = true,
    private val asking: () -> Unit = {},
) : JoinHost {
    var asked: Pair<String, String?>? = null
    val steps = mutableListOf<JoinStep>()

    override suspend fun join(person: String, handle: String?): Boolean {
        asking()
        asked = person to handle
        return says
    }

    override suspend fun confirmation(numbers: List<Int>): Int? = fleet.typeOnE(numbers).takeIf { it >= 0 }

    override fun step(step: JoinStep) {
        steps += step
    }
}
