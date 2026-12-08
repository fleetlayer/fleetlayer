package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** sc-10755: the phone's `m.sas.v1` against fleetlayer-plane's vectors (sas.rs checks them against vodozemac too). */
class SasTests {
    private val crypto = BouncyCastlePlaneRootCrypto

    private val vectors: JsonObject = listOf(
        java.io.File("/plane-fixtures/sas-vectors.json"),
        java.io.File("../../../crates/fleetlayer-plane/tests/fixtures/sas-vectors.json"),
    ).first { it.isFile }.readText().let { Json.parseToJsonElement(it).jsonObject }

    private fun str(o: JsonObject, k: String) = o.getValue(k).jsonPrimitive.content
    private fun hex(s: String) = s.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private fun side(name: String) = vectors.getValue(name).jsonObject
    private fun sas(name: String) = Sas.fromSecret(hex(str(side(name), "secret")), crypto)

    private val alicePhone = SasDevice("p_alice", "ALICEPHONE")
    private val aliceMac = SasDevice("p_alice", "ALICEMAC")

    @Test
    fun theKeysTheCommitmentAndTheCodeAreTheVectors() {
        val alice = sas("alice")
        val bob = sas("bob")
        assertEquals(str(side("alice"), "public"), alice.publicB64)
        assertEquals(str(side("bob"), "public"), bob.publicB64)
        val start = str(vectors, "start")
        // The start message's canonical JSON, however its keys came.
        val shuffled = Json.parseToJsonElement(start).jsonObject.entries.reversed().associate { it.key to it.value }
        assertEquals(start, Sas.canonicalJson(JsonObject(shuffled)))
        val commitment = Sas.commitment(bob.publicB64, start)
        assertEquals(str(vectors, "commitment"), commitment)
        assertTrue(Sas.checkCommitment(commitment, bob.publicB64, start))
        assertFalse(Sas.checkCommitment(commitment, alice.publicB64, start))
        assertFalse(Sas.checkCommitment(commitment, bob.publicB64, start.replace("txn-1", "txn-2")))

        val info = Sas.sasInfo(alicePhone, alice.publicB64, aliceMac, bob.publicB64, "txn-1")
        assertEquals(str(vectors, "sasInfo"), info)
        val a = alice.agree(bob.publicB64)
        val b = bob.agree(alice.publicB64)
        assertEquals(str(vectors, "bytes"), a.bytes(info).joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') })
        assertEquals(vectors.getValue("decimals").jsonArray.map { it.jsonPrimitive.int }, a.decimals(info))
        assertEquals(a.decimals(info), b.decimals(info))
        assertEquals(vectors.getValue("emoji").jsonArray.map { it.jsonPrimitive.int }, a.emojiIndexes(info))
    }

    @Test
    fun theMacsAreTheVectorsAndCheckInConstantTime() {
        val mac = vectors.getValue("mac").jsonObject
        val a = sas("alice").agree(sas("bob").publicB64)
        val b = sas("bob").agree(sas("alice").publicB64)
        val keyInfo = Sas.macInfo(aliceMac, alicePhone, "txn-1", "ed25519:ALICEMAC")
        assertEquals(str(mac, "keyInfo"), keyInfo)
        assertEquals(str(mac, "keyMac"), b.mac(str(mac, "key"), keyInfo))
        assertTrue(a.checkMac(str(mac, "key"), keyInfo, str(mac, "keyMac")))
        val idsInfo = Sas.macInfo(aliceMac, alicePhone, "txn-1", "KEY_IDS")
        assertEquals(str(mac, "idsInfo"), idsInfo)
        assertEquals(str(mac, "idsMac"), b.mac(str(mac, "ids"), idsInfo))
        // Another key, another info string or a padded MAC doesn't check.
        assertFalse(a.checkMac("another-key", keyInfo, str(mac, "keyMac")))
        assertFalse(a.checkMac(str(mac, "key"), idsInfo, str(mac, "keyMac")))
        assertFalse(a.checkMac(str(mac, "key"), keyInfo, str(mac, "keyMac") + "="))
    }

    @Test
    fun aKeyThatMakesNoSecretIsRefused() {
        val alice = sas("alice")
        // The identity point and the other small-order points make an all-zero secret.
        val zero = Sas.b64(ByteArray(32))
        assertFailsWith<SasProblem> { alice.agree(zero) }
        val one = Sas.b64(ByteArray(32).also { it[0] = 1 })
        assertFailsWith<SasProblem> { alice.agree(one) }
        assertFailsWith<SasProblem> { alice.agree("not base64!") }
        assertFailsWith<SasProblem> { alice.agree(Sas.b64(ByteArray(31))) }
        // Padded base64 is a second spelling of the same key: refused.
        assertFailsWith<SasProblem> { alice.agree(str(side("bob"), "public") + "=") }
    }

    @Test
    fun theInfoStringsNameOnlyFixedIdsAndRealKeys() {
        val key = sas("alice").publicB64
        assertFailsWith<SasProblem> { SasDevice("p_alice", "ALICE|PHONE") }
        assertFailsWith<SasProblem> { SasDevice("Alice Smith", "ALICEPHONE") }
        assertFailsWith<SasProblem> { SasDevice("p_alice", "Alice’s iPhone") }
        assertFailsWith<SasProblem> { SasDevice("", "ALICEPHONE") }
        assertFailsWith<SasProblem> { Sas.sasInfo(alicePhone, key, aliceMac, "not-a-key", "txn-1") }
        assertFailsWith<SasProblem> { Sas.sasInfo(alicePhone, key, aliceMac, key, "txn|1") }
        assertFailsWith<SasProblem> { Sas.macInfo(alicePhone, aliceMac, "txn-1", "ed25519 KEY") }
        // A start message outside what canonical JSON here takes is refused, not guessed at.
        assertFailsWith<SasProblem> { Sas.canonicalJson(Json.parseToJsonElement("""{"a":1.5}""")) }
        // Text as fleetlayer-plane's canonical writes it (serde_json): UTF-8 as it is, control characters escaped.
        assertEquals("{\"a\":\"Lee’s é\\u0001\\n\"}", Sas.canonicalJson(Json.parseToJsonElement("{\"a\":\"Lee’s é\\u0001\\n\"}")))
        assertFailsWith<SasProblem> { Sas.canonicalJson(Json.parseToJsonElement("{\"a\":\"\\ud800\"}")) }
        assertEquals("""{"a":[1,true,"x\"y"],"b":null}""", Sas.canonicalJson(Json.parseToJsonElement("""{ "b": null, "a": [1, true, "x\"y"] }""")))
    }

    @Test
    fun eachAttemptHasFreshKeysAndAgreesOnce() {
        assertFalse(Sas.fresh(crypto).publicB64 == Sas.fresh(crypto).publicB64)
        // One key pair can't be agreed with two keys (hosted audit, #92), and an ended one can't be agreed at all.
        val alice = sas("alice")
        alice.agree(sas("bob").publicB64)
        assertFailsWith<SasProblem> { alice.agree(sas("bob").publicB64) }
        val ended = sas("alice").also { it.wipe() }
        assertFailsWith<SasProblem> { ended.agree(sas("bob").publicB64) }
    }
}
