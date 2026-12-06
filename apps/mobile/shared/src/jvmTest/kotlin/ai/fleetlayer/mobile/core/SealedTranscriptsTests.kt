package ai.fleetlayer.mobile.core

import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/**
 * Transcript pages and hits a node sealed to this device (sc-10392), opened with the node's own checks
 * (sealed_transcripts.rs): through the client, as the control plane passes them on. The age decryption is a stand-in
 * (AgePqTests covers it): `open` hands back the inside the node signed.
 */
class SealedTranscriptsTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val seed = ByteArray(32) { 7 }
    private val other = ByteArray(32) { 9 }
    private val me = "age1pq1thisdevice"
    private val node = "laptop"
    private val nonce = "0123456789abcdef0000000000000000"

    private fun b64(s: String) = Base64.getEncoder().encodeToString(s.encodeToByteArray())

    /** An envelope of `kind` for `subject` with `body`, signed with `s`: the envelope and the inside `open` gives. */
    private fun seal(kind: String, subject: String, body: String, s: ByteArray = seed): Pair<JsonElement, String> {
        val from = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(s))
        val readers = listOf(PlaneRoot.kid(me.encodeToByteArray()))
        val epoch = Envelopes.epoch(readers)
        val bytes = body.encodeToByteArray()
        val signed = Envelopes.signedBytes(kind, subject, from, 5, 1_765_000_000, epoch, readers, bytes)
        val inside = JsonObject(
            mapOf(
                "kind" to JsonPrimitive(kind), "subject" to JsonPrimitive(subject), "from" to from.toJson(),
                "seq" to JsonPrimitive(5), "at" to JsonPrimitive(1_765_000_000), "epoch" to JsonPrimitive(epoch),
                "to" to JsonArray(readers.map { JsonPrimitive(it) }), "body" to JsonPrimitive(PlaneRoot.base64url(bytes)),
                "sig" to JsonPrimitive(PlaneRoot.base64url(crypto.ed25519Sign(s, signed))),
            ),
        )
        val armored = "-----BEGIN AGE ENCRYPTED FILE-----\nAAAA\n-----END AGE ENCRYPTED FILE-----"
        val env = Json.parseToJsonElement(
            """{"v":1,"suite":"age-pq/1","kind":"$kind","from":"${from.kid}","epoch":"$epoch",""" +
                """"to":${JsonArray(readers.map { JsonPrimitive(it) })},"sealed":${JsonPrimitive(armored)}}""",
        )
        return env to inside.toString()
    }

    /** The node's answer to a timeline read: its range back, its names, and two items. */
    private fun timelinePage(
        range: String,
        names: String = """["s1","web","web (laptop)"]""",
        sessionId: String = "s1",
        subject: String = "$node $nonce",
        s: ByteArray = seed,
    ): Pair<JsonElement, String> {
        val items = b64("""{"id":"10.0","kind":"user","text":"hi"}""" + "\n" + """{"id":"40.0","kind":"assistant","text":"hello"}""" + "\n")
        val chunk = """{"sessionId":"$sessionId","format":"fleetlayer-timeline","size":90,"offset":0,"next":90,"data":"$items","epoch":"e1"}"""
        return seal("transcript.page", subject, """{"range":$range,"names":$names,"chunk":$chunk}""", s)
    }

    private val newestRange = """{"tail":2097152,"timeline":true,"nonce":"$nonce"}"""

    /** A control plane that answers every read with `answer`, keeping what it was asked. */
    private class Plane(var answer: String) : Transport {
        val asked = mutableListOf<APIRequest>()
        override suspend fun send(request: APIRequest): TransportResponse {
            asked += request
            return TransportResponse(200, answer.encodeToByteArray())
        }
    }

    private fun client(plane: Plane, inside: String, key: ByteArray? = seed, seen: SealedSeen = MemorySealedSeen()): Client<Plane> {
        val c = Client(plane)
        c.sealed = SealedTranscripts(
            recipient = { me },
            open = { inside.encodeToByteArray() },
            keys = { n -> if (n == node) key?.let(crypto::ed25519Public) else null },
            seen = seen,
            crypto = object : PlaneRootCrypto by crypto {
                override fun random32(): ByteArray = ByteArray(32).also { "0123456789abcdef".chunked(2).forEachIndexed { i, h -> it[i] = h.toInt(16).toByte() } }
            },
        )
        return c
    }

    private fun answer(env: JsonElement, sessionId: String = "s1", format: String = "fleetlayer-timeline") =
        """{"sessionId":"$sessionId","format":"$format","sealed":$env}"""

    @Test
    fun aSealedTimelinePageOpensAsTheRoutesAnswer() = runTest {
        val (env, inside) = timelinePage(newestRange)
        val plane = Plane(answer(env))
        val page = client(plane, inside).timeline("web@laptop", Timeline.Request.Newest)
        assertEquals("s1", page.sessionId)
        assertEquals(90, page.next)
        assertEquals(2, page.items.size)
        assertTrue(plane.asked.single().query.any { it.name == "nonce" && it.value == nonce }, "the nonce goes with the read")
    }

    @Test
    fun aPageThatIsntThisRequestsDoesntOpen() = runTest {
        val cases = mapOf(
            "another request's range" to timelinePage("""{"tail":1024,"timeline":true,"nonce":"$nonce"}"""),
            "another nonce in the subject" to timelinePage(newestRange, subject = "$node ffffffffffffffffffffffffffffffff"),
            "another node's subject" to timelinePage(newestRange, subject = "desktop $nonce"),
            "another session's page" to timelinePage(newestRange, names = """["s2","api"]"""),
            "relabelled outside" to timelinePage(newestRange, sessionId = "s9"),
            "signed by a key the sign-in service doesn't vouch for" to timelinePage(newestRange, s = other),
        )
        for ((what, sealed) in cases) {
            val (env, inside) = sealed
            assertFailsWith<APIError.Refused>(what) { client(Plane(answer(env)), inside).timeline("web@laptop", Timeline.Request.Newest) }
        }
        // The sign-in service vouches for no key: sealed to someone else's devices, as far as this phone can tell.
        val (env, inside) = timelinePage(newestRange)
        val e = assertFailsWith<APIError.Refused> { client(Plane(answer(env)), inside, key = null).timeline("web@laptop", Timeline.Request.Newest) }
        assertEquals(SealedTranscripts.sealedTo(node), e.reason)
    }

    @Test
    fun aClearPageFromANodeThatSealedBeforeIsRefused() = runTest {
        val seen = MemorySealedSeen()
        val clear = """{"sessionId":"s1","epoch":"e1","size":0,"offset":0,"next":0,"items":[]}"""
        // Never sealed: read as it came.
        assertEquals(0, client(Plane(clear), "", seen = seen).timeline("web@laptop", Timeline.Request.Newest).items.size)
        val (env, inside) = timelinePage(newestRange)
        client(Plane(answer(env)), inside, seen = seen).timeline("web@laptop", Timeline.Request.Newest)
        assertFailsWith<APIError.Refused> { client(Plane(clear), "", seen = seen).timeline("web@laptop", Timeline.Request.Newest) }
    }

    /**
     * A page the node's own code sealed (`sealed_transcripts_tests.rs` `fixture_page_for_the_phone`: node `laptop`, seed
     * `[1; 32]`, the newest page with the plane's default tail, nonce `N1`) to `AgePqTests`' key, opened with the real
     * age decryption against the range the phone rebuilds: the layouts and the range agree.
     */
    @Test
    fun aRustSealedPageOpens() = runTest {
        val answer = Json.parseToJsonElement(kotlin.test.assertNotNull(javaClass.getResource("/rust-sealed-page.json")).readText())
        val id = kotlin.test.assertNotNull(ai.fleetlayer.mobile.push.AgePqIdentity.parse(ai.fleetlayer.mobile.push.AgePqTests.IDENTITY))
        val n1 = "0123456789abcdef0123456789abcdef"
        fun opener() = SealedTranscripts({ id.recipient }, id::open, { n -> if (n == node) crypto.ed25519Public(ByteArray(32) { 1 }) else null }, MemorySealedSeen(), crypto)
        val chunk = kotlin.test.assertNotNull(opener().page("web@$node", SealedReads.timeline(Timeline.Request.Newest, null, null, n1), answer))
        val items = SealedReads.timelineAnswer(chunk)["items"]!!.jsonArrayOrEmpty()
        assertEquals("hi", items.single().jsonObject["text"]!!.jsonPrimitive.content)
        // Another request's range, or a name the page doesn't go by: refused.
        assertFailsWith<SealedPageProblem> { opener().page("web@$node", SealedReads.timeline(Timeline.Request.Newest, 4096, null, n1), answer) }
        assertFailsWith<SealedPageProblem> { opener().page("other@$node", SealedReads.timeline(Timeline.Request.Newest, null, null, n1), answer) }
    }

    private fun JsonElement.jsonArrayOrEmpty(): JsonArray = this as? JsonArray ?: JsonArray(emptyList())

    @Test
    fun theRangesAreTheControlPlanesOwn() {
        fun s(o: JsonObject) = o.toString()
        assertEquals(
            """{"offset":120,"agentId":"a1","timeline":true,"nonce":"n"}""",
            s(SealedReads.timeline(Timeline.Request.After(120), tail = 4096, agentId = "a1", nonce = "n")),
        )
        assertEquals(
            """{"tail":16777216,"before":300,"timeline":true,"nonce":"n"}""",
            s(SealedReads.timeline(Timeline.Request.Before(300), tail = 99_000_000, agentId = null, nonce = "n")),
        )
        assertEquals("""{"subagents":true,"nonce":"n"}""", s(SealedReads.subagents("n")))
        assertEquals("""{"offset":40,"lines":1,"nonce":"n"}""", s(SealedReads.record(40, null, "n")))
        assertEquals(
            """{"image":{"at":40,"path":"~/a.png"},"nonce":"n"}""",
            s(SealedReads.image(40, "~/a.png", 0, null, "n")),
        )
        assertEquals("""{"offset":5,"agentId":"a","image":{"at":40,"path":"/a.png"},"nonce":"n"}""", s(SealedReads.image(40, "/a.png", 5, "a", "n")))
    }

    @Test
    fun aRecordOpensOnlyWhereItStarts() = runTest {
        val range = """{"offset":40,"lines":1,"nonce":"$nonce"}"""
        val data = b64("""{"type":"assistant","x":1}""" + "\n")
        fun page(offset: Int) = seal(
            "transcript.page", "$node $nonce",
            """{"range":$range,"names":["s1","web"],"chunk":{"sessionId":"s1","format":"claude","size":9,"offset":$offset,"next":9,"data":"$data"}}""",
        )
        val (env, inside) = page(40)
        val record = client(Plane(answer(env, format = "claude")), inside).record("web@laptop", ItemID(40, 0))
        assertEquals("assistant", Json.parseToJsonElement(record.decodeToString()).jsonObject["record"]!!.jsonObject["type"]!!.jsonPrimitive.content)
        val (inner, innerInside) = page(41)
        assertFailsWith<APIError.NotFound> { client(Plane(answer(inner, format = "claude")), innerInside).record("web@laptop", ItemID(40, 0)) }
    }

    @Test
    fun sealedHitsOpenInPlaceAndOnesThatDontAreLeftOut() = runTest {
        val hit = """{"sessionId":"s1","offset":40,"tab":"web","excerpt":"the footer is fixed","kind":"assistant"}"""
        val (env, inside) = seal("transcript.hit", "$node $nonce", """{"text":"footer","hit":$hit}""")
        val opener = client(Plane(""), inside).sealed!!
        fun outside(offset: Int, sealed: JsonElement? = env) =
            Json.parseToJsonElement("""{"node":"$node","sessionId":"s1","offset":$offset,"excerpt":"","score":3${sealed?.let { ""","sealed":$it""" } ?: ""}}""").jsonObject
        val opened = opener.hits("footer", nonce, listOf(outside(40), outside(41), outside(40)))
        assertEquals(1, opened.size, "the moved one is left out, and the same hit twice shown once")
        assertEquals("the footer is fixed", opened[0]["excerpt"]!!.jsonPrimitive.content)
        assertEquals("3", opened[0]["score"]!!.jsonPrimitive.content)
        assertTrue(opener.hits("header", nonce, listOf(outside(40))).isEmpty(), "a hit for another search")
        // Now that the node has sealed, a clear hit from it is left out too.
        assertTrue(opener.hits("footer", nonce, listOf(outside(40, sealed = null))).isEmpty())
    }

    @Test
    fun aClearRecordOfAnyShapeFromANodeThatSealedIsRefused() = runTest {
        val seen = MemorySealedSeen()
        val (env, inside) = timelinePage(newestRange)
        client(Plane(answer(env)), inside, seen = seen).timeline("web@laptop", Timeline.Request.Newest)
        for (clear in listOf("\"a record\"", "[1,2]", "{\"sessionId\":\"s1\",\"record\":{}}")) {
            assertFailsWith<APIError.Refused>(clear) { client(Plane(clear), "", seen = seen).record("web@laptop", ItemID(40, 0)) }
        }
    }

    @Test
    fun whatsSealedInsideIsNeverACrash() = runTest {
        // A real envelope to this device whose inside isn't JSON, or isn't an envelope's inside: sealed, not a crash.
        val (env, _) = timelinePage(newestRange)
        for (inside in listOf("not json", "[]", "{\"kind\":3}")) {
            assertFailsWith<APIError.Refused>(inside) { client(Plane(answer(env)), inside).timeline("web@laptop", Timeline.Request.Newest) }
            assertTrue(client(Plane(""), inside).sealed!!.hits("footer", nonce, emptyList()).isEmpty())
        }
    }

    @Test
    fun aClearHitBesideASealedOneFromTheSameNodeIsLeftOutTheFirstTime() = runTest {
        val hit = """{"sessionId":"s1","offset":40,"excerpt":"the footer is fixed"}"""
        val (env, inside) = seal("transcript.hit", "$node $nonce", """{"text":"footer","hit":$hit}""")
        val opener = client(Plane(""), inside).sealed!!
        val fake = Json.parseToJsonElement("""{"node":"$node","sessionId":"s1","offset":10,"excerpt":"made up","tab":"web"}""").jsonObject
        val real = Json.parseToJsonElement("""{"node":"$node","sessionId":"s1","offset":40,"excerpt":"","tab":"plane's","sealed":$env}""").jsonObject
        val other = Json.parseToJsonElement("""{"node":"desktop","sessionId":"s7","offset":1,"excerpt":"clear and fine"}""").jsonObject
        val opened = opener.hits("footer", nonce, listOf(fake, real, other))
        assertEquals(listOf("the footer is fixed", "clear and fine"), opened.map { it["excerpt"]!!.jsonPrimitive.content })
        assertEquals(null, opened[0]["tab"], "the tab is only the node's own")
    }
}
