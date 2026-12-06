package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

/**
 * A sealed summary opens on this device only when it's a reader, the node the session is on signed it with the key the
 * fleet lists and this device pinned, and the envelope is for that node and session. The age decryption is a stand-in
 * here (AgePqTests covers it): `open` hands back the inside this test signed.
 */
class SealedSummariesTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val seed = ByteArray(32) { 7 }
    private val other = ByteArray(32) { 9 }
    private val me = "age1pq1thisdevice"
    private val node = "laptop"

    private fun admin(s: ByteArray) = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(s))

    /** An envelope for `subject`, signed with `s`, sealed (in name) to this device and another reader. */
    private fun sealed(
        subject: String, s: ByteArray = seed, to: List<String>? = null, seq: Long = 5, sentence: String = "Fixed the build",
    ): Pair<JsonElement, String> {
        val from = admin(s)
        val readers = to ?: listOf(PlaneRoot.kid(me.encodeToByteArray()), "zzzzzzzzzzzzzzzz").sorted()
        val epoch = Envelopes.epoch(readers)
        val body = """{"sentence":"$sentence"}""".encodeToByteArray()
        val bytes = Envelopes.signedBytes("summary", subject, from, seq, 1_765_000_000, epoch, readers, body)
        val inside = JsonObject(
            mapOf(
                "kind" to JsonPrimitive("summary"), "subject" to JsonPrimitive(subject), "from" to from.toJson(),
                "seq" to JsonPrimitive(seq), "at" to JsonPrimitive(1_765_000_000), "epoch" to JsonPrimitive(epoch),
                "to" to JsonArray(readers.map { JsonPrimitive(it) }), "body" to JsonPrimitive(PlaneRoot.base64url(body)),
                "sig" to JsonPrimitive(PlaneRoot.base64url(crypto.ed25519Sign(s, bytes))),
            ),
        )
        val armored = "-----BEGIN AGE ENCRYPTED FILE-----\nAAAA\n-----END AGE ENCRYPTED FILE-----"
        val env = Json.parseToJsonElement(
            """{"v":1,"suite":"age-pq/1","kind":"summary","from":"${from.kid}","epoch":"$epoch",""" +
                """"to":${JsonArray(readers.map { JsonPrimitive(it) })},"sealed":${JsonPrimitive(armored)}}""",
        )
        return env to inside.toString()
    }

    private fun opener(
        inside: String, recipient: String? = me, key: ByteArray = seed, pins: MemorySenderPins = MemorySenderPins(),
        newest: MutableMap<String, Pair<Long, String>> = mutableMapOf(),
    ) =
        SealedSummaries(
            recipient = { recipient },
            open = { inside.encodeToByteArray() },
            signKey = { if (it == node) PlaneRoot.base64url(crypto.ed25519Public(key)) else null },
            pinned = pins::pinned,
            crypto = crypto,
            newest = newest,
        )

    @Test
    fun aSummarySealedToThisDeviceOpens() {
        val (env, inside) = sealed("laptop s1 hour 2026-12-06T10")
        assertEquals("Fixed the build", opener(inside).sentence(node, "s1", env))
    }

    @Test
    fun anythingElseStaysSealed() {
        val (env, inside) = sealed("laptop s1 hour 2026-12-06T10")
        assertNull(opener(inside, recipient = null).sentence(node, "s1", env), "no sealing key")
        assertNull(opener(inside, recipient = "age1pq1another").sentence(node, "s1", env), "not a reader")
        assertNull(opener(inside).sentence(node, "s2", env), "another session")
        assertNull(opener(inside).sentence("desktop", "s1", env), "another node")
        assertNull(opener(inside, key = other).sentence(node, "s1", env), "the fleet lists another key")
        val (forged, forgedInside) = sealed("laptop s1 hour 2026-12-06T10", s = other)
        assertNull(opener(forgedInside).sentence(node, "s1", forged), "signed by a key the node doesn't have")
        assertNull(opener(inside).sentence(node, "s1", JsonPrimitive("Sealed")), "not an envelope")
    }

    @Test
    fun anOlderSummaryServedAgainShowsTheNewerOne() {
        val newest = mutableMapOf<String, Pair<Long, String>>()
        val (env, inside) = sealed("laptop s1 hour 2026-12-06T11", seq = 9, sentence = "Shipped it")
        assertEquals("Shipped it", opener(inside, newest = newest).sentence(node, "s1", env))
        val (old, oldInside) = sealed("laptop s1 hour 2026-12-06T10", seq = 5)
        assertEquals("Shipped it", opener(oldInside, newest = newest).sentence(node, "s1", old))
    }

    @Test
    fun aNodesKeyIsPinnedTheFirstTime() {
        val pins = MemorySenderPins()
        val (env, inside) = sealed("laptop s1 hour 2026-12-06T10")
        assertEquals("Fixed the build", opener(inside, pins = pins).sentence(node, "s1", env))
        // The fleet now lists another key for the node, and the summary is signed with it: not believed.
        val (env2, inside2) = sealed("laptop s1 hour 2026-12-06T10", s = other)
        assertNull(opener(inside2, key = other, pins = pins).sentence(node, "s1", env2))
    }
}
