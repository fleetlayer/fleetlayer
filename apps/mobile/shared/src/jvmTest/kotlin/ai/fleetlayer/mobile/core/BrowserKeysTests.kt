package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** The pairing statement's bytes and signatures against the control plane's test vector (browser_keys_tests.rs). */
class BrowserKeysTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val browserPublic = "BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk"
    private val code = "fleetlayer-browser:1?plane=fp_abcdefghijklmnopqrstuvwxyz&key=$browserPublic" +
        "&origin=https%3A%2F%2Fdash.example.com&label=Chrome+on+Mac"
    private val lee = BrowserPerson.New("lee", "Lee Park")

    private fun vector(by: String): ByteArray =
        BrowserKeys.enrolBytes(BrowserKeys.parse(code, crypto), "fr_abcdefghijklmnopqrstuvwxyz", lee, 1_765_000_000, by)

    @Test
    fun aPairingCodeIsReadWithItsKeyOriginAndLabel() {
        val c = BrowserKeys.parse(code, crypto)
        assertEquals("fp_abcdefghijklmnopqrstuvwxyz", c.plane)
        assertEquals("https://dash.example.com", c.origin)
        assertEquals("Chrome on Mac", c.label)
        assertEquals(browserPublic, c.keyText)
        assertEquals("ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5", c.fingerprint)
    }

    @Test
    fun thePairingStatementIsTheControlPlanesBytes() {
        val bytes = vector("a5sbjwybk7ijhmhg").decodeToString()
        assertEquals(
            "fleetlayer browser key v1\n" +
                "plane 29:fp_abcdefghijklmnopqrstuvwxyz\n" +
                "root 29:fr_abcdefghijklmnopqrstuvwxyz\n" +
                "key 87:$browserPublic\n" +
                "origin 24:https://dash.example.com\n" +
                "label 13:Chrome on Mac\n" +
                "handle 3:lee\n" +
                "person 3:new\n" +
                "name 8:Lee Park\n" +
                "scope 4:view\n" +
                "at 10:1765000000\n" +
                "by 16:a5sbjwybk7ijhmhg\n",
            bytes,
        )
    }

    @Test
    fun thePhonesEs256AndEdDsaSignaturesCheckOutAgainstTheVector() {
        val es = PlaneRoot.unbase64url("BLnsPArJ01K8_bw3uO7K6OIdymEbQTW-lZ79tkSTr-uyDeXhv7MI8pkblOjXBLG33tlHnmqXSw4X-pN3Qmm5G8U")!!
        assertEquals("a5sbjwybk7ijhmhg", PlaneRoot.kid(es))
        val esSig = PlaneRoot.unbase64url("MEUCIQC5Rz2yWcUPY0EYavTcHCd6s6vPlRue3ILfvMTVN2N2aAIgXAl-_3b9DKVFoKCMaGFQwDd8-rAgzVUn4x-qkwUNQ1w")!!
        assertTrue(crypto.p256Verify(es, vector("a5sbjwybk7ijhmhg"), esSig))

        val seed = ByteArray(32) { 7 }
        assertEquals("72asyextvngonlc5", PlaneRoot.kid(crypto.ed25519Public(seed)))
        assertEquals(
            "KLdc2FQcONBuMVZrEiYge8aEJRCd_spYYTXKmYkcp1atHOBwut1kKItU6njetXo9Lk_qDu4bi20BTBnKx1TtAQ",
            PlaneRoot.base64url(crypto.ed25519Sign(seed, vector("72asyextvngonlc5"))),
        )
    }

    @Test
    fun anExistingPersonIsNamedByHandleAlone() {
        val c = BrowserKeys.parse(code, crypto)
        val text = BrowserKeys.enrolBytes(c, "fr_abcdefghijklmnopqrstuvwxyz", BrowserPerson.Existing("sam"), 1, "k").decodeToString()
        assertTrue("handle 3:sam\nperson 8:existing\nname 0:\n" in text)
    }

    @Test
    fun aDamagedOrForeignCodeIsRefused() {
        fun refused(text: String) = assertFailsWith<PlaneRootProblem> { BrowserKeys.parse(text, crypto) }
        refused("https://dash.example.com")
        refused(code.replace("plane=fp_", "plane=xx_"))
        refused(code.replace(browserPublic, browserPublic.dropLast(2) + "AA"))
        refused(code.replace("https%3A%2F%2F", "http%3A%2F%2F"))
        refused(code.replace("dash.example.com", "dash.example.com%2Fpath"))
        refused(code.replace("label=Chrome+on+Mac", "label=Chrome%E2%80%AEcaM"))
        refused(code.replace("label=Chrome+on+Mac", "label=" + "x".repeat(65)))
        refused("$code&label=Other")
        refused(code.replace("&label=Chrome+on+Mac", ""))
    }

    @Test
    fun originsAreComparedAsThePlaneDoes() {
        assertEquals("https://dash.example.com", BrowserKeys.origin("HTTPS://Dash.Example.com/"))
        assertEquals("https://dash.example.com", BrowserKeys.origin("https://dash.example.com:443"))
        assertEquals("https://dash.example.com:8443", BrowserKeys.origin("https://dash.example.com:8443"))
        assertNull(BrowserKeys.origin("https://user@dash.example.com"))
        assertNull(BrowserKeys.origin("https://dash.example.com/x"))
        assertNull(BrowserKeys.origin("https://dash.example.com:x"))
    }

    @Test
    fun handlesAndNamesFollowThePlanesRules() {
        assertNull(BrowserKeys.handleProblem("lee.park-2"))
        assertTrue(BrowserKeys.handleProblem("Lee") != null)
        assertTrue(BrowserKeys.handleProblem("-lee") != null)
        assertTrue(BrowserKeys.handleProblem("p_lee") != null)
        assertNull(BrowserKeys.handleProblem("pa_lee"))
        assertNull(BrowserKeys.nameProblem("Lee Park"))
        assertTrue(BrowserKeys.nameProblem(" ") != null)
        assertTrue(BrowserKeys.nameProblem("x".repeat(101)) != null)
        for (c in listOf('\u00AD', '\u061C', '\u180E', '\u200B', '\u200F', '\u202A', '\u2065', '\u206F', '\uFEFF', '\uFFFB')) {
            assertTrue(BrowserKeys.nameProblem("Lee${c}Park") != null, "U+${c.code.toString(16)}")
            assertTrue(BrowserKeys.labelProblem("Chrome$c") != null, "U+${c.code.toString(16)}")
        }
    }
}
