package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** The add the sign-in service reads (`fleetlayer_protocol::seal_key`): its fields, bytes, fingerprint and answer. */
class SealKeyAddTests {
    private val recipient = "age1pq1" + "q".repeat(40)

    @Test
    fun theBodyHasExactlyTheFieldsSealKeyAddTakes() {
        val body = SealKeyAdds.body("https://signin.example", "t_acme", "p_sam", "apk_1", recipient, "Sam's \"iPhone\"", 1_700_000_000_000)
        val o = Json.parseToJsonElement(body).jsonObject
        assertEquals(setOf("v", "issuer", "tenant", "person", "approverKey", "recipient", "name", "at"), o.keys)
        assertEquals("1", o["v"]!!.jsonPrimitive.content)
        assertEquals("Sam's \"iPhone\"", o["name"]!!.jsonPrimitive.content)
        assertEquals(1_700_000_000_000, o["at"]!!.jsonPrimitive.content.toLong())
        assertFalse(o["at"]!!.jsonPrimitive.isString, "at is a number")
        assertEquals("fleetlayer-seal-key/device/1\u0000$body", SealKeyAdds.message(body).decodeToString())
    }

    @Test
    fun theFingerprintIsThePagesOwn() {
        // Worked out with Python's hashlib: the first 8 bytes of SHA-256(recipient), in groups of 4.
        assertEquals("29c6 f15d 2d40 d5ec", SealKeyAdds.fingerprint(recipient))
        assertTrue(SealKeyAdds.recipientOk(recipient))
        for (bad in listOf("age1qqqq" + "q".repeat(40), "age1pq1" + "q".repeat(10), "age1pq1" + "B".repeat(40), "age1pq1" + "q".repeat(4090))) {
            assertFalse(SealKeyAdds.recipientOk(bad), bad.take(12))
        }
    }

    @Test
    fun theNameIsOneTheServiceTakes() {
        assertEquals("Sam's iPhone", SealKeyAdds.name("  Sam's\u202e iPhone\u0007 "))
        assertEquals("Phone", SealKeyAdds.name("\u200b \u0000"))
        val long = SealKeyAdds.name("😀".repeat(70))
        assertEquals(64, long.countCodePoints())
        // Cut at 64, then no space left at the end.
        assertEquals("a".repeat(63), SealKeyAdds.name("a".repeat(63) + " " + "b"))
    }

    @Test
    fun theLinkCarriesTheBodyAndSignatureUnpadded() {
        val link = SealKeyAdds.link("https://signin.example/", "{\"v\":1}", byteArrayOf(1, 2, 3, 4))
        assertEquals("https://signin.example/account/devices/add?body=eyJ2IjoxfQ&sig=AQIDBA&callback=ai.fleetlayer.mobile", link)
    }

    @Test
    fun onlyTheServicesAddedSaysAdded() {
        assertEquals(true, SealKeyAdds.status("ai.fleetlayer.mobile://seal-key?status=added"))
        assertEquals(false, SealKeyAdds.status("ai.fleetlayer.mobile://seal-key?status=cancelled"))
        for (other in listOf(null, "", "ai.fleetlayer.mobile:/stepup?status=added", "evil://seal-key?status=added", "ai.fleetlayer.mobile://seal-key?status=addedx")) {
            assertNull(SealKeyAdds.status(other), other)
        }
    }

    private fun String.countCodePoints(): Int {
        var n = 0
        var i = 0
        while (i < length) {
            i += if (this[i].isHighSurrogate()) 2 else 1
            n += 1
        }
        return n
    }
}
