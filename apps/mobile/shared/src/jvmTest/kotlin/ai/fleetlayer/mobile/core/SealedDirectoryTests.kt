package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Session names a node sealed to its owner's devices (sc-10459), opened with the node's own checks
 * (sealed_directory.rs). The age decryption is a stand-in (AgePqTests covers it): `open` hands back the inside of the
 * file it's given, which here is the inside itself.
 */
class SealedDirectoryTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val home = ByteArray(32) { 7 }
    private val other = ByteArray(32) { 9 }
    private val me = "age1pq1thisdevice"

    /** An entry of `kind` for `subject` with `body`, signed with `s` at `seq`; the armored file is the inside itself. */
    private fun seal(subject: String, body: String, s: ByteArray = home, seq: Long = 5, kind: String = SealedDirectory.KIND): JsonElement {
        val from = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(s))
        val readers = listOf(PlaneRoot.kid(me.encodeToByteArray()))
        val epoch = Envelopes.epoch(readers)
        val bytes = body.encodeToByteArray()
        val signed = Envelopes.signedBytes(kind, subject, from, seq, 1_765_000_000, epoch, readers, bytes)
        val inside = JsonObject(
            mapOf(
                "kind" to JsonPrimitive(kind), "subject" to JsonPrimitive(subject), "from" to from.toJson(),
                "seq" to JsonPrimitive(seq), "at" to JsonPrimitive(1_765_000_000), "epoch" to JsonPrimitive(epoch),
                "to" to JsonArray(readers.map { JsonPrimitive(it) }), "body" to JsonPrimitive(PlaneRoot.base64url(bytes)),
                "sig" to JsonPrimitive(PlaneRoot.base64url(crypto.ed25519Sign(s, signed))),
            ),
        )
        val b64 = java.util.Base64.getEncoder().encodeToString(inside.toString().encodeToByteArray())
        val armored = "-----BEGIN AGE ENCRYPTED FILE-----\n" + b64.chunked(64).joinToString("\n") + "\n-----END AGE ENCRYPTED FILE-----"
        return Json.parseToJsonElement(
            """{"v":1,"suite":"age-pq/1","kind":"$kind","from":"${from.kid}","epoch":"$epoch",""" +
                """"to":${JsonArray(readers.map { JsonPrimitive(it) })},"sealed":${JsonPrimitive(armored)}}""",
        )
    }

    private fun names(tab: String = "review") = """{"tab":"$tab","title":"Fix CI","cwd":"/srv/app","workspace":"work"}"""

    private fun opener(keys: Map<String, ByteArray> = mapOf("home" to home)) = SealedDirectory(
        recipient = { me },
        open = { it },
        keyOf = { keys[it]?.let(crypto::ed25519Public) },
        crypto = crypto,
    )

    private fun session(node: String = "home", id: String = "s1", entry: JsonElement? = null) =
        Session(node = node, sessionId = id, tab = "plane-tab", title = "plane title", cwd = "/plane", sealedDirectory = entry)

    @Test
    fun anEntryFromItsNodeOpensInPlaceOfTheClearNames() {
        val s = opener().open(listOf(session(entry = seal("home s1", names())))).single()
        assertEquals(Triple("review", "Fix CI", "/srv/app"), Triple(s.tab, s.title, s.cwd))
        assertNull(s.sealedDirectory)
        assertEquals("review@home", s.address)
    }

    @Test
    fun anEntryThatDoesntCheckOutShowsNoNameAtAll() {
        val cases = mapOf(
            "another session's" to seal("home s2", names()),
            "another node's" to seal("other s1", names()),
            "signed by another node" to seal("home s1", names(), s = other),
            "another kind" to seal("home s1", names(), kind = "summary"),
            "not an envelope" to JsonPrimitive("review"),
        )
        for ((why, entry) in cases) {
            val s = opener(mapOf("home" to home, "other" to other)).open(listOf(session(entry = entry))).single()
            assertEquals(listOf(null, null, null), listOf(s.tab, s.title, s.cwd), why)
            assertEquals("s1@home", s.address, why)
        }
    }

    @Test
    fun aTabThatReadsAsAPersonOrAPluginIsntShownAsOne() {
        for (tab in listOf("person:sam", "Team:ops", " plugin:browser", "owned-by:x")) {
            val s = opener().open(listOf(session(entry = seal("home s1", names(tab))))).single()
            assertNull(s.tab, tab)
            assertEquals("Fix CI", s.title)
        }
    }

    @Test
    fun anOlderEntryServedAgainShowsTheNewerNames() {
        val o = opener()
        assertEquals("review-2", o.open(listOf(session(entry = seal("home s1", names("review-2"), seq = 200)))).single().tab)
        assertEquals("review-2", o.open(listOf(session(entry = seal("home s1", names("review"), seq = 100)))).single().tab)
        assertEquals("review-3", o.open(listOf(session(entry = seal("home s1", names("review-3"), seq = 300)))).single().tab)
    }

    @Test
    fun aNodeThatSealsNamesHasNoneShownInTheClearWhileOthersKeepTheirs() {
        val o = opener()
        val first = o.open(listOf(session(entry = seal("home s1", names())), session(id = "s2"), session(node = "desk")))
        assertEquals(listOf("review", null, "plane-tab"), first.map { it.tab })
        assertEquals(listOf("/srv/app", null, "/plane"), first.map { it.cwd })
        // Later, with no entry at all from home: its names stay hidden.
        assertEquals(listOf(null, "plane-tab"), o.open(listOf(session(id = "s2"), session(node = "desk"))).map { it.tab })
    }

    @Test
    fun theSameEntryIsOpenedOnce() {
        var opens = 0
        val o = SealedDirectory({ me }, { opens++; it }, { crypto.ed25519Public(home) }, crypto)
        val entry = seal("home s1", names())
        repeat(3) { assertEquals("review", o.open(listOf(session(entry = entry))).single().tab) }
        assertEquals(1, opens)
    }

    /**
     * An entry the node's own code sealed (`sealed_directory.rs` `fixture_for_the_phone`, signed by seed `[1; 32]`) to
     * `AgePqTests`' key, opened with the real age decryption: the layouts agree.
     */
    @Test
    fun aRustSealedEntryOpens() {
        val entry = Json.parseToJsonElement(assertNotNull(javaClass.getResource("/rust-sealed-directory.json")).readText())
        val id = assertNotNull(ai.fleetlayer.mobile.push.AgePqIdentity.parse(ai.fleetlayer.mobile.push.AgePqTests.IDENTITY))
        val opener = SealedDirectory({ id.recipient }, id::open, { if (it == "home") crypto.ed25519Public(ByteArray(32) { 1 }) else null }, crypto)
        assertEquals(SessionNames("review", "Fix CI", "/srv/app"), opener.names("home", "s1", entry))
        // Not for another session, nor from a key the sign-in service doesn't vouch for.
        assertNull(opener.names("home", "s2", entry))
        assertNull(SealedDirectory({ id.recipient }, id::open, { crypto.ed25519Public(other) }, crypto).names("home", "s1", entry))
    }

    @Test
    fun aNodeWhoseKeyIsntKnownYetIsAskedFor() {
        val o = opener(keys = emptyMap())
        val s = o.open(listOf(session(entry = seal("home s1", names())))).single()
        assertNull(s.tab)
        assertEquals(setOf("home"), o.keysWanted)
        // Without a way to check a signature, nothing opens.
        val none = SealedDirectory({ me }, { it }, { crypto.ed25519Public(home) }, crypto = null)
        assertNull(none.open(listOf(session(entry = seal("home s1", names())))).single().tab)
        assertTrue(opener().apply { open(listOf(session(entry = seal("home s1", names())))) }.keysWanted.isEmpty())
    }
}
