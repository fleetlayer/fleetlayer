package ai.fleetlayer.mobile.core

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long

/** The phone checks device chains as `fleetlayer_plane::chain` does, against the vectors it writes (chain_tests.rs). */
class DeviceChainTests {
    private val crypto = BouncyCastlePlaneRootCrypto

    // Mounted at /plane-fixtures in the build container (scripts/on-dev, mobile.yml); the checkout's own copy otherwise.
    private val vectors: JsonObject = listOf(
        File("/plane-fixtures/device-chain-vectors.json"),
        File("../../../crates/fleetlayer-plane/tests/fixtures/device-chain-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private val now = vectors.getValue("now").jsonPrimitive.long
    private val roots = DeviceChain.rootStates(
        vectors.getValue("rootVersions").jsonArray.map { PlaneRootVersion.fromJson(it) }, null, now, crypto,
    )

    private fun links(case: JsonElement): List<ChainLink> = case.jsonObject.getValue("links").jsonArray.map { ChainLink.fromJson(it) }

    private fun name(case: JsonElement) = case.jsonObject.getValue("name").jsonPrimitive.content

    private fun refusal(block: () -> Unit): String = assertFailsWith<ChainProblem> { block() }.kind.wire

    @Test
    fun aValidChainEndsWhereRustSaysAndItsLinksReadBackAsServed() {
        for (case in vectors.getValue("valid").jsonArray) {
            val state = DeviceChain.replay(links(case), roots, null, now, crypto)
            assertEquals(case.jsonObject.getValue("state"), state.toJson(), name(case))
            for (raw in case.jsonObject.getValue("links").jsonArray) assertEquals(raw, ChainLink.fromJson(raw).toJson(), name(case))
        }
        // The second chain revokes the Mac and adds a node: what's left, and what's gone for good.
        val last = DeviceChain.replay(links(vectors.getValue("valid").jsonArray.last()), roots, null, now, crypto)
        assertEquals(1, last.nodes.size)
        assertTrue(last.gone.isNotEmpty())
    }

    @Test
    fun eachRefusedChainIsRefusedForRustsReason() {
        for (case in vectors.getValue("refused").jsonArray) {
            val want = case.jsonObject.getValue("error").jsonPrimitive.content
            assertEquals(want, refusal { DeviceChain.replay(links(case), roots, null, now, crypto) }, name(case))
        }
    }

    @Test
    fun aRolledBackOrForkedChainFailsItsPin() {
        for (case in vectors.getValue("pins").jsonArray) {
            val p = case.jsonObject.getValue("pin").jsonObject
            val pin = ChainPin(p.getValue("chain").jsonPrimitive.content, p.getValue("seq").jsonPrimitive.long, p.getValue("hash").jsonPrimitive.content)
            val want = case.jsonObject.getValue("error").jsonPrimitive.content
            val ls = links(case)
            assertEquals(want, refusal { DeviceChain.checkPin(pin, ls, DeviceChain.replay(ls, roots, null, now, crypto)) }, name(case))
        }
        // The chain it was pinned at passes, and so does one that has grown since.
        val ls = links(vectors.getValue("valid").jsonArray.last())
        val grown = DeviceChain.replay(ls, roots, null, now, crypto)
        val earlier = DeviceChain.replay(ls.take(2), roots, null, now, crypto)
        DeviceChain.checkPin(earlier.pin, ls, grown)
        DeviceChain.checkPin(grown.pin, ls, grown)
        // Asked for one person, another's chain is refused.
        assertEquals("pin", refusal { DeviceChain.replayFor(ls, roots, ChainOwner.Person("p_sam"), null, now, crypto) })
        assertEquals("pin", refusal { DeviceChain.replay(ls, roots, "fc_aaaaaaaaaaaaaaaaaaaaaaaaaa", now, crypto) })
    }

    @Test
    fun labelsAreCheckedWithRustsFrozenTable() {
        val labels = vectors.getValue("labels").jsonObject
        val hidden = labels.getValue("hidden").jsonArray.map { r -> r.jsonArray.let { it[0].jsonPrimitive.int to it[1].jsonPrimitive.int } }
        assertEquals(hidden, DeviceChain.HIDDEN)
        for (s in labels.getValue("refused").jsonArray.map { it.jsonPrimitive.content }) assertFalse(DeviceChain.labelOk(s), "refused: ${s.escaped()}")
        for (s in labels.getValue("accepted").jsonArray.map { it.jsonPrimitive.content }) assertTrue(DeviceChain.labelOk(s), "accepted: ${s.escaped()}")
    }

    @Test
    fun aSignInIsTheBytesRustSignsAndChecksOut() {
        val login = vectors.getValue("login").jsonObject
        fun field(n: String) = login.getValue(n).jsonPrimitive.content
        val state = vectors.getValue("valid").jsonArray
            .map { DeviceChain.replay(links(it), roots, null, now, crypto) }
            .first { it.chain == field("chain") && it.loginKey(field("kid")) != null }
        val bytes = DeviceChain.loginBytes(state.plane, state.root, state.chain, field("kid"), field("challenge"), field("label"))
        assertEquals(field("bytes"), bytes.decodeToString())
        val sig = PlaneRoot.unbase64url(field("sig"))!!
        val device = DeviceChain.checkLogin(state, field("kid"), field("challenge"), field("label"), sig, crypto)
        assertTrue(device.device.key.kid == field("kid") || device.device.login?.kid == field("kid"))
        // Another label, or a challenge that isn't 32 bytes, fails.
        assertEquals("signature", refusal { DeviceChain.checkLogin(state, field("kid"), field("challenge"), "Someone else", sig, crypto) })
        assertEquals("malformed", refusal { DeviceChain.checkLogin(state, field("kid"), "c2hvcnQ", field("label"), sig, crypto) })
    }

    @Test
    fun aLinkWithAFieldRustDoesntKnowIsMalformed() {
        val raw = vectors.getValue("valid").jsonArray.first().jsonObject.getValue("links").jsonArray.first().jsonObject
        val odd = JsonObject(raw + ("extra" to JsonPrimitive(1)))
        assertEquals("malformed", refusal { ChainLink.fromJson(odd) })
        val inner = JsonObject(raw.getValue("link").jsonObject + ("note" to JsonPrimitive("x")))
        assertEquals("malformed", refusal { ChainLink.fromJson(JsonObject(raw + ("link" to inner))) })
        assertEquals("malformed", refusal { ChainLink.fromJson(JsonArray(emptyList())) })
    }

    @Test
    fun anAttestationBesideALinkThatBringsInADeviceIsKeptOutsideTheHash() {
        val all = vectors.getValue("valid").jsonArray.flatMap { it.jsonObject.getValue("links").jsonArray }.map { it.jsonObject }
        val attestation = JsonObject(mapOf("kind" to JsonPrimitive("apple"), "object" to JsonPrimitive("bytes")))
        // A link that adds a device takes one, keeps it as served, and hashes as it did without it.
        val add = all.first { ChainLink.fromJson(it).link.op is ChainOp.Add }
        val attested = ChainLink.fromJson(JsonObject(add + ("attestation" to attestation)))
        assertEquals(attestation, attested.attestation)
        assertEquals(ChainLink.fromJson(add).hash, attested.hash)
        assertEquals(JsonObject(add + ("attestation" to attestation)), attested.toJson())
        // Any other link carrying one is refused, as the Rust check refuses it; so is one that isn't an object.
        val other = all.first { val op = ChainLink.fromJson(it).link.op; op !is ChainOp.Add && op !is ChainOp.Rotate }
        assertEquals("kind", refusal { ChainLink.fromJson(JsonObject(other + ("attestation" to attestation))) })
        assertEquals("malformed", refusal { ChainLink.fromJson(JsonObject(add + ("attestation" to JsonPrimitive("x")))) })
    }

    @Test
    fun aNodesAgeKeysAreReadAsAgeWritesThem() {
        val node = vectors.getValue("valid").jsonArray.flatMap { links(it) }.mapNotNull { (it.link.op as? ChainOp.Node)?.node }.first()
        assertTrue(AgeRecipient.isX25519(node.x25519))
        assertTrue(AgeRecipient.isPq(node.pq))
        assertFalse(AgeRecipient.isX25519(node.pq))
        assertFalse(AgeRecipient.isPq(node.x25519))
        assertFalse(AgeRecipient.isX25519(node.x25519.uppercase()))
        // One character changed breaks the checksum.
        val last = node.x25519.last()
        assertFalse(AgeRecipient.isX25519(node.x25519.dropLast(1) + (if (last == 'q') 'p' else 'q')))
    }

    private fun String.escaped() = map { if (it.code < 0x20 || it.code > 0x7e) "\\u%04x".format(it.code) else it.toString() }.joinToString("")
}
